//! Pixel Bender on the CPU: runs the parsed bytecode once per pixel.
//!
//! Instruction behaviour, including Flash Player's own quirks, follows Ruffle's
//! GPU compiler (render/naga-pixelbender).

use ruffle_render::pixel_bender::{
    OUT_COORD_NAME, Opcode, Operation, PixelBenderParam, PixelBenderParamQualifier, PixelBenderReg,
    PixelBenderRegChannel as Channel, PixelBenderRegKind as Kind, PixelBenderShader,
    PixelBenderShaderImpl, PixelBenderType,
};

#[derive(Debug)]
pub struct Shader {
    parsed: PixelBenderShader,
    /// For each If: the operation after its Else (or EndIf). For each Else: the
    /// matching EndIf. Unused elsewhere.
    jumps: Vec<usize>,
    floats: usize,
    ints: usize,
}

impl PixelBenderShaderImpl for Shader {
    fn parsed_shader(&self) -> &PixelBenderShader {
        &self.parsed
    }
}

/// An image a shader reads.
pub enum Image<'a> {
    /// Premultiplied RGBA8, read as 0..1.
    Rgba8 { width: u32, height: u32, data: &'a [u8] },
    /// Raw numbers, `channels` per pixel (3-channel data is padded to 4).
    Floats { width: u32, height: u32, channels: usize, data: Vec<f32> },
    Empty,
}

impl Image<'_> {
    fn size(&self) -> (u32, u32) {
        match self {
            Image::Rgba8 { width, height, .. } | Image::Floats { width, height, .. } => (*width, *height),
            Image::Empty => (0, 0),
        }
    }

    fn texel(&self, x: i32, y: i32) -> [f32; 4] {
        let (w, h) = self.size();
        let i = (y.clamp(0, h as i32 - 1) as u32 * w + x.clamp(0, w as i32 - 1) as u32) as usize;
        match self {
            Image::Rgba8 { data, .. } => {
                let p = &data[i * 4..i * 4 + 4];
                [p[0], p[1], p[2], p[3]].map(|c| f32::from(c) / 255.0)
            }
            Image::Floats { channels, data, .. } => {
                // Channels an image does not have read as opaque black.
                let mut out = [0.0, 0.0, 0.0, 1.0];
                for (o, v) in out.iter_mut().zip(data.iter().skip(i * channels).take(*channels)) {
                    *o = *v;
                }
                out
            }
            Image::Empty => [0.0; 4],
        }
    }

    fn sample(&self, x: f32, y: f32, linear: bool, zero_outside: bool) -> [f32; 4] {
        let (w, h) = self.size();
        if w == 0 || h == 0 {
            return [0.0; 4];
        }
        if zero_outside && (x < 0.0 || y < 0.0 || x > w as f32 || y > h as f32) {
            return [0.0; 4];
        }
        if !linear {
            return self.texel(x.floor() as i32, y.floor() as i32);
        }
        let (x, y) = (x - 0.5, y - 0.5);
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let (x0, y0) = (x0 as i32, y0 as i32);
        let (a, b) = (self.texel(x0, y0), self.texel(x0.saturating_add(1), y0));
        let (c, d) = (
            self.texel(x0, y0.saturating_add(1)),
            self.texel(x0.saturating_add(1), y0.saturating_add(1)),
        );
        std::array::from_fn(|i| {
            let top = a[i] + (b[i] - a[i]) * fx;
            let bottom = c[i] + (d[i] - c[i]) * fx;
            top + (bottom - top) * fy
        })
    }
}

/// What a run needs besides the program.
pub struct Run<'a> {
    pub images: Vec<Image<'a>>,
    /// (index into the shader's parameters, value)
    pub values: Vec<(usize, PixelBenderType)>,
    /// Filters read transparent black outside an image; shader jobs read the edge.
    pub zero_outside: bool,
}

struct Registers {
    f: Vec<[f32; 4]>,
    i: Vec<[i32; 4]>,
}

#[derive(Clone, Copy)]
enum Value {
    F([f32; 4]),
    I([i32; 4]),
}

fn matrix_size(reg: &PixelBenderReg) -> Option<usize> {
    match reg.channels.first() {
        Some(Channel::M2x2) => Some(2),
        Some(Channel::M3x3) => Some(3),
        Some(Channel::M4x4) => Some(4),
        _ => None,
    }
}

impl Registers {
    fn load(&self, reg: &PixelBenderReg) -> Value {
        // Unused positions repeat W, as on the GPU; nothing reads them.
        let mut at = [3usize; 4];
        for (a, c) in at.iter_mut().zip(&reg.channels) {
            *a = *c as usize & 3;
        }
        match reg.kind {
            Kind::Float => Value::F(at.map(|c| self.f[reg.index as usize][c])),
            Kind::Int => Value::I(at.map(|c| self.i[reg.index as usize][c])),
        }
    }

    fn load_f(&self, reg: &PixelBenderReg) -> [f32; 4] {
        match self.load(reg) {
            Value::F(v) => v,
            Value::I(v) => v.map(|x| x as f32),
        }
    }

    fn load_i(&self, reg: &PixelBenderReg) -> [i32; 4] {
        match self.load(reg) {
            Value::F(v) => v.map(|x| x as i32),
            Value::I(v) => v,
        }
    }

    fn store(&mut self, reg: &PixelBenderReg, value: Value) {
        for (n, c) in reg.channels.iter().enumerate().take(4) {
            let c = *c as usize & 3;
            match (reg.kind, value) {
                (Kind::Float, Value::F(v)) => self.f[reg.index as usize][c] = v[n],
                (Kind::Float, Value::I(v)) => self.f[reg.index as usize][c] = v[n] as f32,
                (Kind::Int, Value::F(v)) => self.i[reg.index as usize][c] = v[n] as i32,
                (Kind::Int, Value::I(v)) => self.i[reg.index as usize][c] = v[n],
            }
        }
    }

    /// Columns of an n x n matrix. A 2x2 sits in one register, others use one
    /// register per column.
    fn load_matrix(&self, reg: &PixelBenderReg, n: usize) -> [[f32; 4]; 4] {
        let r = reg.index as usize;
        let mut m = [[0.0; 4]; 4];
        if n == 2 {
            let v = self.f[r];
            m[0][..2].copy_from_slice(&v[..2]);
            m[1][..2].copy_from_slice(&v[2..]);
        } else {
            for (c, col) in m.iter_mut().enumerate().take(n) {
                col[..n].copy_from_slice(&self.f[r + c][..n]);
            }
        }
        m
    }

    fn store_matrix(&mut self, reg: &PixelBenderReg, n: usize, m: &[[f32; 4]; 4]) {
        let r = reg.index as usize;
        if n == 2 {
            self.f[r] = [m[0][0], m[0][1], m[1][0], m[1][1]];
        } else {
            for (c, col) in m.iter().enumerate().take(n) {
                self.f[r + c][..n].copy_from_slice(&col[..n]);
            }
        }
    }
}

impl Shader {
    /// Err with the reason when the program could not be run safely.
    pub fn new(parsed: PixelBenderShader) -> Result<Self, String> {
        let (mut floats, mut ints) = (1usize, 1usize);
        let mut see = |reg: &PixelBenderReg| {
            let extra = matrix_size(reg).map_or(1, |n| if n == 2 { 1 } else { n });
            let end = reg.index as usize + extra;
            match reg.kind {
                Kind::Float => floats = floats.max(end),
                Kind::Int => ints = ints.max(end),
            }
        };
        let mut jumps = vec![0; parsed.operations.len()];
        let mut open: Vec<usize> = Vec::new();
        for (i, op) in parsed.operations.iter().enumerate() {
            match op {
                Operation::Nop => {}
                Operation::Normal { opcode, dst, src } => {
                    if !is_known(*opcode) {
                        return Err(format!("unsupported opcode {opcode:?}"));
                    }
                    see(dst);
                    see(src);
                }
                Operation::LoadInt { dst, .. } | Operation::LoadFloat { dst, .. } => see(dst),
                Operation::SampleNearest { dst, src, .. } | Operation::SampleLinear { dst, src, .. } => {
                    see(dst);
                    see(src);
                }
                Operation::Select { src1, src2, condition, dst } => {
                    [src1, src2, condition, dst].into_iter().for_each(&mut see);
                }
                Operation::If { src } => {
                    see(src);
                    open.push(i);
                }
                Operation::Else => {
                    let start = open.pop().ok_or("else without if")?;
                    if matches!(parsed.operations[start], Operation::Else) {
                        return Err("two elses for one if".into());
                    }
                    jumps[start] = i + 1;
                    open.push(i);
                }
                Operation::EndIf => {
                    let start = open.pop().ok_or("end without if")?;
                    jumps[start] = i;
                }
            }
        }
        if !open.is_empty() {
            return Err("unfinished if".into());
        }
        for param in &parsed.params {
            if let PixelBenderParam::Normal { reg, .. } = param {
                see(reg);
            }
        }
        match parsed.output_reg() {
            Some((reg, _)) if matrix_size(reg).is_none() && (1..=4).contains(&reg.channels.len()) => {}
            _ => return Err("no usable output parameter".into()),
        }
        Ok(Self {
            parsed,
            jumps,
            floats,
            ints,
        })
    }

    pub fn output_channels(&self) -> usize {
        self.parsed.output_channels().unwrap_or(4)
    }

    /// Run for each pixel of a `width` x `height` output, handing the result
    /// (alpha 1 when the shader has fewer than 4 outputs) to `write`.
    pub fn run(&self, run: &Run<'_>, width: u32, height: u32, mut write: impl FnMut(usize, [f32; 4])) {
        let mut start = Registers {
            f: vec![[0.0; 4]; self.floats],
            i: vec![[0; 4]; self.ints],
        };
        for (index, value) in &run.values {
            if let Some(PixelBenderParam::Normal { reg, name, qualifier, .. }) = self.parsed.params.get(*index)
                && name != OUT_COORD_NAME
                && *qualifier == PixelBenderParamQualifier::Input
            {
                set_parameter(&mut start, reg, value);
            }
        }
        let coord = self.parsed.params.iter().find_map(|p| match p {
            PixelBenderParam::Normal { reg, name, .. } if name == OUT_COORD_NAME => Some(reg),
            _ => None,
        });
        let (out, _) = self.parsed.output_reg().expect("checked in new");
        let full = out.channels.len() == 4;

        let mut regs = Registers {
            f: start.f.clone(),
            i: start.i.clone(),
        };
        for y in 0..height {
            for x in 0..width {
                regs.f.copy_from_slice(&start.f);
                regs.i.copy_from_slice(&start.i);
                if let Some(reg) = coord {
                    regs.store(reg, Value::F([x as f32 + 0.5, y as f32 + 0.5, 0.0, 1.0]));
                }
                self.pixel(&mut regs, run);
                let mut v = regs.load_f(out);
                if !full {
                    v[3] = 1.0;
                }
                write((y * width + x) as usize, v);
            }
        }
    }

    fn pixel(&self, regs: &mut Registers, run: &Run<'_>) {
        let ops = &self.parsed.operations;
        let mut pc = 0;
        while let Some(op) = ops.get(pc) {
            pc += 1;
            match op {
                Operation::Normal { opcode, dst, src } => normal(regs, *opcode, dst, src),
                Operation::LoadFloat { dst, val } => regs.store(dst, Value::F([*val; 4])),
                Operation::LoadInt { dst, val } => regs.store(dst, Value::I([*val; 4])),
                Operation::SampleNearest { dst, src, tf } | Operation::SampleLinear { dst, src, tf } => {
                    let linear = matches!(op, Operation::SampleLinear { .. });
                    let at = regs.load_f(src);
                    let v = run
                        .images
                        .get(usize::from(*tf))
                        .map_or([0.0; 4], |i| i.sample(at[0], at[1], linear, run.zero_outside));
                    regs.store(dst, Value::F(v));
                }
                Operation::Select { src1, src2, condition, dst } => {
                    let yes = match regs.load(condition) {
                        Value::F(v) => v[0] == 1.0,
                        Value::I(v) => v[0] == 1,
                    };
                    let v = regs.load(if yes { src1 } else { src2 });
                    regs.store(dst, v);
                }
                Operation::If { src } => {
                    let yes = match regs.load(src) {
                        Value::F(v) => v[0] != 0.0,
                        Value::I(v) => v[0] != 0,
                    };
                    if !yes {
                        pc = self.jumps[pc - 1];
                    }
                }
                Operation::Else => pc = self.jumps[pc - 1],
                Operation::EndIf | Operation::Nop => {}
            }
        }
    }
}

fn set_parameter(regs: &mut Registers, reg: &PixelBenderReg, value: &PixelBenderType) {
    use PixelBenderType as T;
    let int = |a: i16, b: i16, c: i16, d: i16| Value::I([a, b, c, d].map(i32::from));
    match *value {
        T::TFloat(a) => regs.store(reg, Value::F([a, 0.0, 0.0, 0.0])),
        T::TFloat2(a, b) => regs.store(reg, Value::F([a, b, 0.0, 0.0])),
        T::TFloat3(a, b, c) => regs.store(reg, Value::F([a, b, c, 0.0])),
        T::TFloat4(a, b, c, d) => regs.store(reg, Value::F([a, b, c, d])),
        T::TInt(a) | T::TBool(a) => regs.store(reg, int(a, 0, 0, 0)),
        T::TInt2(a, b) | T::TBool2(a, b) => regs.store(reg, int(a, b, 0, 0)),
        T::TInt3(a, b, c) | T::TBool3(a, b, c) => regs.store(reg, int(a, b, c, 0)),
        T::TInt4(a, b, c, d) | T::TBool4(a, b, c, d) => regs.store(reg, int(a, b, c, d)),
        T::TFloat2x2(ref m) => set_matrix(regs, reg, 2, m),
        T::TFloat3x3(ref m) => set_matrix(regs, reg, 3, m),
        T::TFloat4x4(ref m) => set_matrix(regs, reg, 4, m),
        T::TString(_) => {}
    }
}

/// Values are column by column.
fn set_matrix(regs: &mut Registers, reg: &PixelBenderReg, n: usize, values: &[f32]) {
    if matrix_size(reg) != Some(n) {
        return;
    }
    let mut m = [[0.0; 4]; 4];
    for (i, v) in values.iter().enumerate() {
        m[i / n][i % n] = *v;
    }
    regs.store_matrix(reg, n, &m);
}

fn is_known(op: Opcode) -> bool {
    use Opcode::*;
    !matches!(
        op,
        Nop | SampleNearest | SampleLinear | LoadIntOrFloat | Select | If | Else | EndIf | PBJMeta1 | PBJParam
            | PBJMeta2 | PBJParamTexture | Name | Version
    )
}

fn zip(a: [f32; 4], b: [f32; 4], f: impl Fn(f32, f32) -> f32) -> [f32; 4] {
    std::array::from_fn(|i| f(a[i], b[i]))
}

/// `dst = dst <op> src` for two-operand instructions, `dst = <op> src` otherwise.
fn normal(regs: &mut Registers, op: Opcode, dst: &PixelBenderReg, src: &PixelBenderReg) {
    use Opcode::*;

    if let Some(n) = matrix_size(src) {
        matrix_op(regs, op, dst, src, n);
        return;
    }
    // Lengths and products count only the components the source names.
    let used = src.channels.len().min(4);

    // Whole-number registers have their own arithmetic.
    if let Value::I(b) = regs.load(src) {
        let a = regs.load_i(dst);
        let each = |f: &dyn Fn(i32, i32) -> i32| Value::I(std::array::from_fn(|i| f(a[i], b[i])));
        let yes = match op {
            Equal => Some(a[0] == b[0]),
            NotEqual => Some(a[0] != b[0]),
            LessThan => Some(a[0] < b[0]),
            LessThanEqual => Some(a[0] <= b[0]),
            VectorEqual => Some(a[..used] == b[..used]),
            VectorNotEqual => Some(a[..used] != b[..used]),
            BoolAny => Some(b[..used].iter().any(|v| *v != 0)),
            BoolAll => Some(b[..used].iter().all(|v| *v != 0)),
            _ => None,
        };
        if let Some(yes) = yes {
            regs.i[0][0] = i32::from(yes);
            return;
        }
        let v = match op {
            Mov | IntToBool | IntToFloat | Floor | FloatToInt | BoolToInt => Value::I(b),
            BoolToFloat => Value::F([0.0; 4]),
            Add => each(&i32::wrapping_add),
            Sub => each(&i32::wrapping_sub),
            Mul => each(&i32::wrapping_mul),
            Div => each(&|a, b| if b == 0 { a } else { a.wrapping_div(b) }),
            Mod => each(&|a, b| if b == 0 { 0 } else { a.wrapping_rem(b) }),
            Min => each(&|a, b| a.min(b)),
            Max => each(&|a, b| a.max(b)),
            Abs => each(&|_, b| b.wrapping_abs()),
            LogicalAnd => each(&|a, b| i32::from(a != 0 && b != 0)),
            LogicalOr => each(&|a, b| i32::from(a != 0 || b != 0)),
            LogicalXor => each(&|a, b| i32::from((a != 0) != (b != 0))),
            // Flash Player really does a bitwise not here.
            LogicalNot => each(&|_, b| !b),
            _ => Value::F(float_op(op, a.map(|v| v as f32), b.map(|v| v as f32), used)),
        };
        regs.store(dst, v);
        return;
    }

    let a = regs.load_f(dst);
    let b = regs.load_f(src);
    let yes = match op {
        Equal => a[0] == b[0],
        NotEqual => a[0] != b[0],
        LessThan => a[0] < b[0],
        LessThanEqual => a[0] <= b[0],
        VectorEqual => a[..used] == b[..used],
        VectorNotEqual => a[..used] != b[..used],
        BoolAny => b[..used].iter().any(|v| *v != 0.0),
        BoolAll => b[..used].iter().all(|v| *v != 0.0),
        _ => {
            regs.store(dst, Value::F(float_op(op, a, b, used)));
            return;
        }
    };
    // Comparisons write their answer to the first integer register.
    regs.i[0][0] = i32::from(yes);
}

fn float_op(op: Opcode, a: [f32; 4], b: [f32; 4], used: usize) -> [f32; 4] {
    use Opcode::*;
    let dot = |x: &[f32; 4], y: &[f32; 4]| -> f32 { (0..used).map(|i| x[i] * y[i]).sum() };
    let yes = |v: bool| if v { 1.0 } else { 0.0 };
    match op {
        Mov | IntToFloat | IntToBool | BoolToInt => b,
        Add => zip(a, b, |a, b| a + b),
        Sub => zip(a, b, |a, b| a - b),
        Mul => zip(a, b, |a, b| a * b),
        Div => zip(a, b, |a, b| a / b),
        Rcp => b.map(|b| 1.0 / b),
        Mod => zip(a, b, |a, b| a % b),
        Min => zip(a, b, f32::min),
        Max => zip(a, b, f32::max),
        Step => zip(a, b, |a, b| yes(b <= a)),
        Pow => zip(a, b, f32::powf),
        Atan2 => zip(a, b, f32::atan2),
        Sin => b.map(f32::sin),
        Cos => b.map(f32::cos),
        Tan => b.map(f32::tan),
        Asin => b.map(f32::asin),
        Acos => b.map(f32::acos),
        Atan => b.map(f32::atan),
        Exp => b.map(f32::exp),
        Exp2 => b.map(f32::exp2),
        Log => b.map(f32::ln),
        Log2 => b.map(f32::log2),
        Sqrt => b.map(f32::sqrt),
        RSqrt => b.map(|b| 1.0 / b.sqrt()),
        Abs => b.map(f32::abs),
        // sign(NaN) is 0 in Flash Player.
        Sign => b.map(|b| yes(b > 0.0) - yes(b < 0.0)),
        Floor => b.map(f32::floor),
        Ceil => b.map(f32::ceil),
        Fract => b.map(|b| b - b.floor()),
        FloatToInt => b.map(f32::round_ties_even),
        FloatToBool => b.map(|b| yes(b != 0.0)),
        // Always 0 in Flash Player.
        BoolToFloat => [0.0; 4],
        LogicalAnd => zip(a, b, |a, b| yes(a != 0.0 && b != 0.0)),
        LogicalOr => zip(a, b, |a, b| yes(a != 0.0 || b != 0.0)),
        LogicalXor => zip(a, b, |a, b| yes((a != 0.0) != (b != 0.0))),
        LogicalNot => b.map(|b| !(b as i32) as f32),
        Length => [dot(&b, &b).sqrt(); 4],
        Distance => {
            let d = zip(a, b, |a, b| a - b);
            [dot(&d, &d).sqrt(); 4]
        }
        DotProduct => [dot(&a, &b); 4],
        Normalize => {
            let len = dot(&b, &b).sqrt();
            b.map(|b| b / len)
        }
        CrossProduct => [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
            0.0,
        ],
        _ => b,
    }
}

fn matrix_op(regs: &mut Registers, op: Opcode, dst: &PixelBenderReg, src: &PixelBenderReg, n: usize) {
    let m = regs.load_matrix(src, n);
    let times = |v: [f32; 4]| -> [f32; 4] {
        std::array::from_fn(|r| (0..n).map(|c| m[c][r] * v[c]).sum())
    };
    match op {
        Opcode::MatVecMul => {
            let v = regs.load_f(dst);
            regs.store(dst, Value::F(times(v)));
        }
        Opcode::VecMatMul => {
            let v = regs.load_f(dst);
            let out = std::array::from_fn(|c| (0..n).map(|r| v[r] * m[c][r]).sum());
            regs.store(dst, Value::F(out));
        }
        Opcode::MatMatMul | Opcode::Mul if matrix_size(dst) == Some(n) => {
            // dst = dst * src
            let left = regs.load_matrix(dst, n);
            let mut out = [[0.0; 4]; 4];
            for (c, col) in out.iter_mut().enumerate().take(n) {
                for (r, v) in col.iter_mut().enumerate().take(n) {
                    *v = (0..n).map(|k| left[k][r] * m[c][k]).sum();
                }
            }
            regs.store_matrix(dst, n, &out);
        }
        _ if matrix_size(dst) == Some(n) => {
            // Element by element.
            let left = regs.load_matrix(dst, n);
            let mut out = [[0.0; 4]; 4];
            for c in 0..n {
                out[c] = float_op(op, left[c], m[c], n);
            }
            regs.store_matrix(dst, n, &out);
        }
        _ => {}
    }
}
