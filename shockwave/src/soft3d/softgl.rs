//! The part of WebGL2 that the 3D scene code uses, drawn by the processor.
//!
//! `scene3d.rs` is used as it is: it sets up buffers, textures and the values of its shader through
//! the functions below, and `draw_*` does here in Rust what the shader programs do on a graphics
//! card. Light is worked out at the corners of each triangle, as Director's own 3D did.
//!
//! Row 0 of a picture is the top one (the scene code turns its projection upside down for that).
#![allow(clippy::too_many_arguments, non_snake_case, dead_code)]

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use wasm_bindgen::JsValue;

/// Stand-ins for the two array kinds that carry buffer contents.
pub mod js_sys {
    pub enum Object {
        F(Vec<f32>),
        U(Vec<u32>),
    }
    pub struct Float32Array;
    impl Float32Array {
        pub unsafe fn view(v: &[f32]) -> Object {
            Object::F(v.to_vec())
        }
    }
    pub struct Uint32Array;
    impl Uint32Array {
        pub unsafe fn view(v: &[u32]) -> Object {
            Object::U(v.to_vec())
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Main,
    Particle,
    Outline,
    Other,
}

#[derive(Clone)]
pub struct WebGlShader(Rc<RefCell<String>>);
pub struct Program {
    kind: Cell<Kind>,
    names: RefCell<Vec<String>>,
    vals: RefCell<Vec<Vec<f32>>>,
}
#[derive(Clone)]
pub struct WebGlProgram(Rc<Program>);
#[derive(Clone)]
pub struct WebGlUniformLocation(usize);
#[derive(Clone)]
pub struct WebGlBuffer(Rc<RefCell<js_sys::Object>>);
#[derive(Clone)]
pub struct WebGlTexture(Rc<RefCell<Tex>>);
#[derive(Clone)]
pub struct WebGlRenderbuffer(Rc<RefCell<Vec<i32>>>);
#[derive(Clone)]
pub struct WebGlFramebuffer(Rc<RefCell<Fb>>);
#[derive(Clone)]
pub struct WebGlVertexArrayObject(Rc<RefCell<Vao>>);

#[derive(Default)]
struct Fb {
    color: Option<WebGlTexture>,
    depth: Option<WebGlRenderbuffer>,
}

#[derive(Clone)]
struct Attrib {
    buf: WebGlBuffer,
    size: usize,
    stride: usize,
    offset: usize,
}
#[derive(Default)]
struct Vao {
    attr: [Option<Attrib>; 8],
    on: [bool; 8],
    elem: Option<WebGlBuffer>,
}

/// A texture level with one more column and line, so that the dot after the last one is there: the first
/// again, or the last again where the texture is held at its edge.
type Bordered = Rc<RefCell<Option<((bool, bool), Rc<Vec<u32>>)>>>;
struct Level {
    pad: Bordered,
    w: i32,
    h: i32,
    px: Rc<Vec<u32>>,
}
struct Tex {
    rows: i32, // stage lines that one line of it stands for; 0 as 1
    cols: i32, // the same across
    levels: Vec<Level>,
    clamp: (bool, bool),
    nearest: bool,
    solid: bool, // nothing in it is see-through
}

/// The values the main shader is given, in this order.
const U: &[(&str, usize)] = &[
    ("u_model", 16), ("u_view", 16), ("u_projection", 16), ("u_diffuse_color", 4), ("u_has_vertex_color", 1),
    ("u_ambient_color", 4), ("u_specular_color", 4), ("u_emissive_color", 4), ("u_shininess", 1), ("u_opacity", 1),
    ("u_alpha_threshold", 1), ("u_diffuse_tex", 1), ("u_has_texture", 1), ("u_texture_unlit", 1), ("u_lightmap_tex", 1),
    ("u_has_lightmap", 1), ("u_lightmap_intensity", 1), ("u_has_texcoord2", 1), ("u_texcoord2_direct", 1),
    ("u_layer2_tex", 1), ("u_layer2_blend", 1), ("u_layer2_intensity", 1), ("u_tex_transform", 16),
    ("u_uv_proj_mode", 1), ("u_wrap_transform", 16), ("u_skinning_enabled", 1), ("u_bone_matrices[0]", 768),
    ("u_shader_mode", 1), ("u_toon_steps", 1), ("u_num_lights", 1), ("u_light_pos[0]", 24), ("u_light_color[0]", 24),
    ("u_light_type[0]", 8), ("u_light_atten[0]", 24), ("u_light_dir[0]", 24), ("u_light_spot_angle[0]", 8),
    ("u_light_spot_exp[0]", 8), ("u_camera_pos", 3), ("u_global_ambient", 3), ("u_fog_enabled", 1), ("u_fog_near", 1),
    ("u_fog_far", 1), ("u_fog_color", 3), ("u_fog_mode", 1),
];
const fn slot(name: &str) -> usize {
    let n = name.as_bytes();
    let mut i = 0;
    while i < U.len() {
        let m = U[i].0.as_bytes();
        if m.len() == n.len() {
            let mut k = 0;
            while k < n.len() && m[k] == n[k] {
                k += 1;
            }
            if k == n.len() {
                return i;
            }
        }
        i += 1;
    }
    panic!("no such value")
}

struct State {
    cap: [bool; 5], // blend, depth, cull, scissor, stencil
    depth_mask: bool,
    cull_front: bool,
    add: bool,
    clear: [f32; 4],
    unit: usize,
    tex: [Option<WebGlTexture>; 8],
    array: Option<WebGlBuffer>,
    vao: WebGlVertexArrayObject,
    vao0: WebGlVertexArrayObject,
    fb: Option<WebGlFramebuffer>,
    rb: Option<WebGlRenderbuffer>,
    prog: Option<WebGlProgram>,
    out: Vec<Vert>,
}
pub struct WebGl2RenderingContext {
    s: RefCell<State>,
}

pub struct Param(bool);
impl Param {
    pub fn as_bool(&self) -> Option<bool> {
        Some(self.0)
    }
}

impl WebGl2RenderingContext {
    pub const POINTS: u32 = 0;
    pub const LINES: u32 = 1;
    pub const TRIANGLES: u32 = 4;
    pub const ZERO: u32 = 0;
    pub const ONE: u32 = 1;
    pub const SRC_ALPHA: u32 = 0x302;
    pub const ONE_MINUS_SRC_ALPHA: u32 = 0x303;
    pub const DST_COLOR: u32 = 0x306;
    pub const FUNC_ADD: u32 = 0x8006;
    pub const MIN: u32 = 0x8007;
    pub const MAX: u32 = 0x8008;
    pub const FUNC_REVERSE_SUBTRACT: u32 = 0x800B;
    pub const FRONT: u32 = 0x404;
    pub const BACK: u32 = 0x405;
    pub const CCW: u32 = 0x901;
    pub const LEQUAL: u32 = 0x203;
    pub const BLEND: u32 = 0xBE2;
    pub const DEPTH_TEST: u32 = 0xB71;
    pub const CULL_FACE: u32 = 0xB44;
    pub const SCISSOR_TEST: u32 = 0xC11;
    pub const STENCIL_TEST: u32 = 0xB90;
    pub const DEPTH_BUFFER_BIT: u32 = 0x100;
    pub const COLOR_BUFFER_BIT: u32 = 0x4000;
    pub const ARRAY_BUFFER: u32 = 0x8892;
    pub const ELEMENT_ARRAY_BUFFER: u32 = 0x8893;
    pub const STATIC_DRAW: u32 = 0x88E4;
    pub const DYNAMIC_DRAW: u32 = 0x88E8;
    pub const FLOAT: u32 = 0x1406;
    pub const UNSIGNED_BYTE: u32 = 0x1401;
    pub const UNSIGNED_INT: u32 = 0x1405;
    pub const RGBA: u32 = 0x1908;
    pub const NEAREST: u32 = 0x2600;
    pub const LINEAR: u32 = 0x2601;
    pub const LINEAR_MIPMAP_LINEAR: u32 = 0x2703;
    pub const TEXTURE_MAG_FILTER: u32 = 0x2800;
    pub const TEXTURE_MIN_FILTER: u32 = 0x2801;
    pub const TEXTURE_WRAP_S: u32 = 0x2802;
    pub const TEXTURE_WRAP_T: u32 = 0x2803;
    pub const REPEAT: u32 = 0x2901;
    pub const CLAMP_TO_EDGE: u32 = 0x812F;
    pub const TEXTURE_2D: u32 = 0xDE1;
    pub const TEXTURE_CUBE_MAP: u32 = 0x8513;
    pub const TEXTURE_CUBE_MAP_POSITIVE_X: u32 = 0x8515;
    pub const TEXTURE_CUBE_MAP_NEGATIVE_X: u32 = 0x8516;
    pub const TEXTURE_CUBE_MAP_POSITIVE_Y: u32 = 0x8517;
    pub const TEXTURE_CUBE_MAP_NEGATIVE_Y: u32 = 0x8518;
    pub const TEXTURE_CUBE_MAP_POSITIVE_Z: u32 = 0x8519;
    pub const TEXTURE_CUBE_MAP_NEGATIVE_Z: u32 = 0x851A;
    pub const TEXTURE0: u32 = 0x84C0;
    pub const TEXTURE1: u32 = 0x84C1;
    pub const TEXTURE2: u32 = 0x84C2;
    pub const TEXTURE3: u32 = 0x84C3;
    pub const UNPACK_PREMULTIPLY_ALPHA_WEBGL: u32 = 0x9241;
    pub const FRAMEBUFFER: u32 = 0x8D40;
    pub const READ_FRAMEBUFFER: u32 = 0x8CA8;
    pub const DRAW_FRAMEBUFFER: u32 = 0x8CA9;
    pub const RENDERBUFFER: u32 = 0x8D41;
    pub const COLOR_ATTACHMENT0: u32 = 0x8CE0;
    pub const DEPTH_ATTACHMENT: u32 = 0x8D00;
    pub const DEPTH_COMPONENT16: u32 = 0x81A5;
    pub const FRAGMENT_SHADER: u32 = 0x8B30;
    pub const VERTEX_SHADER: u32 = 0x8B31;
    pub const COMPILE_STATUS: u32 = 0x8B81;
    pub const LINK_STATUS: u32 = 0x8B82;

    pub fn soft() -> Self {
        let v = WebGlVertexArrayObject(Default::default());
        Self {
            s: RefCell::new(State {
                cap: [false; 5],
                depth_mask: true,
                cull_front: false,
                add: false,
                clear: [0.0; 4],
                unit: 0,
                tex: Default::default(),
                array: None,
                vao: v.clone(),
                vao0: v,
                fb: None,
                rb: None,
                prog: None,
                out: Vec::new(),
            }),
        }
    }

    // ---- programs
    pub fn create_shader(&self, _: u32) -> Option<WebGlShader> {
        Some(WebGlShader(Default::default()))
    }
    pub fn shader_source(&self, s: &WebGlShader, src: &str) {
        *s.0.borrow_mut() = src.to_string();
    }
    pub fn compile_shader(&self, _: &WebGlShader) {}
    pub fn get_shader_parameter(&self, _: &WebGlShader, _: u32) -> Param {
        Param(true)
    }
    pub fn get_shader_info_log(&self, _: &WebGlShader) -> Option<String> {
        None
    }
    pub fn delete_shader(&self, _: Option<&WebGlShader>) {}
    pub fn create_program(&self) -> Option<WebGlProgram> {
        Some(WebGlProgram(Rc::new(Program {
            kind: Cell::new(Kind::Other),
            names: Default::default(),
            vals: Default::default(),
        })))
    }
    /// Which program it is shows in its text.
    pub fn attach_shader(&self, p: &WebGlProgram, s: &WebGlShader) {
        let src = s.0.borrow();
        let k = if src.contains("u_bone_matrices") {
            Kind::Main
        } else if src.contains("u_camera_right") {
            Kind::Particle
        } else if src.contains("u_outline_width") {
            Kind::Outline
        } else {
            return;
        };
        p.0.kind.set(k);
        if k == Kind::Main {
            *p.0.names.borrow_mut() = U.iter().map(|u| u.0.to_string()).collect();
            *p.0.vals.borrow_mut() = U.iter().map(|u| vec![0.0; u.1]).collect();
        }
    }
    pub fn link_program(&self, _: &WebGlProgram) {}
    pub fn get_program_parameter(&self, _: &WebGlProgram, _: u32) -> Param {
        Param(true)
    }
    pub fn get_program_info_log(&self, _: &WebGlProgram) -> Option<String> {
        None
    }
    pub fn delete_program(&self, _: Option<&WebGlProgram>) {}
    pub fn use_program(&self, p: Option<&WebGlProgram>) {
        self.s.borrow_mut().prog = p.cloned();
    }
    pub fn get_uniform_location(&self, p: &WebGlProgram, name: &str) -> Option<WebGlUniformLocation> {
        let mut n = p.0.names.borrow_mut();
        if let Some(i) = n.iter().position(|x| x == name) {
            return Some(WebGlUniformLocation(i));
        }
        if p.0.kind.get() == Kind::Main {
            return None;
        }
        n.push(name.to_string());
        p.0.vals.borrow_mut().push(Vec::new());
        Some(WebGlUniformLocation(n.len() - 1))
    }
    fn set(&self, l: Option<&WebGlUniformLocation>, v: &[f32]) {
        let (Some(l), s) = (l, self.s.borrow()) else { return };
        let Some(p) = &s.prog else { return };
        let mut vals = p.0.vals.borrow_mut();
        let Some(x) = vals.get_mut(l.0) else { return };
        if x.len() < v.len() {
            x.resize(v.len(), 0.0);
        }
        x[..v.len()].copy_from_slice(v);
    }
    pub fn uniform1i(&self, l: Option<&WebGlUniformLocation>, a: i32) {
        self.set(l, &[a as f32]);
    }
    pub fn uniform1f(&self, l: Option<&WebGlUniformLocation>, a: f32) {
        self.set(l, &[a]);
    }
    pub fn uniform2f(&self, l: Option<&WebGlUniformLocation>, a: f32, b: f32) {
        self.set(l, &[a, b]);
    }
    pub fn uniform3f(&self, l: Option<&WebGlUniformLocation>, a: f32, b: f32, c: f32) {
        self.set(l, &[a, b, c]);
    }
    pub fn uniform4f(&self, l: Option<&WebGlUniformLocation>, a: f32, b: f32, c: f32, d: f32) {
        self.set(l, &[a, b, c, d]);
    }
    pub fn uniform1fv_with_f32_array(&self, l: Option<&WebGlUniformLocation>, v: &[f32]) {
        self.set(l, v);
    }
    pub fn uniform3fv_with_f32_array(&self, l: Option<&WebGlUniformLocation>, v: &[f32]) {
        self.set(l, v);
    }
    pub fn uniform1iv_with_i32_array(&self, l: Option<&WebGlUniformLocation>, v: &[i32]) {
        let f: Vec<f32> = v.iter().map(|&x| x as f32).collect();
        self.set(l, &f);
    }
    pub fn uniform_matrix4fv_with_f32_array(&self, l: Option<&WebGlUniformLocation>, _: bool, v: &[f32]) {
        self.set(l, v);
    }

    // ---- state
    fn cap(&self, c: u32, on: bool) {
        let i = match c {
            Self::BLEND => 0,
            Self::DEPTH_TEST => 1,
            Self::CULL_FACE => 2,
            Self::SCISSOR_TEST => 3,
            _ => 4,
        };
        self.s.borrow_mut().cap[i] = on;
    }
    pub fn enable(&self, c: u32) {
        self.cap(c, true);
    }
    pub fn disable(&self, c: u32) {
        self.cap(c, false);
    }
    pub fn blend_func(&self, _: u32, d: u32) {
        self.s.borrow_mut().add = d == Self::ONE;
    }
    pub fn blend_func_separate(&self, _: u32, d: u32, _: u32, _: u32) {
        self.s.borrow_mut().add = d == Self::ONE;
    }
    pub fn blend_equation(&self, _: u32) {}
    pub fn depth_mask(&self, on: bool) {
        self.s.borrow_mut().depth_mask = on;
    }
    pub fn depth_func(&self, _: u32) {}
    pub fn color_mask(&self, _: bool, _: bool, _: bool, _: bool) {}
    pub fn cull_face(&self, m: u32) {
        self.s.borrow_mut().cull_front = m == Self::FRONT;
    }
    pub fn front_face(&self, _: u32) {}
    pub fn viewport(&self, _: i32, _: i32, _: i32, _: i32) {}
    pub fn pixel_storei(&self, _: u32, _: i32) {}
    pub fn clear_color(&self, r: f32, g: f32, b: f32, a: f32) {
        self.s.borrow_mut().clear = [r, g, b, a];
    }
    pub fn clear(&self, what: u32) {
        let s = self.s.borrow();
        let Some(fb) = &s.fb else { return };
        let fb = fb.0.borrow();
        if what & Self::COLOR_BUFFER_BIT != 0 {
            if let Some(t) = &fb.color {
                let c = s.clear.map(|x| (x.clamp(0.0, 1.0) * 255.0 + 0.5) as u32);
                let c = c[0] | c[1] << 8 | c[2] << 16 | c[3] << 24;
                if let Some(l) = t.0.borrow_mut().levels.first_mut() {
                    Rc::make_mut(&mut l.px).fill(c);
                    l.pad = Default::default();
                }
            }
        }
        if what & Self::DEPTH_BUFFER_BIT != 0 {
            if let Some(d) = &fb.depth {
                d.0.borrow_mut().fill(BACK as i32);
            }
        }
    }

    // ---- buffers and vertex arrays
    pub fn create_buffer(&self) -> Option<WebGlBuffer> {
        Some(WebGlBuffer(Rc::new(RefCell::new(js_sys::Object::F(Vec::new())))))
    }
    pub fn delete_buffer(&self, _: Option<&WebGlBuffer>) {}
    pub fn bind_buffer(&self, what: u32, b: Option<&WebGlBuffer>) {
        let mut s = self.s.borrow_mut();
        if what == Self::ELEMENT_ARRAY_BUFFER {
            s.vao.0.borrow_mut().elem = b.cloned();
        } else {
            s.array = b.cloned();
        }
    }
    pub fn buffer_data_with_array_buffer_view(&self, what: u32, d: &js_sys::Object, _: u32) {
        let s = self.s.borrow();
        let b = if what == Self::ELEMENT_ARRAY_BUFFER { s.vao.0.borrow().elem.clone() } else { s.array.clone() };
        if let Some(b) = b {
            *b.0.borrow_mut() = match d {
                js_sys::Object::F(v) => js_sys::Object::F(v.clone()),
                js_sys::Object::U(v) => js_sys::Object::U(v.clone()),
            };
        }
    }
    pub fn create_vertex_array(&self) -> Option<WebGlVertexArrayObject> {
        Some(WebGlVertexArrayObject(Default::default()))
    }
    pub fn delete_vertex_array(&self, _: Option<&WebGlVertexArrayObject>) {}
    pub fn bind_vertex_array(&self, v: Option<&WebGlVertexArrayObject>) {
        let mut s = self.s.borrow_mut();
        s.vao = v.cloned().unwrap_or_else(|| s.vao0.clone());
    }
    pub fn enable_vertex_attrib_array(&self, i: u32) {
        self.s.borrow().vao.0.borrow_mut().on[i as usize] = true;
    }
    pub fn disable_vertex_attrib_array(&self, i: u32) {
        self.s.borrow().vao.0.borrow_mut().on[i as usize] = false;
    }
    pub fn vertex_attrib_pointer_with_i32(&self, i: u32, size: i32, _: u32, _: bool, stride: i32, offset: i32) {
        let s = self.s.borrow();
        let size = size as usize;
        s.vao.0.borrow_mut().attr[i as usize] = s.array.clone().map(|buf| Attrib {
            buf,
            size,
            stride: if stride == 0 { size } else { stride as usize / 4 },
            offset: offset as usize / 4,
        });
    }

    // ---- textures
    pub fn create_texture(&self) -> Option<WebGlTexture> {
        Some(WebGlTexture(Rc::new(RefCell::new(Tex { rows: 1, cols: 1, levels: Vec::new(), clamp: (false, false), nearest: false, solid: false }))))
    }
    pub fn delete_texture(&self, _: Option<&WebGlTexture>) {}
    pub fn active_texture(&self, u: u32) {
        self.s.borrow_mut().unit = (u - Self::TEXTURE0) as usize & 7;
    }
    pub fn bind_texture(&self, what: u32, t: Option<&WebGlTexture>) {
        if what == Self::TEXTURE_2D {
            let mut s = self.s.borrow_mut();
            let u = s.unit;
            s.tex[u] = t.cloned();
        }
    }
    fn bound(&self) -> Option<WebGlTexture> {
        let s = self.s.borrow();
        s.tex[s.unit].clone()
    }
    pub fn tex_parameteri(&self, what: u32, name: u32, v: i32) {
        let (Some(t), true) = (self.bound(), what == Self::TEXTURE_2D) else { return };
        let mut t = t.0.borrow_mut();
        match name {
            Self::TEXTURE_WRAP_S => t.clamp.0 = v as u32 == Self::CLAMP_TO_EDGE,
            Self::TEXTURE_WRAP_T => t.clamp.1 = v as u32 == Self::CLAMP_TO_EDGE,
            Self::TEXTURE_MAG_FILTER => t.nearest = v as u32 == Self::NEAREST,
            _ => {}
        }
    }
    pub fn tex_image_2d_with_i32_and_i32_and_i32_and_format_and_type_and_opt_u8_array(
        &self, what: u32, _: i32, _: i32, w: i32, h: i32, _: i32, _: u32, _: u32, data: Option<&[u8]>,
    ) -> Result<(), JsValue> {
        let (Some(t), true) = (self.bound(), what == Self::TEXTURE_2D) else { return Ok(()) };
        let (rows, cols) = if data.is_some() { (1, 1) } else { (rows(), cols()) };
        let (w, h) = (lines(w, cols), lines(h, rows));
        let n = (w.max(0) * h.max(0)) as usize;
        let mut px: Vec<u32> =
            data.map(|d| d.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()).unwrap_or_default();
        px.resize(n, 0);
        let mut t = t.0.borrow_mut();
        t.solid = px.iter().all(|c| c >> 24 == 255);
        t.rows = rows;
        t.cols = cols;
        t.levels = if n == 0 { Vec::new() } else { vec![Level { pad: Default::default(), w, h, px: Rc::new(px) }] };
        Ok(())
    }
    /// Half-size copies, each dot the average of four (colour counts by how solid it is).
    pub fn generate_mipmap(&self, _: u32) {
        let Some(t) = self.bound() else { return };
        let mut t = t.0.borrow_mut();
        t.levels.truncate(1);
        while let Some(l) = t.levels.last().filter(|l| l.w > 1 || l.h > 1) {
            let (w, h) = ((l.w / 2).max(1), (l.h / 2).max(1));
            let mut px = Vec::with_capacity((w * h) as usize);
            for y in 0..h {
                let (y0, y1) = ((y * 2).min(l.h - 1), (y * 2 + 1).min(l.h - 1));
                for x in 0..w {
                    let (x0, x1) = ((x * 2).min(l.w - 1), (x * 2 + 1).min(l.w - 1));
                    let q = [(x0, y0), (x1, y0), (x0, y1), (x1, y1)].map(|(x, y)| l.px[(y * l.w + x) as usize]);
                    let mut o = 0;
                    for sh in [0, 8, 16, 24] {
                        o |= (q.iter().map(|c| c >> sh & 255).sum::<u32>() + 2 >> 2) << sh;
                    }
                    px.push(o);
                }
            }
            t.levels.push(Level { pad: Default::default(), w, h, px: Rc::new(px) });
        }
    }
    pub fn copy_tex_sub_image_2d(&self, _: u32, _: i32, _: i32, _: i32, _: i32, _: i32, w: i32, h: i32) {
        let src = self.s.borrow().fb.as_ref().and_then(|f| f.0.borrow().color.clone());
        let (Some(t), Some(src)) = (self.bound(), src) else { return };
        if Rc::ptr_eq(&t.0, &src.0) {
            return;
        }
        let (rows, cols) = { let s = src.0.borrow(); (s.rows.max(1), s.cols.max(1)) };
        let (w, h) = (lines(w, cols), lines(h, rows));
        let px = src.0.borrow().levels.first().filter(|l| l.w == w && l.h == h).map(|l| l.px.clone());
        if let Some(px) = px {
            let mut t = t.0.borrow_mut();
            t.solid = false;
            t.rows = rows;
            t.cols = cols;
            t.levels = vec![Level { pad: Default::default(), w, h, px }];
        }
    }
    pub fn blit_framebuffer(&self, _: i32, _: i32, _: i32, _: i32, _: i32, _: i32, _: i32, _: i32, _: u32, _: u32) {}

    // ---- pictures drawn into
    pub fn create_framebuffer(&self) -> Option<WebGlFramebuffer> {
        Some(WebGlFramebuffer(Default::default()))
    }
    pub fn create_renderbuffer(&self) -> Option<WebGlRenderbuffer> {
        Some(WebGlRenderbuffer(Default::default()))
    }
    pub fn bind_renderbuffer(&self, _: u32, r: Option<&WebGlRenderbuffer>) {
        self.s.borrow_mut().rb = r.cloned();
    }
    pub fn renderbuffer_storage(&self, _: u32, _: u32, w: i32, h: i32) {
        if let Some(r) = &self.s.borrow().rb {
            *r.0.borrow_mut() = vec![BACK as i32; (lines(w, cols()) * lines(h, rows())) as usize];
        }
    }
    pub fn bind_framebuffer(&self, what: u32, f: Option<&WebGlFramebuffer>) {
        if what == Self::FRAMEBUFFER {
            self.s.borrow_mut().fb = f.cloned();
        }
    }
    pub fn framebuffer_texture_2d(&self, _: u32, _: u32, _: u32, t: Option<&WebGlTexture>, _: i32) {
        if let Some(f) = &self.s.borrow().fb {
            if let Some(t) = t {
                t.0.borrow_mut().solid = false;
            }
            f.0.borrow_mut().color = t.cloned();
        }
    }
    pub fn framebuffer_renderbuffer(&self, _: u32, _: u32, _: u32, r: Option<&WebGlRenderbuffer>) {
        if let Some(f) = &self.s.borrow().fb {
            f.0.borrow_mut().depth = r.cloned();
        }
    }

    // ---- drawing
    pub fn draw_arrays(&self, mode: u32, first: i32, n: i32) {
        let idx: Vec<u32> = (first as u32..(first + n) as u32).collect();
        self.draw(mode, &idx);
    }
    pub fn draw_elements_with_i32(&self, mode: u32, n: i32, _: u32, _: i32) {
        let e = self.s.borrow().vao.0.borrow().elem.clone();
        let Some(e) = e else { return };
        let e = e.0.borrow();
        if let js_sys::Object::U(v) = &*e {
            self.draw(mode, &v[..(n as usize).min(v.len())]);
        }
    }

    fn draw(&self, mode: u32, idx: &[u32]) {
        let s = &mut *self.s.borrow_mut();
        let (Some(p), Some(fb)) = (s.prog.clone(), s.fb.clone()) else { return };
        let kept;
        let mut idx = idx;
        let Some(&(mut hi)) = idx.iter().max() else { return };
        if hi as usize >= s.corners() {
            // A triangle with a corner there is no such thing as is left out.
            let all = s.corners();
            kept = idx.chunks_exact(3).filter(|t| t.iter().all(|&i| (i as usize) < all)).flatten().copied().collect::<Vec<u32>>();
            idx = &kept;
            let Some(&h) = idx.iter().max() else { return };
            hi = h;
        }
        let fb = fb.0.borrow();
        let (Some(ct), Some(dt)) = (fb.color.clone(), fb.depth.clone()) else { return };
        let mut verts = std::mem::take(&mut s.out);
        let vals = p.0.vals.borrow();
        let vao = s.vao.clone();
        let vao = vao.0.borrow();
        let kind = p.0.kind.get();
        let t0 = cpu();
        let mut m = Paint { blend: if !s.cap[0] { 0 } else if s.add { 2 } else { 1 }, opacity: 1.0, ..Default::default() };
        let n = hi as usize + 1;
        let texture = |unit: f32| s.tex.get(unit as usize).cloned().flatten().and_then(|t| Sampler::of(&t.0.borrow()));
        let ok = match kind {
            Kind::Main => {
                let one = |i: usize| vals[i][0];
                if one(const { slot("u_opacity") }) < 0.004 {
                    false
                } else {
                    m.opacity = one(const { slot("u_opacity") });
                    if one(const { slot("u_has_texture") }) > 0.0 {
                        m.tex = texture(one(const { slot("u_diffuse_tex") }));
                        // A texture that is not there reads as black.
                        m.black = m.tex.is_none();
                        m.cut = (one(const { slot("u_alpha_threshold") }) * 255.0) as u32;
                    } else {
                        m.opacity *= vals[const { slot("u_diffuse_color") }][3];
                    }
                    let own_uv = one(const { slot("u_has_texcoord2") }) > 0.0;
                    let (a, b) = (one(const { slot("u_has_lightmap") }) as i32, one(const { slot("u_layer2_blend") }) as i32);
                    if a == 1 || a == 2 {
                        m.layer[0] = texture(one(const { slot("u_lightmap_tex") })).map(|t| Layer { t, how: a as u8, uv2: own_uv, amount: q8(one(const { slot("u_lightmap_intensity") })) });
                    }
                    if b == 5 || ((b == 1 || b == 2) && one(const { slot("u_has_texture") }) > 0.0) {
                        m.layer[1] = texture(one(const { slot("u_layer2_tex") })).map(|t| Layer { t, how: b as u8, uv2: own_uv, amount: q8(one(const { slot("u_layer2_intensity") })) });
                    }
                    if one(const { slot("u_fog_enabled") }) > 0.0 {
                        let c = &vals[const { slot("u_fog_color") }];
                        m.fog = Some(Fog {
                            mode: one(const { slot("u_fog_mode") }) as i32,
                            near: one(const { slot("u_fog_near") }),
                            far: one(const { slot("u_fog_far") }),
                            c: [q255(c[0]), q255(c[1]), q255(c[2])],
                        });
                    }
                    // All of it solid: no need to mix it with what is there.
                    if m.tex.as_ref().is_none_or(|t| t.solid) {
                        m.cut = 0;
                        if m.blend == 1 && m.opacity > 0.998 {
                            m.blend = 0;
                        }
                    }
                    shade_main(&vals, &vao, n, &mut verts, m.layer[1].as_ref().is_some_and(|l| l.how == 5))
                }
            }
            Kind::Particle => {
                let get = |name: &str| p.0.names.borrow().iter().position(|x| x == name).map(|i| vals[i].clone()).unwrap_or_default();
                if get("u_has_tex").first() == Some(&1.0) {
                    m.tex = texture(get("u_tex").first().copied().unwrap_or(0.0));
                } else {
                    m.disc = true;
                }
                shade_particles(&get, &vao, n, &mut verts)
            }
            Kind::Outline => {
                let get = |name: &str| p.0.names.borrow().iter().position(|x| x == name).map(|i| vals[i].clone()).unwrap_or_default();
                shade_outline(&get, &vao, n, &mut verts)
            }
            Kind::Other => false,
        };
        let t1 = cpu();
        if ok {
            let mut ct = ct.0.borrow_mut();
            let mut dt = dt.0.borrow_mut();
            let line = 1.0 / ct.rows.max(1) as f32;
            let across = 1.0 / ct.cols.max(1) as f32;
            if let Some(l) = ct.levels.first_mut() {
                if dt.len() == (l.w * l.h) as usize {
                    let (w, h) = (l.w, l.h);
                    l.pad = Default::default();
                    let mut r = Raster {
                        w,
                        h,
                        px: Rc::make_mut(&mut l.px),
                        z: &mut dt,
                        line: [across, line * line],
                        test: s.cap[1],
                        write: s.cap[1] && s.depth_mask,
                        #[cfg(target_arch = "arm")]
                        plan: None,
                    };
                    let cull = if s.cap[2] { if s.cull_front { 1 } else { -1 } } else { 0 };
                    for v in &mut verts {
                        v.fit(w, h);
                    }
                    #[cfg(target_arch = "arm")]
                    {
                        r.plan = r.plan(&m, cull);
                    }
                    r.all(&m, mode, idx, &verts, cull);
                }
            }
        }
        unsafe {
            STAT.0[0] += 1;
            STAT.0[1] += verts.len() as u64;
            STAT.0[2] += idx.len() as u64 / 3;
            STAT.1[0] += t1 - t0;
            STAT.1[1] += cpu() - t1;
        }
        verts.clear();
        s.out = verts;
    }

    /// The picture of a texture that was drawn into: its width, how many stage dots and lines each dot
    /// stands for, dots (red in the lowest byte).
    pub fn picture(&self, t: &WebGlTexture) -> Option<(usize, usize, usize, Rc<Vec<u32>>)> {
        let t = t.0.borrow();
        t.levels.first().map(|l| (l.w as usize, t.cols.max(1) as usize, t.rows.max(1) as usize, l.px.clone()))
    }
}

thread_local! { static ROWS: Cell<i32> = const { Cell::new(1) }; }
/// How many stage lines one line of a picture drawn from now on stands for.
pub fn set_rows(n: i32) { ROWS.set(n.max(1)); }
fn rows() -> i32 { ROWS.get() }
thread_local! { static COLS: Cell<i32> = const { Cell::new(1) }; }
/// The same across: 1 or 2.
pub fn set_cols(n: i32) { COLS.set(n.clamp(1, 2)); }
fn cols() -> i32 { COLS.get() }
fn lines(h: i32, rows: i32) -> i32 { (h + rows - 1) / rows }

/// What the 3D drawing did so far: draws, corners, triangles, dots; seconds for corners and for dots.
pub static mut STAT: ([u64; 4], [f64; 2]) = ([0; 4], [0.0; 2]);
/// Pictures the same as the one before, pictures, the last one's hash (only with SAME=1).
pub static mut SAME: (u32, u32, u64) = (0, 0, 0);
pub fn watch() -> bool {
    static W: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *W.get_or_init(|| std::env::var("SAME").is_ok())
}
/// CPU time this thread has used, so other programs don't count.
pub fn cpu() -> f64 {
    #[repr(C)]
    struct T { s: std::os::raw::c_long, n: std::os::raw::c_long }
    unsafe extern "C" { fn clock_gettime(c: i32, t: *mut T) -> i32; }
    let mut t = T { s: 0, n: 0 };
    unsafe { clock_gettime(3, &mut t) };
    t.s as f64 + t.n as f64 * 1e-9
}
pub fn report() -> String {
    let (n, s) = unsafe { STAT };
    format!("3D: {} draws, {} corners, {} triangles, {} dots | corners {:.2} s, dots {:.2} s | same {} of {}", n[0], n[1], n[2], n[3], s[0], s[1], unsafe { SAME.0 }, unsafe { SAME.1 })
}

fn q8(x: f32) -> i32 {
    (x.clamp(0.0, 1.0) * 256.0 + 0.5) as i32
}
fn q255(x: f32) -> i32 {
    (x.clamp(0.0, 1.0) * 255.0 + 0.5) as i32
}

// ---------------------------------------------------------------- corners

/// What goes from the corners across a triangle.
/// 0-2 colour (0..255), 3 opacity (0..256), 4-5 texture place, 6-7 second texture place,
/// 8-9 reflection place, 10 distance from the camera.
const NA: usize = 14; // (the last 3: nothing, so that there are always four at a time)
#[derive(Clone, Copy, Default)]
#[repr(C)]
struct Vert {
    p: [f32; 4],
    a: [f32; NA],
    o: u32,      // edges of the view it is outside of
    s: [f32; 3], // place on the picture, 1/w
}

struct Reader<'a> {
    v: Option<std::cell::Ref<'a, js_sys::Object>>,
    size: usize,
    stride: usize,
    offset: usize,
}
impl<'a> Reader<'a> {
    fn of(vao: &'a Vao, i: usize) -> Self {
        match (&vao.attr[i], vao.on[i]) {
            (Some(a), true) => Reader { v: Some(a.buf.0.borrow()), size: a.size, stride: a.stride, offset: a.offset },
            _ => Reader { v: None, size: 0, stride: 0, offset: 0 },
        }
    }
    #[inline]
    fn get(&self, i: usize) -> [f32; 4] {
        let mut o = [0.0, 0.0, 0.0, 1.0];
        if let Some(v) = &self.v {
            if let js_sys::Object::F(v) = &**v {
                let at = self.offset + i * self.stride;
                if let Some(s) = v.get(at..at + self.size) {
                    o[..self.size].copy_from_slice(s);
                }
            }
        }
        o
    }
}

#[inline(always)]
fn mul(m: &[f32], v: [f32; 4]) -> [f32; 4] {
    let mut o = [0.0; 4];
    for i in 0..4 {
        o[i] = m[i] * v[0] + m[4 + i] * v[1] + m[8 + i] * v[2] + m[12 + i] * v[3];
    }
    o
}
fn mat(a: &[f32], b: &[f32]) -> [f32; 16] {
    let mut o = [0.0; 16];
    for c in 0..4 {
        let r = mul(a, [b[c * 4], b[c * 4 + 1], b[c * 4 + 2], b[c * 4 + 3]]);
        o[c * 4..c * 4 + 4].copy_from_slice(&r);
    }
    o
}
#[inline(always)]
fn turn(m: &[f32], v: [f32; 3]) -> [f32; 3] {
    let r = mul(m, [v[0], v[1], v[2], 0.0]);
    [r[0], r[1], r[2]]
}
#[inline(always)]
fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
#[inline(always)]
fn norm(a: [f32; 3]) -> [f32; 3] {
    let l = dot(a, a);
    if l <= 1e-30 {
        return a;
    }
    let l = 1.0 / l.sqrt();
    [a[0] * l, a[1] * l, a[2] * l]
}
#[inline(always)]
fn sub3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn v3(v: &[f32], i: usize) -> [f32; 3] {
    [v[i * 3], v[i * 3 + 1], v[i * 3 + 2]]
}

struct Light {
    kind: i32,
    pos: [f32; 3],
    c: [f32; 3],
    att: [f32; 3],
    dir: [f32; 3],
    cone: f32, // cosine, or 2 = not a spot
    exp: f32,
}

/// The main program's vertex half, and the light part of its other half.
fn shade_main(u: &[Vec<f32>], vao: &Vao, n: usize, out: &mut Vec<Vert>, reflect: bool) -> bool {
    let one = |i: usize| u[i][0];
    let model = &u[const { slot("u_model") }];
    let view = &u[const { slot("u_view") }];
    let vp = mat(&u[const { slot("u_projection") }], view);
    let mvp = mat(&vp, model);
    let skin = one(const { slot("u_skinning_enabled") }) as i32;
    let bones = &u[const { slot("u_bone_matrices[0]") }];
    let textured = one(const { slot("u_has_texture") }) > 0.0;
    let vcol = one(const { slot("u_has_vertex_color") }) > 0.0;
    let direct2 = one(const { slot("u_texcoord2_direct") }) > 0.0;
    let planar = one(const { slot("u_uv_proj_mode") }) == 5.0;
    let wrap = &u[const { slot("u_wrap_transform") }];
    let tt = &u[const { slot("u_tex_transform") }];
    let v = |i: usize| [u[i][0], u[i][1], u[i][2]];
    let (dif, amb, spe, emi) =
        (v(const { slot("u_diffuse_color") }), v(const { slot("u_ambient_color") }), v(const { slot("u_specular_color") }), v(const { slot("u_emissive_color") }));
    let (glob, cam) = (v(const { slot("u_global_ambient") }), v(const { slot("u_camera_pos") }));
    let shiny = one(const { slot("u_shininess") });
    let toon = if one(const { slot("u_shader_mode") }) == 1.0 { one(const { slot("u_toon_steps") }) } else { 0.0 };
    let unlit = one(const { slot("u_texture_unlit") }) > 0.0;
    let light_only = !textured && one(const { slot("u_has_lightmap") }) > 0.0;
    let opacity = 256.0;
    let fog = one(const { slot("u_fog_enabled") }) > 0.0;
    // Light that is the same everywhere.
    let mut base = emi;
    for k in 0..3 {
        base[k] += glob[k] * amb[k];
    }
    let mut lights = Vec::with_capacity(8);
    for i in 0..(one(const { slot("u_num_lights") }) as usize).min(8) {
        let kind = u[const { slot("u_light_type[0]") }][i] as i32;
        let c = v3(&u[const { slot("u_light_color[0]") }], i);
        if kind == 0 {
            for k in 0..3 {
                base[k] += c[k] * amb[k];
            }
            continue;
        }
        if c == [0.0; 3] {
            continue;
        }
        let ang = u[const { slot("u_light_spot_angle[0]") }][i];
        let pos = v3(&u[const { slot("u_light_pos[0]") }], i);
        lights.push(Light {
            kind,
            pos: if kind == 1 { norm(pos) } else { pos },
            c,
            att: v3(&u[const { slot("u_light_atten[0]") }], i),
            dir: v3(&u[const { slot("u_light_dir[0]") }], i),
            cone: if ang > 0.0 { ang.cos() } else { 2.0 },
            exp: u[const { slot("u_light_spot_exp[0]") }][i],
        });
    }
    let r: [Reader; 7] = std::array::from_fn(|i| Reader::of(vao, i));
    if r[0].v.is_none() {
        return false;
    }
    // Nothing of it in view: done.
    if skin <= 0 {
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for i in 0..n {
            let p = r[0].get(i);
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        let mut all = 0x3f;
        for c in 0..8 {
            let p = [if c & 1 == 0 { lo[0] } else { hi[0] }, if c & 2 == 0 { lo[1] } else { hi[1] }, if c & 4 == 0 { lo[2] } else { hi[2] }, 1.0];
            all &= outside(&mul(&mvp, p));
        }
        if all != 0 {
            return false;
        }
    }
    out.reserve(n);
    for i in 0..n {
        let mut p = r[0].get(i);
        p[3] = 1.0;
        let nn = r[1].get(i);
        let mut nn = [nn[0], nn[1], nn[2]];
        let raw = p;
        if skin > 0 {
            let (bi, bw) = (r[4].get(i), r[5].get(i));
            let mut m = [0.0f32; 16];
            for k in 0..4 {
                if bw[k] != 0.0 {
                    let at = (bi[k].max(0.0) as usize).min(47) * 16;
                    for (a, b) in m.iter_mut().zip(&bones[at..at + 16]) {
                        *a += bw[k] * b;
                    }
                }
            }
            p = mul(&m, p);
            nn = turn(&m, nn);
        }
        let mut o = Vert { p: mul(&mvp, p), ..Default::default() };
        o.a[3] = opacity;
        // Texture places.
        let t = r[2].get(i);
        let uv = if planar {
            let q = mul(wrap, raw);
            [q[0], q[1]]
        } else if skin == -1 {
            [t[0], t[1]]
        } else {
            [t[0] + 0.5, 0.5 - t[1]]
        };
        o.a[4] = tt[0] * uv[0] + tt[4] * uv[1] + tt[12];
        o.a[5] = tt[1] * uv[0] + tt[5] * uv[1] + tt[13];
        let t = r[3].get(i);
        let uv2 = if skin == -1 {
            [t[0], t[1]]
        } else if direct2 {
            [t[0], 1.0 - t[1]]
        } else {
            [t[0] + 0.5, 0.5 - t[1]]
        };
        o.a[6] = uv2[0];
        o.a[7] = uv2[1];
        // Light.
        let vc = if vcol { r[6].get(i) } else { [1.0; 4] };
        let dc = if textured { dif } else if vcol { [vc[0], vc[1], vc[2]] } else { dif };
        let need_place = !lights.is_empty() || reflect || fog;
        let w = if need_place { mul(model, p) } else { [0.0; 4] };
        let w = [w[0], w[1], w[2]];
        let to_cam = sub3(cam, w);
        let mut sum = base;
        if light_only {
            for k in 0..3 {
                sum[k] = emi[k] + dc[k];
            }
        } else if !lights.is_empty() {
            let nw = norm(turn(model, nn));
            let vv = norm(to_cam);
            let nl = if dot(nw, vv) < 0.0 { [-nw[0], -nw[1], -nw[2]] } else { nw };
            for l in &lights {
                let (dir, mut att) = if l.kind == 1 {
                    (l.pos, 1.0)
                } else {
                    let d = sub3(l.pos, w);
                    let dist = dot(d, d).sqrt().max(1e-12);
                    let dir = [d[0] / dist, d[1] / dist, d[2] / dist];
                    let mut att = 1.0 / (l.att[0] + l.att[1] * dist + l.att[2] * dist * dist);
                    if l.cone < 1.5 {
                        let c = -dot(dir, l.dir);
                        if c < l.cone {
                            att = 0.0;
                        } else {
                            let e = ((c - l.cone) / 0.02).clamp(0.0, 1.0);
                            att *= e * e * (3.0 - 2.0 * e) * if l.exp == 0.0 { 1.0 } else { c.max(0.0).powf(l.exp) };
                        }
                    }
                    (dir, att)
                };
                if !att.is_finite() {
                    att = 1.0;
                }
                let mut d = dot(nl, dir).max(0.0);
                if toon > 0.0 {
                    d = (d * toon + 0.5).floor() / toon;
                }
                if d <= 0.0 || att <= 0.0 {
                    continue;
                }
                for k in 0..3 {
                    sum[k] += att * d * l.c[k] * dc[k];
                }
                if !textured && shiny > 0.0 {
                    let h = norm([dir[0] + vv[0], dir[1] + vv[1], dir[2] + vv[2]]);
                    let s = dot(nl, h).max(0.0).powf(shiny) * att;
                    for k in 0..3 {
                        sum[k] += l.c[k] * spe[k] * s;
                    }
                }
            }
        }
        if textured {
            for k in 0..3 {
                sum[k] = if unlit { 1.0 } else { sum[k].clamp(0.0, 1.0) * vc[k] };
            }
        }
        for k in 0..3 {
            o.a[k] = sum[k].clamp(0.0, 1.0) * 255.0;
        }
        if reflect {
            let ne = norm(turn(view, norm(turn(model, nn))));
            let pe = mul(view, [w[0], w[1], w[2], 1.0]);
            let inc = norm([pe[0], pe[1], pe[2]]);
            let d = 2.0 * dot(ne, inc);
            let rr = [inc[0] - d * ne[0], inc[1] - d * ne[1], inc[2] - d * ne[2]];
            let m = (2.0 * (rr[0] * rr[0] + rr[1] * rr[1] + (rr[2] + 1.0) * (rr[2] + 1.0)).sqrt()).max(1e-4);
            o.a[8] = rr[0] / m + 0.5;
            o.a[9] = 0.5 - rr[1] / m;
        }
        if fog {
            o.a[10] = dot(to_cam, to_cam).sqrt();
        }
        out.push(o);
    }
    true
}

/// Dust, sparks and water: a flat square per particle that always faces the camera.
fn shade_particles(get: &dyn Fn(&str) -> Vec<f32>, vao: &Vao, n: usize, out: &mut Vec<Vert>) -> bool {
    let vp = get("u_view_projection");
    let (right, up) = (get("u_camera_right"), get("u_camera_up"));
    let f = |s: &str| get(s).first().copied().unwrap_or(0.0);
    let (s0, s1, life, b0, b1) = (f("u_size_start"), f("u_size_end"), f("u_lifetime"), f("u_blend_start"), f("u_blend_end"));
    let (c0, c1) = (get("u_color_start"), get("u_color_end"));
    if vp.len() < 16 || right.len() < 3 || up.len() < 3 || c0.len() < 3 || c1.len() < 3 {
        return false;
    }
    let (rp, ra, rc) = (Reader::of(vao, 0), Reader::of(vao, 1), Reader::of(vao, 2));
    for i in 0..n {
        let (p, c) = (rp.get(i), rc.get(i));
        let t = (ra.get(i)[0] / life).clamp(0.0, 1.0);
        let size = (s0 + (s1 - s0) * t) * 0.25;
        let at = |x: f32, y: f32| {
            mul(&vp, [
                p[0] + (right[0] * x + up[0] * y) * size,
                p[1] + (right[1] * x + up[1] * y) * size,
                p[2] + (right[2] * x + up[2] * y) * size,
                1.0,
            ])
        };
        let (mid, edge) = (at(0.0, 0.0), at(1.0, 0.0));
        let mut o = Vert::default();
        let bad = mid[3] <= 1e-4 || edge[3] <= 1e-4 || {
            let (dx, dy) = (edge[0] / edge[3] - mid[0] / mid[3], edge[1] / edge[3] - mid[1] / mid[3]);
            dx * dx + dy * dy > 1.0
        };
        o.p = if bad { [2.0, 2.0, 2.0, 1.0] } else { at(c[0], c[1]) };
        for k in 0..3 {
            o.a[k] = (c0[k] + (c1[k] - c0[k]) * t).clamp(0.0, 1.0) * 255.0;
        }
        o.a[3] = ((b0 + (b1 - b0) * t) / 100.0).clamp(0.0, 1.0) * 256.0;
        o.a[4] = c[0] * 0.5 + 0.5;
        o.a[5] = c[1] * 0.5 + 0.5;
        out.push(o);
    }
    true
}

fn shade_outline(get: &dyn Fn(&str) -> Vec<f32>, vao: &Vao, n: usize, out: &mut Vec<Vert>) -> bool {
    let (m, v, p, c) = (get("u_model"), get("u_view"), get("u_projection"), get("u_outline_color"));
    let w = get("u_outline_width").first().copied().unwrap_or(0.0);
    if m.len() < 16 || v.len() < 16 || p.len() < 16 || c.len() < 4 {
        return false;
    }
    let mvp = mat(&mat(&p, &v), &m);
    let (rp, rn) = (Reader::of(vao, 0), Reader::of(vao, 1));
    for i in 0..n {
        let (a, b) = (rp.get(i), rn.get(i));
        let mut o = Vert { p: mul(&mvp, [a[0] + b[0] * w, a[1] + b[1] * w, a[2] + b[2] * w, 1.0]), ..Default::default() };
        for k in 0..3 {
            o.a[k] = c[k].clamp(0.0, 1.0) * 255.0;
        }
        o.a[3] = c[3].clamp(0.0, 1.0) * 256.0;
        out.push(o);
    }
    true
}

// ---------------------------------------------------------------- dots

type Lv = (i32, i32, Rc<Vec<u32>>, Bordered);
#[derive(Clone)]
struct Sampler {
    lv: Vec<Lv>,
    clamp: (bool, bool),
    nearest: bool,
    solid: bool,
}
impl Sampler {
    fn of(t: &Tex) -> Option<Self> {
        if t.levels.is_empty() {
            return None;
        }
        Some(Self {
            lv: t.levels.iter().map(|l| (l.w, l.h, l.px.clone(), l.pad.clone())).collect(),
            clamp: t.clamp,
            nearest: t.nearest,
            solid: t.solid,
        })
    }
}
#[inline(always)]
fn wrapped(i: i32, n: i32, clamp: bool) -> i32 {
    if clamp {
        i.clamp(0, n - 1)
    } else if n & (n - 1) == 0 {
        i & (n - 1)
    } else {
        i.rem_euclid(n)
    }
}
/// a and b mixed, f of 256 parts b.
#[inline(always)]
fn mix(a: u32, b: u32, f: u32) -> u32 {
    let g = 256 - f;
    let rb = ((a & 0xff00ff) * g + (b & 0xff00ff) * f) >> 8 & 0xff00ff;
    let ag = ((a >> 8 & 0xff00ff) * g + (b >> 8 & 0xff00ff) * f) & 0xff00ff00;
    rb | ag
}
/// 0..255 as 0..256.
#[inline(always)]
fn up(x: u32) -> u32 {
    x + (x >> 7)
}
/// Rounded up and down. The library's own are slow on the MiSTer.
#[inline(always)]
fn ceil(x: f32) -> i32 {
    let i = x as i32;
    i.wrapping_add(((i as f32) < x) as i32)
}
#[inline(always)]
fn floor(x: f32) -> f32 {
    let i = x as i32 as f32;
    if i > x { i - 1.0 } else { i }
}

/// The two texels beside each place on one side of a texture, held inside it. False: it needs the slow way.
#[inline(always)]
fn along<const W: usize>(u: &[i32; W], n: i32, clamp: bool, span: i32, a: &mut [i32; W], b: &mut [i32; W]) -> bool {
    let m = n - 1;
    if clamp {
        for i in 0..W {
            let x = u[i] >> 16;
            a[i] = x.max(0).min(m);
            b[i] = (x + 1).max(0).min(m);
        }
    } else if n & m == 0 {
        for i in 0..W {
            let x = u[i] >> 16;
            a[i] = x & m;
            b[i] = x + 1 & m;
        }
    } else {
        // Never further than one whole texture outside: once back in is enough.
        if span >= n - 1 {
            return false;
        }
        for i in 0..W {
            let x = u[i] >> 16;
            let x = x + (x >> 31 & n);
            let x = x - (!(x - n) >> 31 & n);
            a[i] = x;
            b[i] = x + 1 & !(!(x + 1 - n) >> 31);
        }
    }
    true
}
/// Dots of a texture level from (u, v) on, both in texels with 16 bits after the point.
#[inline(always)]
fn sample<const W: usize>(l: &Lv, cl: (bool, bool), near: bool, (u, v, du, dv): (i32, i32, i32, i32), out: &mut [u32; W]) {
    let (w, h) = (l.0, l.1);
    let p = &l.2[..(w * h) as usize];
    let half = if near { 0 } else { 0x8000 };
    let (u, v) = (u.wrapping_sub(half), v.wrapping_sub(half));
    let (mut us, mut vs) = ([0i32; W], [0i32; W]);
    for i in 0..W {
        us[i] = u.wrapping_add(du.wrapping_mul(i as i32));
        vs[i] = v.wrapping_add(dv.wrapping_mul(i as i32));
    }
    let (mut x0, mut x1, mut y0, mut y1) = ([0i32; W], [0i32; W], [0i32; W], [0i32; W]);
    let far = |a: i32, d: i32| (a >> 16).unsigned_abs().max((a.wrapping_add(d.wrapping_mul(W as i32)) >> 16).unsigned_abs()) as i32;
    // u starts inside the texture, so what counts is how far 16 steps go.
    let go = |a: i32, d: i32, n: i32| (far(a, d) - n + 1).max((d.unsigned_abs() as i32 >> 16) * W as i32 + 1);
    if !along(&us, w, cl.0, go(u, du, w), &mut x0, &mut x1) {
        for i in 0..W {
            (x0[i], x1[i]) = (wrapped(us[i] >> 16, w, false), wrapped((us[i] >> 16) + 1, w, false));
        }
    }
    if !along(&vs, h, cl.1, go(v, dv, h), &mut y0, &mut y1) {
        for i in 0..W {
            (y0[i], y1[i]) = (wrapped(vs[i] >> 16, h, false), wrapped((vs[i] >> 16) + 1, h, false));
        }
    }
    let mut at = [0i32; W];
    for i in 0..W {
        at[i] = y0[i] * w + x0[i];
    }
    // Safe: x is held inside the width and y inside the height just above.
    if near {
        for i in 0..W {
            out[i] = unsafe { *p.get_unchecked(at[i] as usize) };
        }
        return;
    }
    let mut down = [0i32; W];
    let mut fx = [0u32; W];
    let mut fy = [0u32; W];
    for i in 0..W {
        x1[i] -= x0[i];
        down[i] = y1[i] * w + x0[i];
        fx[i] = (us[i] >> 8 & 255) as u32;
        fy[i] = (vs[i] >> 8 & 255) as u32;
    }
    let (mut a, mut b, mut c, mut d) = ([0u32; W], [0u32; W], [0u32; W], [0u32; W]);
    for i in 0..W {
        unsafe {
            a[i] = *p.get_unchecked(at[i] as usize);
            b[i] = *p.get_unchecked((at[i] + x1[i]) as usize);
            c[i] = *p.get_unchecked(down[i] as usize);
            d[i] = *p.get_unchecked((down[i] + x1[i]) as usize);
        }
    }
    for i in 0..W {
        out[i] = mix(mix(a[i], b[i], fx[i]), mix(c[i], d[i], fx[i]), fy[i]);
    }
}
/// The size of a texture nearest to one texel per dot. k: where its place is among the values.
#[inline(always)]
fn size_of<const G: usize>(s: &Sampler, k: usize, a: &[f32; G], gx: &[f32; G], gy: &[f32; G], line: [f32; 2]) -> usize {
    if s.lv.len() < 2 || s.nearest {
        return 0;
    }
    let (tw, th) = (s.lv[0].0 as f32, s.lv[0].1 as f32);
    let d = |g: &[f32; G], k: usize| (g[k] - a[k] * g[0]) * a[0];
    let sq = |x: f32| x * x;
    let rx = (sq(d(gx, k) * tw) + sq(d(gx, k + 1) * th)) * line[0];
    let ry = (sq(d(gy, k) * tw) + sq(d(gy, k + 1) * th)) * line[1];
    let r = if rx > ry { rx } else { ry };
    if !(r > 2.0) {
        return 0;
    }
    // Half the power of two of r, rounded.
    let e = (((if r < 1e18 { r } else { 1e18 }).to_bits() >> 23) as i32 - 127 + 1) / 2;
    (e as usize).min(s.lv.len() - 1)
}

struct Layer {
    t: Sampler,
    how: u8, // 1 multiply, 2 add, 5 reflection
    uv2: bool,
    amount: i32,
}
struct Fog {
    mode: i32,
    near: f32,
    far: f32,
    c: [i32; 3],
}
impl Fog {
    /// How much of the surface is left, of 256.
    fn left(&self, d: f32) -> i32 {
        let f = match self.mode {
            0 => (self.far - d) / (self.far - self.near),
            1 => (-4.605_170_2 / self.far * d).exp(),
            _ => {
                let x = 2.145_966 / self.far * d;
                (-x * x).exp()
            }
        };
        if f.is_nan() { 256 } else { q8(f) }
    }
}
#[derive(Default)]
struct Paint {
    tex: Option<Sampler>,
    black: bool,
    layer: [Option<Layer>; 2],
    fog: Option<Fog>,
    opacity: f32,
    cut: u32,
    blend: u8, // 0 none, 1 see-through, 2 add
    disc: bool,
}
impl Layer {
    /// Where its place is among the values.
    #[inline]
    fn k(&self) -> usize {
        if self.how == 5 { 10 } else if self.uv2 { 8 } else { 6 }
    }
}
impl Paint {
    /// How many of a corner's values this needs, plus the two that come before them.
    fn values(&self) -> usize {
        let l = |f: &dyn Fn(&Layer) -> bool| self.layer.iter().flatten().any(|l| f(l));
        if self.fog.is_some() {
            13
        } else if l(&|l| l.how == 5) {
            12
        } else if l(&|l| l.uv2) {
            10
        } else if self.tex.is_some() || self.disc || l(&|_| true) {
            8
        } else {
            6
        }
    }
}

/// Which edges of the view a corner is outside of.
#[inline(always)]
fn outside(p: &[f32; 4]) -> u32 {
    let w = p[3];
    (p[0] < -w) as u32
        | ((p[0] > w) as u32) << 1
        | ((p[1] < -w) as u32) << 2
        | ((p[1] > w) as u32) << 3
        | ((p[2] < -w) as u32) << 4
        | ((p[2] > w) as u32) << 5
}
impl Vert {
    /// Works out where the corner is on the picture.
    #[inline]
    fn fit(&mut self, w: i32, h: i32) {
        self.o = outside(&self.p);
        let iw = 1.0 / self.p[3].max(1e-9);
        self.s = [(self.p[0] * iw + 1.0) * 0.5 * w as f32, (self.p[1] * iw + 1.0) * 0.5 * h as f32, iw];
    }
}
/// Can any dot of this triangle be seen? Only its place counts here, not what is in front.
#[inline(always)]
fn seen(a: &Vert, b: &Vert, c: &Vert, cull: i32) -> bool {
    if a.o & b.o & c.o != 0 {
        return false;
    }
    if a.o | b.o | c.o != 0 {
        return true;
    }
    let area = (b.s[0] - a.s[0]) * (c.s[1] - a.s[1]) - (c.s[0] - a.s[0]) * (b.s[1] - a.s[1]);
    if area == 0.0 || !area.is_finite() || (cull > 0 && area > 0.0) || (cull < 0 && area < 0.0) {
        return false;
    }
    // Between two rows or two columns of dots: nothing to draw.
    let empty = |k: usize| {
        let (lo, hi) = (a.s[k].min(b.s[k]).min(c.s[k]), a.s[k].max(b.s[k]).max(c.s[k]));
        ceil(lo - 0.5) >= ceil(hi - 0.5)
    };
    !empty(0) && !empty(1)
}

/// Depth is a whole number: 0 at the front, this at the back.
const BACK: f32 = 1073741824.0;
struct Raster<'a> {
    line: [f32; 2], // for the choice of the level: 1 / stage dots per dot, 1 / stage lines per line squared
    w: i32,
    h: i32,
    px: &'a mut Vec<u32>,
    z: &'a mut Vec<i32>,
    test: bool,
    write: bool,
    #[cfg(target_arch = "arm")]
    plan: Option<(Draw, Vec<CLevel>)>,
}

/// 1/w, depth, then the corner values divided by w (as many as are needed).
#[derive(Clone, Copy)]
struct Pt<const G: usize> {
    x: f32,
    y: f32,
    g: [f32; G],
}

impl Raster<'_> {
    fn all(&mut self, m: &Paint, mode: u32, idx: &[u32], v: &[Vert], cull: i32) {
        match (mode, m.values()) {
            (WebGl2RenderingContext::TRIANGLES, 6) => self.triangles::<6>(m, idx, v, cull),
            (WebGl2RenderingContext::TRIANGLES, 8) => self.triangles::<8>(m, idx, v, cull),
            (WebGl2RenderingContext::TRIANGLES, 10) => self.triangles::<10>(m, idx, v, cull),
            (WebGl2RenderingContext::TRIANGLES, 12) => self.triangles::<12>(m, idx, v, cull),
            (WebGl2RenderingContext::TRIANGLES, _) => self.triangles::<13>(m, idx, v, cull),
            (WebGl2RenderingContext::LINES, _) => idx.chunks_exact(2).for_each(|t| self.line(m, &v[t[0] as usize], &v[t[1] as usize])),
            _ => idx.iter().for_each(|&i| self.line(m, &v[i as usize], &v[i as usize])),
        }
    }
    fn triangles<const G: usize>(&mut self, m: &Paint, idx: &[u32], v: &[Vert], cull: i32) {
        for t in idx.chunks_exact(3) {
            let (a, b, c) = (&v[t[0] as usize], &v[t[1] as usize], &v[t[2] as usize]);
            if seen(a, b, c, cull) {
                self.triangle::<G>(m, a, b, c, cull);
            }
        }
    }

    fn triangle<const G: usize>(&mut self, m: &Paint, a: &Vert, b: &Vert, c: &Vert, cull: i32) {
        let any = a.o | b.o | c.o;
        if any == 0 {
            // Small and as good as flat to the camera: no need for exact perspective.
            let (lo, hi) = (a.s[2].min(b.s[2]).min(c.s[2]), a.s[2].max(b.s[2]).max(c.s[2]));
            let far = |k: usize| a.s[k].max(b.s[k]).max(c.s[k]) - a.s[k].min(b.s[k]).min(c.s[k]);
            let easy = hi - lo < lo * 0.02 && far(0) < 32.0 && far(1) < 32.0;
            #[cfg(target_arch = "arm")]
            if self.planned::<G>(m, a, b, c, easy, cull) {
                return;
            }
            self.flat::<G>(m, &[Self::place(a, easy), Self::place(b, easy), Self::place(c, easy)], cull);
            return;
        }
        // Cut off what is outside: every edge of the view adds one corner at most.
        let mut poly = [Vert::default(); 10];
        let mut next = poly;
        (poly[0], poly[1], poly[2]) = (*a, *b, *c);
        let mut n = 3;
        for e in 0..6 {
            if any >> e & 1 == 0 {
                continue;
            }
            let side = |v: &Vert| {
                let s = v.p[e / 2];
                v.p[3] + if e & 1 == 0 { s } else { -s }
            };
            let mut k = 0;
            for i in 0..n {
                let (p, q) = (&poly[i], &poly[(i + 1) % n]);
                let (dp, dq) = (side(p), side(q));
                if dp >= 0.0 {
                    next[k] = *p;
                    k += 1;
                }
                if (dp >= 0.0) != (dq >= 0.0) {
                    let t = dp / (dp - dq);
                    let mut v = *p;
                    for k in 0..4 {
                        v.p[k] += (q.p[k] - p.p[k]) * t;
                    }
                    for k in 0..G - 2 {
                        v.a[k] += (q.a[k] - p.a[k]) * t;
                    }
                    next[k] = v;
                    k += 1;
                }
            }
            std::mem::swap(&mut poly, &mut next);
            n = k;
            if n < 3 {
                return;
            }
        }
        let mut p = [Pt::<G> { x: 0.0, y: 0.0, g: [0.0; G] }; 10];
        for i in 0..n {
            poly[i].fit(self.w, self.h);
            p[i] = Self::place(&poly[i], false);
        }
        #[cfg(target_arch = "arm")]
        if self.plan.is_some() {
            for i in 1..n - 1 {
                self.planned::<G>(m, &poly[0], &poly[i], &poly[i + 1], false, cull);
            }
            return;
        }
        for i in 1..n - 1 {
            self.flat(m, &[p[0], p[i], p[i + 1]], cull);
        }
    }

    #[inline]
    fn place<const G: usize>(v: &Vert, easy: bool) -> Pt<G> {
        let iw = if easy { 1.0 } else { v.s[2] };
        let mut g = [0.0; G];
        g[0] = iw;
        g[1] = v.p[2] * v.s[2] * 0.5 + 0.5;
        for k in 2..G {
            g[k] = v.a[k - 2] * iw;
        }
        Pt { x: v.s[0], y: v.s[1], g }
    }

    fn flat<const G: usize>(&mut self, m: &Paint, p: &[Pt<G>; 3], cull: i32) {
        let (dx1, dy1) = (p[1].x - p[0].x, p[1].y - p[0].y);
        let (dx2, dy2) = (p[2].x - p[0].x, p[2].y - p[0].y);
        let area = dx1 * dy2 - dx2 * dy1;
        if area == 0.0 || !area.is_finite() || (cull > 0 && area > 0.0) || (cull < 0 && area < 0.0) {
            return;
        }
        let ia = 1.0 / area;
        let (mut gx, mut gy) = ([0.0f32; G], [0.0f32; G]);
        for k in 0..G {
            let (d1, d2) = (p[1].g[k] - p[0].g[k], p[2].g[k] - p[0].g[k]);
            gx[k] = (d1 * dy2 - d2 * dy1) * ia;
            gy[k] = (d2 * dx1 - d1 * dx2) * ia;
        }
        let (mut t, mut c, mut b) = (&p[0], &p[1], &p[2]);
        if c.y < t.y {
            std::mem::swap(&mut t, &mut c);
        }
        if b.y < c.y {
            std::mem::swap(&mut c, &mut b);
        }
        if c.y < t.y {
            std::mem::swap(&mut t, &mut c);
        }
        let sizes = (p[0].g[0] == 1.0 && p[1].g[0] == 1.0 && p[2].g[0] == 1.0).then(|| {
            let v = &p[0].g;
            let of = |s: Option<&Sampler>, k: usize| s.map_or(0, |s| size_of(s, k, v, &gx, &gy, self.line));
            [of(m.tex.as_ref(), 6), m.layer[0].as_ref().map_or(0, |l| of(Some(&l.t), l.k())), m.layer[1].as_ref().map_or(0, |l| of(Some(&l.t), l.k()))]
        });
        let row = |y: f32| ceil(y - 0.5);
        let (y0, y1, y2) = (row(t.y).max(0), row(c.y).clamp(0, self.h), row(b.y).min(self.h));
        if y0 >= y2 {
            return;
        }
        let long = (b.x - t.x) / (b.y - t.y);
        let (s0, s1) = ((c.x - t.x) / (c.y - t.y), (b.x - c.x) / (b.y - c.y));
        // Is the middle corner to the left of the long side?
        let left = c.x < t.x + long * (c.y - t.y);
        for y in y0..y2 {
            let fy = y as f32 + 0.5;
            let xl = t.x + long * (fy - t.y);
            let xs = if y < y1 { t.x + s0 * (fy - t.y) } else { c.x + s1 * (fy - c.y) };
            let (a, z) = if left { (xs, xl) } else { (xl, xs) };
            let (x0, x1) = (ceil(a - 0.5).max(0), ceil(z - 0.5).min(self.w));
            if x0 < x1 {
                let (ox, oy) = (x0 as f32 + 0.5 - p[0].x, fy - p[0].y);
                let mut g = [0.0f32; G];
                for k in 0..G {
                    g[k] = p[0].g[k] + gx[k] * ox + gy[k] * oy;
                }
                self.span(m, y, x0, x1, g, &gx, &gy, sizes);
            }
        }
    }

    /// One row of a triangle, 16 dots at a time: exact perspective at the ends, straight between.
    fn span<const G: usize>(&mut self, m: &Paint, y: i32, x0: i32, x1: i32, mut g: [f32; G], gx: &[f32; G], gy: &[f32; G], sizes: Option<[usize; 3]>) {
        let row = (y * self.w) as usize;
        let mut x = x0;
        // The values as they are at a dot. (The first is what 1/w was divided into.)
        let ends = |g: &[f32; G]| {
            if g[0] == 1.0 {
                return *g;
            }
            let w = 1.0 / g[0];
            let mut v = [w; G];
            for k in 2..G {
                v[k] = g[k] * w;
            }
            v
        };
        let mut v = ends(&g);
        while x < x1 {
            let n = (x1 - x).min(16);
            let mut g2 = g;
            for k in 0..G {
                g2[k] += gx[k] * n as f32;
            }
            // The last end is a dot past the edge: 1/w can turn over there.
            let last = x + n >= x1;
            let v2 = if last && n > 1 && g[0] != 1.0 {
                let mut e = g;
                for k in 0..G {
                    e[k] += gx[k] * (n - 1) as f32;
                }
                let mut v2 = ends(&e);
                let f = n as f32 / (n - 1) as f32;
                for k in 2..G {
                    v2[k] = v[k] + (v2[k] - v[k]) * f;
                }
                v2
            } else if last && n == 1 {
                v
            } else {
                ends(&g2)
            };
            self.dots(m, row + x as usize, n as usize, g[1], gx[1], &v, &v2, gx, gy, sizes);
            g = g2;
            v = v2;
            x += n;
        }
    }

    /// Up to 16 dots.
    #[inline]
    fn dots<const G: usize>(&mut self, m: &Paint, at: usize, n: usize, z: f32, dz: f32, a: &[f32; G], b: &[f32; G], gx: &[f32; G], gy: &[f32; G], sizes: Option<[usize; 3]>) {
        match n {
            0..=4 => self.lanes::<G, 4>(m, at, n, z, dz, a, b, gx, gy, sizes),
            5..=8 => self.lanes::<G, 8>(m, at, n, z, dz, a, b, gx, gy, sizes),
            _ => self.lanes::<G, 16>(m, at, n, z, dz, a, b, gx, gy, sizes),
        }
    }
    /// The first n of W dots. Every step goes over all W, so the processor can do several at once.
    fn lanes<const G: usize, const W: usize>(&mut self, m: &Paint, at: usize, n: usize, z: f32, dz: f32, a: &[f32; G], b: &[f32; G], gx: &[f32; G], gy: &[f32; G], sizes: Option<[usize; 3]>) {
        let whole = at + W <= self.z.len();
        let (z, dz) = ((z * BACK) as i32, (dz * BACK) as i32);
        let mut zs = [0i32; W];
        if whole {
            zs.copy_from_slice(&self.z[at..at + W]);
        } else {
            zs[..n].copy_from_slice(&self.z[at..at + n]);
        }
        // Which dots are drawn at all, and in front of what is there: all ones or 0.
        let mut vis = [0u32; W];
        let mut zn = [0i32; W];
        for i in 0..W {
            zn[i] = z.wrapping_add(dz.wrapping_mul(i as i32));
            vis[i] = 0u32.wrapping_sub(((i as i32) < n as i32) as u32);
        }
        if self.test {
            let mut any = 0;
            for i in 0..W {
                vis[i] &= 0u32.wrapping_sub((zn[i] <= zs[i]) as u32);
                any |= vis[i];
            }
            if any == 0 {
                return;
            }
        }
        unsafe { STAT.0[3] += n as u64 };
        let per = PER[n];
        let line = self.line;
        let place = |s: &Sampler, j: usize, k: usize, out: &mut [u32; W]| {
            let l = match sizes {
                Some(l) => l[j],
                None => size_of(s, k, a, gx, gy, line),
            };
            let (tw, th) = (s.lv[l].0 as f32, s.lv[l].1 as f32);
            let (fu, fv) = (if s.clamp.0 { 0.0 } else { floor(a[k]) }, if s.clamp.1 { 0.0 } else { floor(a[k + 1]) });
            let q = |x: f32| (x * 65536.0) as i32;
            let go = (q((a[k] - fu) * tw), q((a[k + 1] - fv) * th), q((b[k] - a[k]) * per * tw), q((b[k + 1] - a[k + 1]) * per * th));
            sample(&s.lv[l], s.clamp, s.nearest, go, out);
        };
        let mut c = [!0u32; W];
        if let Some(s) = &m.tex {
            place(s, 0, 6, &mut c);
            if m.cut > 0 {
                for i in 0..W {
                    vis[i] &= 0u32.wrapping_sub((c[i] >> 24 >= m.cut) as u32);
                }
            }
        } else if m.black {
            c = [0xff00_0000; W];
        }
        // How solid each dot is, of 256.
        let mut al = [256u32; W];
        if m.blend != 0 {
            let o = (m.opacity.clamp(0.0, 1.0) * 256.0 + 0.5) as i32;
            let (p, q) = ((a[5].clamp(0.0, 256.0) * 65536.0) as i32, (b[5].clamp(0.0, 256.0) * 65536.0) as i32);
            let d = ((q - p) as f32 * per) as i32;
            for i in 0..W {
                al[i] = ((o * (p.wrapping_add(d.wrapping_mul(i as i32)) >> 16) >> 8) as u32 * up(c[i] >> 24) >> 8).min(256);
            }
            if m.disc {
                for i in 0..W {
                    let q = |k: usize| (a[k] + (b[k] - a[k]) * per * i as f32 - 0.5) * 2.0;
                    let d = q(6) * q(6) + q(7) * q(7);
                    if d > 1.0 {
                        vis[i] = 0;
                    } else {
                        al[i] = (al[i] as f32 * (1.0 - d)) as u32;
                    }
                }
            }
        }
        // The light. Full light leaves a dot as it is.
        if !m.black && (a[2].min(a[3]).min(a[4]) < 254.99 || b[2].min(b[3]).min(b[4]) < 254.99) {
            let (mut l, mut d) = ([0i32; 3], [0i32; 3]);
            for k in 0..3 {
                let (p, q) = (a[k + 2].clamp(0.0, 255.0), b[k + 2].clamp(0.0, 255.0));
                l[k] = (p * 65536.0) as i32;
                d[k] = ((q - p) * per * 65536.0) as i32;
            }
            if m.tex.is_some() {
                for i in 0..W {
                    let f = |k: usize| up((l[k].wrapping_add(d[k].wrapping_mul(i as i32)) >> 16) as u32 & 255);
                    let t = c[i];
                    c[i] = (t & 255) * f(0) >> 8 | (t >> 8 & 255) * f(1) & 0xff00 | ((t >> 16 & 255) * f(2) >> 8) << 16;
                }
            } else {
                for i in 0..W {
                    let f = |k: usize| l[k].wrapping_add(d[k].wrapping_mul(i as i32)) as u32 >> 16 & 255;
                    c[i] = f(0) | f(1) << 8 | f(2) << 16;
                }
            }
        }
        for (j, l) in m.layer.iter().enumerate() {
            let Some(l) = l else { continue };
            let mut t = [0u32; W];
            place(&l.t, j + 1, l.k(), &mut t);
            let amount = l.amount as u32;
            match l.how {
                1 => {
                    for i in 0..W {
                        let f = |sh: u32| 256 - ((256 - up(t[i] >> sh & 255)) * amount + 255 >> 8);
                        let q = c[i];
                        c[i] = (q & 255) * f(0) >> 8 | (q >> 8 & 255) * f(8) & 0xff00 | ((q >> 16 & 255) * f(16) >> 8) << 16;
                    }
                }
                2 => {
                    for i in 0..W {
                        let f = |sh: u32| ((c[i] >> sh & 255) + (up(t[i] >> sh & 255) * amount >> 8)).min(255);
                        c[i] = f(0) | f(8) << 8 | f(16) << 16;
                    }
                }
                _ => {
                    for i in 0..W {
                        c[i] = mix(c[i], t[i], amount);
                    }
                }
            }
        }
        if let Some(g) = &m.fog {
            let (p, q) = (g.left(a[12]), g.left(b[12]));
            let d = ((q - p) as f32 * 65536.0 * per) as i32;
            let fc = g.c[0] as u32 | (g.c[1] as u32) << 8 | (g.c[2] as u32) << 16;
            for i in 0..W {
                c[i] = mix(fc, c[i], ((p << 16).wrapping_add(d.wrapping_mul(i as i32)) >> 16) as u32 & 511);
            }
        }
        if self.write {
            for i in 0..W {
                zs[i] ^= (zs[i] ^ zn[i]) & vis[i] as i32;
            }
            if whole {
                self.z[at..at + W].copy_from_slice(&zs);
            } else {
                self.z[at..at + n].copy_from_slice(&zs[..n]);
            }
        }
        let mut px = [0u32; W];
        if whole {
            px.copy_from_slice(&self.px[at..at + W]);
        } else {
            px[..n].copy_from_slice(&self.px[at..at + n]);
        }
        match m.blend {
            0 => {
                for i in 0..W {
                    px[i] ^= (px[i] ^ (c[i] | 0xff00_0000)) & vis[i];
                }
            }
            1 => {
                for i in 0..W {
                    px[i] ^= (px[i] ^ mix(px[i], c[i] | 0xff00_0000, al[i])) & vis[i];
                }
            }
            _ => {
                for i in 0..W {
                    let f = |sh: u32| ((px[i] >> sh & 255) + ((c[i] >> sh & 255) * al[i] >> 8)).min(255);
                    let q = f(0) | f(8) << 8 | f(16) << 16 | (al[i] + (px[i] >> 24)).min(255) << 24;
                    px[i] ^= (px[i] ^ q) & vis[i];
                }
            }
        }
        if whole {
            self.px[at..at + W].copy_from_slice(&px);
        } else {
            self.px[at..at + n].copy_from_slice(&px[..n]);
        }
    }

    /// Lines of a wire model, and points (a line of no length).
    fn line(&mut self, m: &Paint, a: &Vert, b: &Vert) {
        let (mut a, mut b) = (*a, *b);
        if a.o & b.o != 0 {
            return;
        }
        for e in 0..6 {
            let side = |v: &Vert| v.p[3] + if e & 1 == 0 { v.p[e / 2] } else { -v.p[e / 2] };
            let (da, db) = (side(&a), side(&b));
            if da < 0.0 && db < 0.0 {
                return;
            }
            if (da < 0.0) != (db < 0.0) {
                let t = da / (da - db);
                let mut v = a;
                for k in 0..4 {
                    v.p[k] += (b.p[k] - a.p[k]) * t;
                }
                for k in 0..NA {
                    v.a[k] += (b.a[k] - a.a[k]) * t;
                }
                if da < 0.0 { a = v } else { b = v }
            }
        }
        a.fit(self.w, self.h);
        b.fit(self.w, self.h);
        let (p, q): (Pt<13>, Pt<13>) = (Self::place(&a, true), Self::place(&b, true));
        let n = (q.x - p.x).abs().max((q.y - p.y).abs()).ceil().max(1.0);
        let zero = [0.0; 13];
        for i in 0..=n as i32 {
            let t = i as f32 / n;
            let (x, y) = ((p.x + (q.x - p.x) * t) as i32, (p.y + (q.y - p.y) * t) as i32);
            if x < 0 || y < 0 || x >= self.w || y >= self.h {
                continue;
            }
            let mut v = p.g;
            for k in 0..13 {
                v[k] += (q.g[k] - p.g[k]) * t;
            }
            self.dots(m, (y * self.w + x) as usize, 1, v[1], 0.0, &v, &v, &zero, &zero, Some([0; 3]));
        }
    }
}
/// One part of n.
const PER: [f32; 17] = {
    let mut p = [1.0; 17];
    let mut i = 1;
    while i < 17 {
        p[i] = 1.0 / i as f32;
        i += 1;
    }
    p
};

// ---------------------------------------------------------------- neon.c
#[cfg(target_arch = "arm")]
#[repr(C)]
struct CLevel {
    px: *const u32,
    stride: i32,
    w: i32,
    h: i32,
    two: u32,
    tw: f32,
    th: f32,
}
#[cfg(target_arch = "arm")]
#[repr(C)]
struct Tx {
    lv: *const CLevel,
    levels: i32,
    mode: u32,
    how: u32,
    amount: u32,
    k: i32,
}
#[cfg(target_arch = "arm")]
#[repr(C)]
struct Draw {
    px: *mut u32,
    z: *mut i32,
    w: i32,
    h: i32,
    line: [f32; 2],
    cull: i32,
    values: u32,
    test: u32,
    write: u32,
    blend: u32,
    textured: u32,
    black: u32,
    cut: u32,
    opacity: u32,
    fog: u32,
    fc: u32,
    near: f32,
    far: f32,
    t: [Tx; 3],
}
#[cfg(target_arch = "arm")]
unsafe extern "C" {
    fn soft3d_triangle(j: *const Draw, a: *const Vert, b: *const Vert, c: *const Vert, easy: i32) -> i32;
}
#[cfg(target_arch = "arm")]
impl Raster<'_> {
    /// What neon.c needs to know of a draw, and what that points to. None: something that it can't do.
    fn plan(&mut self, m: &Paint, cull: i32) -> Option<(Draw, Vec<CLevel>)> {
        if m.disc || m.layer.iter().flatten().any(|l| !(0..=256).contains(&l.amount)) {
            return None;
        }
        let mut lv = Vec::with_capacity(40);
        let of = |s: &Sampler, k: usize, how: u32, amount: u32, lv: &mut Vec<CLevel>| {
            let n = if s.nearest { 1 } else { s.lv.len() };
            for l in &s.lv[..n] {
                let two = |n: i32| (n & (n - 1) == 0) as u32;
                lv.push(CLevel { px: bordered(l, s.clamp), stride: l.0 + 1, w: l.0, h: l.1, two: two(l.0) << 3 | two(l.1) << 4, tw: l.0 as f32 * 65536.0, th: l.1 as f32 * 65536.0 });
            }
            Tx { lv: std::ptr::null(), levels: n as i32, mode: s.nearest as u32 | (s.clamp.0 as u32) << 1 | (s.clamp.1 as u32) << 2, how, amount, k: k as i32 }
        };
        let none = || Tx { lv: std::ptr::null(), levels: 0, mode: 0, how: 0, amount: 0, k: 0 };
        let mut t = [none(), none(), none()];
        if let Some(s) = &m.tex {
            t[0] = of(s, 6, 0, 0, &mut lv);
        }
        for (i, l) in m.layer.iter().enumerate() {
            if let Some(l) = l {
                t[i + 1] = of(&l.t, l.k(), l.how as u32, l.amount.min(255) as u32, &mut lv);
            }
        }
        let mut at = lv.as_ptr();
        for t in t.iter_mut().filter(|t| t.levels > 0) {
            t.lv = at;
            at = unsafe { at.add(t.levels as usize) };
        }
        let f = m.fog.as_ref();
        Some((Draw {
            px: self.px.as_mut_ptr(),
            z: self.z.as_mut_ptr(),
            w: self.w,
            h: self.h,
            line: self.line,
            cull,
            values: m.values().div_ceil(4) as u32,
            test: self.test as u32,
            write: self.write as u32,
            blend: m.blend as u32,
            textured: m.tex.is_some() as u32,
            black: m.black as u32,
            cut: if m.tex.is_some() { m.cut.min(255) } else { 0 },
            opacity: (m.opacity.clamp(0.0, 1.0) * 255.0 + 0.5) as u32,
            fog: f.map_or(0, |g| g.mode.clamp(0, 2) as u32 + 1),
            fc: f.map_or(0, |g| g.c[0] as u32 | (g.c[1] as u32) << 8 | (g.c[2] as u32) << 16),
            near: f.map_or(0.0, |g| g.near),
            far: f.map_or(0.0, |g| g.far),
            t,
        }, lv))
    }
    fn planned<const G: usize>(&mut self, m: &Paint, a: &Vert, b: &Vert, c: &Vert, easy: bool, cull: i32) -> bool {
        let Some(d) = &self.plan else { return false };
        let d = &d.0 as *const Draw;
        if !check() {
            unsafe { STAT.0[3] += soft3d_triangle(d, a, b, c, easy as i32) as u64 };
            return true;
        }
        let y = |f: fn(f32, f32) -> f32| f(f(a.s[1], b.s[1]), c.s[1]).clamp(0.0, self.h as f32);
        let r = (y(f32::min) as usize * self.w as usize)..((y(f32::max) as usize + 1).min(self.h as usize) * self.w as usize);
        let old = (self.z[r.clone()].to_vec(), self.px[r.clone()].to_vec());
        unsafe { soft3d_triangle(d, a, b, c, easy as i32) };
        let new = (self.z[r.clone()].to_vec(), self.px[r.clone()].to_vec());
        self.z[r.clone()].copy_from_slice(&old.0);
        self.px[r.clone()].copy_from_slice(&old.1);
        self.flat::<G>(m, &[Self::place(a, easy), Self::place(b, easy), Self::place(c, easy)], cull);
        let same = |i: usize| new.1[i] == old.1[i] && self.px[r.start + i] == old.1[i];
        let mut most = (0, 0);
        for i in (0..old.0.len()).filter(|&i| !same(i)) {
            let (p, q) = (new.1[i], self.px[r.start + i]);
            let far = (0..4).map(|k| ((p >> 8 * k & 255) as i32 - (q >> 8 * k & 255) as i32).unsigned_abs()).max().unwrap();
            most = most.max((far, r.start + i));
            unsafe {
                APART[far.min(32) as usize] += 1;
                APART[33] += (new.0[i].abs_diff(self.z[r.start + i]) > 256) as u64;
            }
        }
        static mut SAID: u32 = 0;
        unsafe {
            if most.0 > 24 && SAID < 12 {
                SAID += 1;
                let (x, y) = (most.1 as i32 % self.w, most.1 as i32 / self.w);
                println!("apart {} at {x} {y}: easy {easy} blend {} cut {} fog {} layers {:?} {:?} {:?} {:?} a {:?} {:?} {:?}", most.0, m.blend, m.cut, m.fog.is_some(), m.layer.each_ref().map(|l| l.as_ref().map(|l| l.how)), a.s, b.s, c.s, a.a, b.a, c.a);
            }
        }
        true
    }
}
/// The dots of a level with its border. They stay where they are for as long as the level is not drawn into.
#[cfg(target_arch = "arm")]
fn bordered(l: &Lv, clamp: (bool, bool)) -> *const u32 {
    let mut p = l.3.borrow_mut();
    if let Some((c, px)) = &*p {
        if *c == clamp {
            return px.as_ptr();
        }
    }
    let (w, h) = (l.0 as usize, l.1 as usize);
    let mut px = Vec::with_capacity((w + 1) * (h + 1));
    for y in 0..=h {
        let y = if y < h { y } else if clamp.1 { h - 1 } else { 0 };
        let row = &l.2[y * w..(y + 1) * w];
        px.extend_from_slice(row);
        px.push(row[if clamp.0 { w - 1 } else { 0 }]);
    }
    let px = Rc::new(px);
    let at = px.as_ptr();
    *p = Some((clamp, px));
    at
}
#[cfg(target_arch = "arm")]
fn check() -> bool {
    static ON: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| std::env::var("CHECK").is_ok());
    *ON
}
#[cfg(target_arch = "arm")]
pub static mut APART: [u64; 34] = [0; 34];

impl State {
    /// How many corners the model now set has.
    fn corners(&self) -> usize {
        let vao = self.vao.0.borrow();
        let Some(a) = &vao.attr[0] else { return 0 };
        let b = a.buf.0.borrow();
        let js_sys::Object::F(v) = &*b else { return 0 };
        v.len().saturating_sub(a.offset + a.size).checked_div(a.stride).map_or(0, |n| n + 1)
    }
}
