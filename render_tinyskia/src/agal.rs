//! AGAL (Stage3D's shader language) on the CPU.
//!
//! A program runs on four lanes at once: four vertices, or a 2x2 block of
//! pixels. That spreads the cost of decoding each instruction over four
//! results and makes the `ddx`/`ddy` instructions simple differences.
//!
//! Every operand is a slot in one register file. Constants are copied into it
//! once per draw, so an instruction never has to ask what kind of register it
//! reads. The one exception is `vc[va0.x + n]`, allowed in vertex programs.

use crate::texture3d::{Sampler, TextureView};
use naga_agal::AgalError;

pub type Lane = [f32; 4];
/// One register: x, y, z, w, each with its four lanes.
pub type Reg = [Lane; 4];

pub const ZERO: Reg = [[0.0; 4]; 4];

const TEMPS: u16 = 26;
pub const VARYINGS: u16 = 10;
pub const ATTRIBUTES: u16 = 8;
pub const VARYING_SLOT: u16 = TEMPS;
pub const ATTRIBUTE_SLOT: u16 = VARYING_SLOT + VARYINGS;
pub const OUTPUT_SLOT: u16 = ATTRIBUTE_SLOT + ATTRIBUTES;
/// Somewhere to put values read with an indirect index: one for each source,
/// or one for each row of a matrix.
const SCRATCH_SLOT: u16 = OUTPUT_SLOT + 1;
const CONSTANT_SLOT: u16 = SCRATCH_SLOT + 5;

/// Registers a program may address; more than any profile allows.
pub const CONSTANTS: usize = 256;
pub const TEXTURES: usize = 8;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Code {
    Mov,
    Add,
    Sub,
    Mul,
    Div,
    Rcp,
    Min,
    Max,
    Frc,
    Sqt,
    Rsq,
    Pow,
    Log,
    Exp,
    Nrm,
    Sin,
    Cos,
    Crs,
    Dp3,
    Dp4,
    Abs,
    Neg,
    Sat,
    /// Rows and columns.
    Matrix(u8, u8),
    Ddx,
    Ddy,
    Ife,
    Ine,
    Ifg,
    Ifl,
    Els,
    Eif,
    Kil,
    Tex,
    Sge,
    Slt,
    Seq,
    Sne,
}

impl Code {
    fn from_u32(v: u32) -> Option<Self> {
        Some(match v {
            0x00 => Self::Mov,
            0x01 => Self::Add,
            0x02 => Self::Sub,
            0x03 => Self::Mul,
            0x04 => Self::Div,
            0x05 => Self::Rcp,
            0x06 => Self::Min,
            0x07 => Self::Max,
            0x08 => Self::Frc,
            0x09 => Self::Sqt,
            0x0a => Self::Rsq,
            0x0b => Self::Pow,
            0x0c => Self::Log,
            0x0d => Self::Exp,
            0x0e => Self::Nrm,
            0x0f => Self::Sin,
            0x10 => Self::Cos,
            0x11 => Self::Crs,
            0x12 => Self::Dp3,
            0x13 => Self::Dp4,
            0x14 => Self::Abs,
            0x15 => Self::Neg,
            0x16 => Self::Sat,
            0x17 => Self::Matrix(3, 3),
            0x18 => Self::Matrix(4, 4),
            0x19 => Self::Matrix(3, 4),
            0x1a => Self::Ddx,
            0x1b => Self::Ddy,
            0x1c => Self::Ife,
            0x1d => Self::Ine,
            0x1e => Self::Ifg,
            0x1f => Self::Ifl,
            0x20 => Self::Els,
            0x21 => Self::Eif,
            0x27 => Self::Kil,
            0x28 => Self::Tex,
            0x29 => Self::Sge,
            0x2a => Self::Slt,
            0x2c => Self::Seq,
            0x2d => Self::Sne,
            _ => return None,
        })
    }

    fn is_unary(self) -> bool {
        matches!(
            self,
            Self::Mov
                | Self::Rcp
                | Self::Frc
                | Self::Sqt
                | Self::Rsq
                | Self::Log
                | Self::Exp
                | Self::Nrm
                | Self::Sin
                | Self::Cos
                | Self::Abs
                | Self::Neg
                | Self::Sat
                | Self::Ddx
                | Self::Ddy
                | Self::Kil
                | Self::Tex
        )
    }

    /// Each result component depends on the same component of the sources.
    fn is_componentwise(self) -> bool {
        !matches!(
            self,
            Self::Nrm
                | Self::Crs
                | Self::Dp3
                | Self::Dp4
                | Self::Matrix(..)
                | Self::Tex
                | Self::Ife
                | Self::Ine
                | Self::Ifg
                | Self::Ifl
        )
    }
}

#[derive(Clone, Copy, Debug)]
struct Indirect {
    slot: u16,
    component: u8,
    offset: u16,
}

#[derive(Clone, Copy, Debug)]
struct Operand {
    /// The register, or the first row of a matrix in `rows`.
    rows: [u16; 4],
    swizzle: [u8; 4],
    indirect: Option<Indirect>,
}

const NO_OPERAND: Operand = Operand {
    rows: [0; 4],
    swizzle: [0, 1, 2, 3],
    indirect: None,
};

#[derive(Clone, Copy, Debug)]
struct Op {
    code: Code,
    dest: u16,
    mask: u8,
    a: Operand,
    b: Operand,
    texture: u8,
    cube: bool,
}

#[derive(Debug)]
pub struct Program {
    ops: Vec<Op>,
    /// Constant registers to copy into the file, in slot order.
    constants: Vec<u16>,
    pub attributes: u8,
    /// Components read of each varying register.
    pub varyings: [u8; VARYINGS as usize],
    pub samplers: [Option<Sampler>; TEXTURES],
    pub textures: u8,
    pub kills: bool,
    /// Set when all it does is multiply a texture and colours.
    pub simple: Option<Simple>,
}

/// One component of a register that is a constant or interpolated.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Factor {
    pub slot: u16,
    pub component: u8,
}

impl Factor {
    pub fn is_varying(self) -> bool {
        (VARYING_SLOT..ATTRIBUTE_SLOT).contains(&self.slot)
    }
}

/// A fragment program whose result is a texture times colours, or colours only.
#[derive(Debug)]
pub struct Simple {
    /// Which texture, and what its coordinates are.
    pub texture: Option<(u8, [Factor; 2])>,
    /// What each channel is multiplied by.
    pub factors: [Vec<Factor>; 4],
}

/// What a component of a register holds while working out the above.
#[derive(Clone, Default)]
struct Term {
    texture: Option<(u8, [Factor; 2], u8)>,
    factors: Vec<Factor>,
}

impl Program {
    fn simplify(&self) -> Option<Simple> {
        let mut file: Vec<[Option<Term>; 4]> = vec![Default::default(); usize::from(TEMPS)];
        let mut out: [Option<Term>; 4] = Default::default();
        for op in &self.ops {
            if op.a.indirect.is_some() || op.b.indirect.is_some() {
                return None;
            }
            let read = |o: &Operand, c: usize| {
                let (slot, component) = (o.rows[0], o.swizzle[c]);
                if slot < TEMPS {
                    file[usize::from(slot)][usize::from(component)].clone()
                } else {
                    Some(Term { texture: None, factors: vec![Factor { slot, component }] })
                }
            };
            let mut result: [Option<Term>; 4] = Default::default();
            for c in (0..4).filter(|c| op.mask & 1 << c != 0) {
                result[c] = Some(match op.code {
                    // The result is clamped in the end either way.
                    Code::Mov | Code::Sat => read(&op.a, c)?,
                    Code::Mul => {
                        let (mut a, b) = (read(&op.a, c)?, read(&op.b, c)?);
                        if a.texture.is_some() && b.texture.is_some() {
                            return None;
                        }
                        a.texture = a.texture.or(b.texture);
                        a.factors.extend(b.factors);
                        a
                    }
                    Code::Tex if !op.cube && op.mask.count_ones() > 1 => {
                        let mut at = [Factor { slot: 0, component: 0 }; 2];
                        for (i, at) in at.iter_mut().enumerate() {
                            let term = read(&op.a, i)?;
                            let [one] = term.factors[..] else { return None };
                            if term.texture.is_some() || !one.is_varying() {
                                return None;
                            }
                            *at = one;
                        }
                        Term { texture: Some((op.texture, at, c as u8)), factors: Vec::new() }
                    }
                    _ => return None,
                });
            }
            let dest = if op.dest == OUTPUT_SLOT { &mut out } else { file.get_mut(usize::from(op.dest))? };
            for (d, r) in dest.iter_mut().zip(result) {
                if r.is_some() {
                    *d = r;
                }
            }
        }
        let [Some(a), Some(b), Some(c), Some(d)] = out else { return None };
        let terms = [a, b, c, d];
        let texture = terms[0].texture.map(|(t, at, _)| (t, at));
        for (i, term) in terms.iter().enumerate() {
            if term.texture != texture.map(|(t, at)| (t, at, i as u8)) {
                return None;
            }
        }
        Some(Simple { texture, factors: terms.map(|t| t.factors) })
    }

    pub fn new(bytecode: &[u8]) -> Result<Self, AgalError> {
        // Ruffle's own parser decides what is a valid program, and which error
        // the movie sees when one is not.
        let parsed = naga_agal::parse_bytecode(bytecode)?;
        let samplers = naga_agal::extract_sampler_configs(&parsed)?;

        let mut p = Self {
            ops: Vec::new(),
            constants: Vec::new(),
            attributes: 0,
            varyings: [0; VARYINGS as usize],
            samplers: samplers.map(|s| s.map(Sampler::from)),
            textures: 0,
            kills: false,
            simple: None,
        };
        for token in bytecode.get(7..).unwrap_or(&[]).chunks_exact(24) {
            let u32_at = |i: usize| u32::from_le_bytes([token[i], token[i + 1], token[i + 2], token[i + 3]]);
            let u64_at = |i: usize| u64::from(u32_at(i)) | u64::from(u32_at(i + 4)) << 32;
            let Some(code) = Code::from_u32(u32_at(0)) else {
                continue;
            };
            let dest = u32_at(4);
            let mask = (dest >> 16 & 15) as u8;
            let reg = dest as u16;
            let dest = match dest >> 24 & 15 {
                2 => reg.min(TEMPS - 1),
                4 => VARYING_SLOT + reg.min(VARYINGS - 1),
                _ => OUTPUT_SLOT,
            };
            let has_sources = !matches!(code, Code::Els | Code::Eif);
            // A single-component result comes from the first component.
            let splat = code.is_componentwise() && mask.count_ones() == 1;
            let mut op = Op { code, dest, mask, a: NO_OPERAND, b: NO_OPERAND, texture: 0, cube: false };
            if has_sources {
                op.a = p.operand(u64_at(8), 1, splat);
                if code == Code::Tex {
                    let s = u64_at(16);
                    op.texture = (s & 7) as u8;
                    op.cube = s >> 44 & 15 == 1;
                    p.textures |= 1 << op.texture;
                } else if !code.is_unary() {
                    let rows = if let Code::Matrix(rows, _) = code { rows } else { 1 };
                    op.b = p.operand(u64_at(16), rows, splat);
                }
            }
            p.kills |= code == Code::Kil;
            p.ops.push(op);
        }
        p.simple = p.simplify();
        Ok(p)
    }

    fn slot(&mut self, kind: u64, reg: u16, components: u8) -> u16 {
        match kind {
            0 => {
                let reg = reg.min(ATTRIBUTES - 1);
                self.attributes |= 1 << reg;
                ATTRIBUTE_SLOT + reg
            }
            1 => {
                let i = self.constants.iter().position(|&c| c == reg).unwrap_or_else(|| {
                    self.constants.push(reg);
                    self.constants.len() - 1
                });
                CONSTANT_SLOT + i as u16
            }
            4 => {
                let reg = reg.min(VARYINGS - 1);
                self.varyings[usize::from(reg)] |= components;
                VARYING_SLOT + reg
            }
            _ => reg.min(TEMPS - 1),
        }
    }

    fn operand(&mut self, v: u64, rows: u8, splat: bool) -> Operand {
        let reg = v as u16;
        let sw = (v >> 24) as u8;
        let mut swizzle = [sw & 3, sw >> 2 & 3, sw >> 4 & 3, sw >> 6 & 3];
        if splat {
            swizzle = [swizzle[0]; 4];
        }
        let components = swizzle.iter().fold(0, |m, c| m | 1 << c);
        let mut out = Operand { rows: [0; 4], swizzle, indirect: None };
        if v >> 63 == 1 {
            let component = (v >> 48 & 3) as u8;
            let slot = self.slot(v >> 40 & 15, reg, 1 << component);
            out.indirect = Some(Indirect { slot, component, offset: (v >> 16 & 0xff) as u16 });
        } else {
            for i in 0..rows {
                out.rows[usize::from(i)] = self.slot(v >> 32 & 15, reg.saturating_add(u16::from(i)), components);
            }
        }
        out
    }

    /// A register file for this program, with its constants filled in.
    pub fn file(&self, constants: &[[f32; 4]; CONSTANTS]) -> Vec<Reg> {
        let mut file = vec![ZERO; usize::from(CONSTANT_SLOT)];
        file.extend(self.constants.iter().map(|&c| {
            constants.get(usize::from(c)).map_or(ZERO, |c| c.map(|v| [v; 4]))
        }));
        file
    }

    /// Run the program. Returns the lanes that reached the end; `kil` drops
    /// the others.
    pub fn run(
        &self,
        file: &mut [Reg],
        constants: &[[f32; 4]; CONSTANTS],
        textures: &[Option<TextureView<'_>>; TEXTURES],
    ) -> u8 {
        let mut alive = 15u8;
        // Lanes the current `if` branch applies to, and the enclosing ones.
        let mut active = 15u8;
        let mut stack: Vec<(u8, u8)> = Vec::new();

        for op in &self.ops {
            let a = usize::from(op.a.resolve(file, constants, 0, SCRATCH_SLOT));
            let b = match op.code {
                Code::Matrix(..) => 0,
                _ => usize::from(op.b.resolve(file, constants, 0, SCRATCH_SLOT + 1)),
            };
            let (sa, sb) = (op.a.swizzle.map(usize::from), op.b.swizzle.map(usize::from));
            let mut r = ZERO;
            macro_rules! each {
                (|$x:ident| $e:expr) => {
                    for c in 0..4 {
                        if op.mask & 1 << c != 0 {
                            r[c] = file[a][sa[c]].map(|$x: f32| $e);
                        }
                    }
                };
                (|$x:ident, $y:ident| $e:expr) => {
                    for c in 0..4 {
                        if op.mask & 1 << c != 0 {
                            let (x, y) = (&file[a][sa[c]], &file[b][sb[c]]);
                            for l in 0..4 {
                                let ($x, $y) = (x[l], y[l]);
                                r[c][l] = $e;
                            }
                        }
                    }
                };
            }
            match op.code {
                Code::Mov => each!(|x| x),
                Code::Add => each!(|x, y| x + y),
                Code::Sub => each!(|x, y| x - y),
                Code::Mul => each!(|x, y| x * y),
                Code::Div => each!(|x, y| x / y),
                Code::Rcp => each!(|x| 1.0 / x),
                Code::Min => each!(|x, y| x.min(y)),
                Code::Max => each!(|x, y| x.max(y)),
                Code::Frc => each!(|x| x - x.floor()),
                Code::Sqt => each!(|x| x.sqrt()),
                Code::Rsq => each!(|x| 1.0 / x.sqrt()),
                Code::Pow => each!(|x, y| x.powf(y)),
                Code::Log => each!(|x| x.log2()),
                Code::Exp => each!(|x| x.exp2()),
                Code::Sin => each!(|x| x.sin()),
                Code::Cos => each!(|x| x.cos()),
                Code::Abs => each!(|x| x.abs()),
                Code::Neg => each!(|x| -x),
                Code::Sat => each!(|x| x.clamp(0.0, 1.0)),
                Code::Sge => each!(|x, y| f32::from(u8::from(x >= y))),
                Code::Slt => each!(|x, y| f32::from(u8::from(x < y))),
                Code::Seq => each!(|x, y| f32::from(u8::from(x == y))),
                Code::Sne => each!(|x, y| f32::from(u8::from(x != y))),
                Code::Ddx | Code::Ddy => {
                    let other = if op.code == Code::Ddx { 1 } else { 2 };
                    for c in 0..4 {
                        let v = &file[a][sa[c]];
                        r[c] = [v[other] - v[0]; 4];
                    }
                }
                Code::Nrm => {
                    let v = [0, 1, 2].map(|c| file[a][sa[c]]);
                    for l in 0..4 {
                        let len = (v[0][l] * v[0][l] + v[1][l] * v[1][l] + v[2][l] * v[2][l]).sqrt();
                        for c in 0..3 {
                            r[c][l] = v[c][l] / len;
                        }
                    }
                }
                Code::Crs => {
                    let x = [0, 1, 2].map(|c| file[a][sa[c]]);
                    let y = [0, 1, 2].map(|c| file[b][sb[c]]);
                    for l in 0..4 {
                        r[0][l] = x[1][l] * y[2][l] - x[2][l] * y[1][l];
                        r[1][l] = x[2][l] * y[0][l] - x[0][l] * y[2][l];
                        r[2][l] = x[0][l] * y[1][l] - x[1][l] * y[0][l];
                        r[3][l] = 1.0;
                    }
                }
                Code::Dp3 => r = [dot(&file[a], &sa, &file[b], &sb, 3); 4],
                Code::Dp4 => r = [dot(&file[a], &sa, &file[b], &sb, 4); 4],
                Code::Matrix(rows, columns) => {
                    r[3] = [1.0; 4];
                    for i in 0..usize::from(rows) {
                        let row = usize::from(op.b.resolve(file, constants, i, SCRATCH_SLOT + 1));
                        r[i] = dot(&file[a], &sa, &file[row], &sb, usize::from(columns));
                    }
                }
                Code::Tex => {
                    if let Some(texture) = &textures[usize::from(op.texture)] {
                        let at = [0, 1, 2].map(|c| file[a][sa[c]]);
                        for l in 0..4 {
                            if active & 1 << l != 0 {
                                let v = if op.cube {
                                    texture.cube([at[0][l], at[1][l], at[2][l]])
                                } else {
                                    texture.flat(at[0][l], at[1][l])
                                };
                                for c in 0..4 {
                                    r[c][l] = v[c];
                                }
                            }
                        }
                    }
                }
                Code::Kil => {
                    let v = &file[a][sa[0]];
                    for l in 0..4 {
                        if v[l] < 0.0 && active & 1 << l != 0 {
                            alive &= !(1 << l);
                        }
                    }
                    if alive == 0 {
                        return 0;
                    }
                    continue;
                }
                Code::Ife | Code::Ine | Code::Ifg | Code::Ifl => {
                    let mut taken = 0;
                    for l in 0..4 {
                        let all = (0..4).all(|c| {
                            let (x, y) = (file[a][sa[c]][l], file[b][sb[c]][l]);
                            match op.code {
                                Code::Ife => x == y,
                                Code::Ine => x != y,
                                Code::Ifg => x > y,
                                _ => x < y,
                            }
                        });
                        taken |= u8::from(all) << l;
                    }
                    stack.push((active, taken));
                    active &= taken;
                    continue;
                }
                Code::Els => {
                    if let Some(&(outer, taken)) = stack.last() {
                        active = outer & !taken;
                    }
                    continue;
                }
                Code::Eif => {
                    if let Some((outer, _)) = stack.pop() {
                        active = outer;
                    }
                    continue;
                }
            }

            let dest = &mut file[usize::from(op.dest)];
            // As above: a single-component result comes from the first one.
            let first = !op.code.is_componentwise() && op.mask.count_ones() == 1;
            for c in 0..4 {
                if op.mask & 1 << c == 0 {
                    continue;
                }
                let v = &r[if first { 0 } else { c }];
                if active == 15 {
                    dest[c] = *v;
                } else {
                    for l in 0..4 {
                        if active & 1 << l != 0 {
                            dest[c][l] = v[l];
                        }
                    }
                }
            }
        }
        alive
    }
}

impl Operand {
    /// The slot to read, after fetching an indirectly indexed constant.
    #[inline(always)]
    fn resolve(&self, file: &mut [Reg], constants: &[[f32; 4]; CONSTANTS], row: usize, scratch: u16) -> u16 {
        let Some(indirect) = &self.indirect else {
            return self.rows[row];
        };
        let index = file[usize::from(indirect.slot)][usize::from(indirect.component)];
        let slot = scratch;
        for l in 0..4 {
            let i = index[l] as usize + usize::from(indirect.offset) + row;
            let v = constants.get(i).copied().unwrap_or_default();
            for c in 0..4 {
                file[usize::from(slot)][c][l] = v[c];
            }
        }
        slot
    }
}

#[inline(always)]
fn dot(a: &Reg, sa: &[usize; 4], b: &Reg, sb: &[usize; 4], n: usize) -> Lane {
    let mut out = [0.0; 4];
    for c in 0..n {
        let (x, y) = (&a[sa[c]], &b[sb[c]]);
        for l in 0..4 {
            out[l] += x[l] * y[l];
        }
    }
    out
}
