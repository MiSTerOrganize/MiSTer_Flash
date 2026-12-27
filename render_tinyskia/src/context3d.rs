//! Stage3D on the CPU: the pipeline between the movie's 3D commands and the
//! finished picture. `agal.rs` runs the shaders, `texture3d.rs` the textures.

use crate::BitmapData;
use crate::agal::{self, CONSTANTS, Program, Reg, TEXTURES};
use crate::flat3d::{Flat, Place};
use crate::texture3d::{Sampler, Texels, TextureData, TextureView};
use naga_agal::AgalError;
use ruffle_render::backend::{
    BufferUsage, Context3D, Context3DBlendFactor, Context3DCommand, Context3DCompareMode, Context3DProfile,
    Context3DStencilAction, Context3DTextureFormat, Context3DTriangleFace, Context3DVertexBufferFormat, IndexBuffer,
    ProgramType, ShaderModule, Texture, VertexBuffer,
};
use ruffle_render::bitmap::BitmapHandle;
use ruffle_render::error::Error;
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use tiny_skia as sk;

const CLEAR_COLOR: u32 = 1;
const CLEAR_DEPTH: u32 = 2;
const CLEAR_STENCIL: u32 = 4;

const DEPTH_MAX: f32 = 16_777_215.0;

struct Indices(Vec<u8>);

struct Vertices {
    data: RefCell<Vec<u8>>,
    stride: usize,
}

struct Shaders {
    vertex: Program,
    fragment: Program,
}

impl IndexBuffer for Indices {}
impl VertexBuffer for Vertices {}
impl ShaderModule for Shaders {}

/// What goes with a render target besides its finished pixels.
struct Surface {
    samples: usize,
    /// Every sample's colour, when there is more than one to a pixel.
    colors: Vec<u8>,
    depth: Option<Depth>,
}

pub struct Depth {
    pub depth: Vec<u32>,
    stencil: Vec<u8>,
}

impl Surface {
    fn new(width: u32, height: u32, samples: usize, depth: bool) -> Self {
        let len = width as usize * height as usize * samples;
        Self {
            samples,
            colors: if samples > 1 { vec![0; len * 4] } else { Vec::new() },
            depth: depth.then(|| Depth { depth: vec![0; len], stencil: vec![0; len] }),
        }
    }

    /// Average the samples into the finished pixels.
    fn resolve(&self, pixels: &mut [u8]) {
        if self.samples < 2 {
            return;
        }
        let n = self.samples;
        for (p, s) in pixels.chunks_exact_mut(4).zip(self.colors.chunks_exact(4 * n)) {
            for c in 0..4 {
                let sum: usize = (0..n).map(|i| usize::from(s[i * 4 + c])).sum();
                p[c] = ((sum + n / 2) / n) as u8;
            }
        }
    }
}

/// Antialiasing levels we have sample positions for. The output is 224 lines,
/// so four samples are plenty.
fn sample_count(anti_alias: u32) -> usize {
    match anti_alias {
        0 | 1 => 1,
        2 | 3 => 2,
        _ => 4,
    }
}

/// Where the samples lie in a pixel, in 1/256ths. These are the positions
/// every GPU uses.
fn sample_positions(samples: usize) -> &'static [(i64, i64)] {
    match samples {
        1 => &[(128, 128)],
        2 => &[(192, 192), (64, 64)],
        _ => &[(96, 32), (224, 96), (32, 160), (160, 224)],
    }
}

struct Buffer {
    handle: BitmapHandle,
    surface: Surface,
}

impl Buffer {
    fn new(width: u32, height: u32, samples: usize, depth: bool) -> Self {
        let pixmap = sk::Pixmap::new(width.max(1), height.max(1))
            .or_else(|| sk::Pixmap::new(1, 1))
            .expect("a 1x1 pixmap can always be made");
        let (width, height) = (pixmap.width(), pixmap.height());
        Self {
            handle: BitmapHandle(Arc::new(BitmapData::new(pixmap))),
            surface: Surface::new(width, height, samples, depth),
        }
    }
}

struct TextureTarget {
    texture: Rc<TextureData>,
    layer: u32,
    surface: Surface,
}

#[derive(Clone, Copy)]
pub struct StencilFace {
    compare: Context3DCompareMode,
    fail: Context3DStencilAction,
    depth_fail: Context3DStencilAction,
    pass: Context3DStencilAction,
}

impl StencilFace {
    const IGNORE: Self = Self {
        compare: Context3DCompareMode::Always,
        fail: Context3DStencilAction::Keep,
        depth_fail: Context3DStencilAction::Keep,
        pass: Context3DStencilAction::Keep,
    };

    pub fn is_ignore(&self) -> bool {
        matches!(self.compare, Context3DCompareMode::Always)
            && matches!(self.fail, Context3DStencilAction::Keep)
            && matches!(self.depth_fail, Context3DStencilAction::Keep)
            && matches!(self.pass, Context3DStencilAction::Keep)
    }
}

/// Settings that stay in force from one draw to the next.
pub struct State {
    culling: Context3DTriangleFace,
    pub color_mask: [bool; 4],
    pub depth_write: bool,
    pub depth_compare: Context3DCompareMode,
    pub stencil_front: StencilFace,
    pub stencil_back: StencilFace,
    stencil_reference: u8,
    stencil_read: u8,
    stencil_write: u8,
    pub source_factor: Context3DBlendFactor,
    pub dest_factor: Context3DBlendFactor,
    /// Left, top, right, bottom.
    scissor: Option<[i32; 4]>,
}

#[derive(Clone)]
struct Attribute {
    buffer: Rc<Vertices>,
    offset: usize,
    format: Context3DVertexBufferFormat,
}

pub struct CpuContext3D {
    profile: Context3DProfile,
    size: Option<(u32, u32)>,
    back: Buffer,
    front: Buffer,
    target: Option<TextureTarget>,
    cleared: bool,
    state: State,
    shaders: Option<Rc<Shaders>>,
    attributes: [Option<Attribute>; agal::ATTRIBUTES as usize],
    textures: [Option<Rc<TextureData>>; TEXTURES],
    samplers: [Sampler; TEXTURES],
    vertex_constants: Box<[[f32; 4]; CONSTANTS]>,
    fragment_constants: Box<[[f32; 4]; CONSTANTS]>,
    anti_alias: u32,
    /// How much the picture is scaled when it is shown. It is drawn at that
    /// size from the start, which is a fraction of the work.
    scale: (f32, f32),
    /// Draw this many more pictures in full, because the movie reads them back.
    whole: Cell<u32>,
    line: Vec<u32>,
}

impl CpuContext3D {
    pub fn new(profile: Context3DProfile) -> Self {
        Self {
            profile,
            size: None,
            back: Buffer::new(1, 1, 1, false),
            front: Buffer::new(1, 1, 1, false),
            target: None,
            cleared: false,
            state: State {
                culling: Context3DTriangleFace::None,
                color_mask: [true; 4],
                depth_write: true,
                depth_compare: Context3DCompareMode::LessEqual,
                stencil_front: StencilFace::IGNORE,
                stencil_back: StencilFace::IGNORE,
                stencil_reference: 0,
                stencil_read: 255,
                stencil_write: 255,
                source_factor: Context3DBlendFactor::One,
                dest_factor: Context3DBlendFactor::Zero,
                scissor: None,
            },
            shaders: None,
            attributes: std::array::from_fn(|_| None),
            textures: std::array::from_fn(|_| None),
            samplers: [Sampler::default(); TEXTURES],
            vertex_constants: Box::new([[0.0; 4]; CONSTANTS]),
            fragment_constants: Box::new([[0.0; 4]; CONSTANTS]),
            anti_alias: 0,
            scale: (1.0, 1.0),
            whole: Cell::new(0),
            line: Vec::new(),
        }
    }

    /// Before a picture is started: make the back buffer the size it will be
    /// shown at.
    fn fit_back(&mut self) {
        let Some((width, height)) = self.size else { return };
        if let Some(scale) = super::as_bitmap_data(&self.front.handle).shown.get() {
            self.scale = scale;
        }
        let fit = |size: u32, scale: f32| {
            // NaN and enlarging keep it as it is.
            if scale < 0.95 { ((size as f32 * scale).round() as u32).clamp(1, size.max(1)) } else { size.max(1) }
        };
        let full = (width.max(1), height.max(1));
        let wanted = if self.whole.get() > 0 {
            self.whole.set(self.whole.get() - 1);
            full
        } else {
            (fit(width, self.scale.0), fit(height, self.scale.1))
        };
        let data = super::as_bitmap_data(&self.back.handle);
        let now = (data.pixmap.borrow().width(), data.pixmap.borrow().height());
        if now != wanted {
            let samples = sample_count(self.anti_alias);
            let samples = if wanted == full { samples } else { samples.min(2) };
            self.back = Buffer::new(wanted.0, wanted.1, samples, self.back.surface.depth.is_some());
            if wanted != full {
                super::as_bitmap_data(&self.back.handle).stands_for.set(Some(full));
            }
        }
    }

    fn resolve_back(&self) {
        if self.back.surface.samples > 1 {
            self.back.surface.resolve(super::as_bitmap_data(&self.back.handle).pixmap.borrow_mut().data_mut());
        }
    }

    /// Finish drawing to a texture and go back to the back buffer.
    fn leave_texture(&mut self) {
        if let Some(target) = self.target.take() {
            target.texture.changed();
            let len = target.texture.layer_len();
            if let Texels::Bytes(texels) = &mut *target.texture.texels.borrow_mut() {
                if let Some(layer) = texels.get_mut(len * target.layer as usize..) {
                    target.surface.resolve(layer);
                }
            }
        }
    }

    /// Call `draw` with the colours and depth being drawn to.
    fn with_target(&mut self, draw: impl FnOnce(&mut Target<'_>, &State)) {
        if self.size.is_none() && self.target.is_none() {
            return;
        }
        if let Some(target) = &mut self.target {
            let (width, height) = (target.texture.width, target.texture.height);
            let start = target.texture.layer_len() * target.layer as usize;
            let mut texels = target.texture.texels.borrow_mut();
            let samples = target.surface.samples;
            let colors = match &mut *texels {
                Texels::Floats(t) => Colors::Floats(t.get_mut(start..).unwrap_or(&mut [])),
                Texels::Bytes(_) if samples > 1 => Colors::Bytes(&mut target.surface.colors),
                Texels::Bytes(t) => Colors::Bytes(t.get_mut(start..).unwrap_or(&mut [])),
            };
            draw(
                &mut Target { width, height, full: (width, height), samples, colors, depth: target.surface.depth.as_mut() },
                &self.state,
            );
        } else {
            let data = super::as_bitmap_data(&self.back.handle);
            let mut pixmap = data.pixmap.borrow_mut();
            let (width, height) = (pixmap.width(), pixmap.height());
            let full = data.stands_for.get().unwrap_or((width, height));
            let surface = &mut self.back.surface;
            let samples = surface.samples;
            let colors = Colors::Bytes(if samples > 1 { &mut surface.colors } else { pixmap.data_mut() });
            draw(&mut Target { width, height, full, samples, colors, depth: surface.depth.as_mut() }, &self.state);
        }
    }

    fn draw_triangles(&mut self, indices: &[u8], first: usize, triangles: usize) {
        let Some(shaders) = self.shaders.clone() else {
            return;
        };
        let (vs, fs) = (&shaders.vertex, &shaders.fragment);
        let from = first.saturating_mul(2).min(indices.len());
        let to = from.saturating_add(triangles.saturating_mul(6)).min(indices.len());
        let indices: Vec<u16> =
            indices[from..to].chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
        if indices.len() < 3 {
            return;
        }
        // Flash skips a draw whose shaders read something that is not bound.
        for i in 0..self.attributes.len() {
            if vs.attributes & 1 << i != 0 && self.attributes[i].is_none() {
                return;
            }
        }
        let bound = self.textures.clone();
        let mut views: [Option<TextureView<'_>>; TEXTURES] = std::array::from_fn(|_| None);
        // On a smaller picture, textures shrink too.
        let mut shrink = [0, 0];
        if self.target.is_none() {
            let data = super::as_bitmap_data(&self.back.handle);
            if let Some((width, height)) = data.stands_for.get() {
                let pixmap = data.pixmap.borrow();
                let halves = |full: u32, now: u32| u8::try_from((full / now.max(1)).max(1).ilog2()).unwrap_or(0).min(3);
                shrink = [halves(width, pixmap.width()), halves(height, pixmap.height())];
            }
        }
        let shrunk = self.target.is_none() && super::as_bitmap_data(&self.back.handle).stands_for.get().is_some();
        for i in 0..TEXTURES {
            if fs.textures & 1 << i != 0 {
                views[i] = bound[i].as_ref().and_then(|t| TextureView::new(t, self.samplers[i]));
                if views[i].is_none() {
                    return;
                }
            }
        }

        // Only what the fragment program reads is worth interpolating.
        let mut wanted: Vec<(usize, usize)> = Vec::new();
        for (i, components) in fs.varyings.iter().enumerate() {
            for c in 0..4 {
                if components & 1 << c != 0 {
                    wanted.push((usize::from(agal::VARYING_SLOT) + i, c));
                }
            }
        }

        let (vertices, slots) = self.shade_vertices(vs, &indices, &wanted);
        let mut file = fs.file(&self.fragment_constants);
        let mut line = std::mem::take(&mut self.line);
        self.with_target(|target, state| {
            let mut flat = None;
            if target.samples == 1 && let Some(simple) = &fs.simple {
                flat = Flat::new(simple, &file, &wanted, state, target.depth.is_some());
            }
            if flat.is_none() {
                for view in views.iter_mut().flatten() {
                    view.shrink(shrink);
                }
            }
            let mut raster = Rasterizer {
                target,
                state,
                program: fs,
                file: &mut file,
                views: &views,
                wanted: &wanted,
                flat: flat.as_ref(),
                shrunk,
                line: &mut line,
            };
            for t in indices.chunks_exact(3) {
                let [a, b, c] = [t[0], t[1], t[2]].map(|i| &vertices[slots[usize::from(i)] as usize]);
                raster.clip(a, b, c);
            }
        });
        self.line = line;
    }

    /// Run the vertex program on each vertex the indices use. Returns the
    /// results and where each index's vertex is among them.
    fn shade_vertices(&self, vs: &Program, indices: &[u16], wanted: &[(usize, usize)]) -> (Vec<Vertex>, Vec<u32>) {
        let top = indices.iter().copied().max().map_or(0, usize::from);
        let mut slots = vec![u32::MAX; top + 1];
        let mut used = Vec::new();
        for &i in indices {
            let slot = &mut slots[usize::from(i)];
            if *slot == u32::MAX {
                *slot = used.len() as u32;
                used.push(usize::from(i));
            }
        }

        let mut out = Vec::with_capacity(used.len() + 3);
        let mut file = vs.file(&self.vertex_constants);
        let varyings = usize::from(agal::VARYING_SLOT)..usize::from(agal::VARYING_SLOT + agal::VARYINGS);
        let views = std::array::from_fn(|_| None);
        for four in used.chunks(4) {
            file[varyings.clone()].fill(agal::ZERO);
            for (i, attribute) in self.attributes.iter().enumerate() {
                if vs.attributes & 1 << i == 0 {
                    continue;
                }
                let Some(attribute) = attribute else { continue };
                let reg = &mut file[usize::from(agal::ATTRIBUTE_SLOT) + i];
                let data = attribute.buffer.data.borrow();
                for (l, &v) in four.iter().enumerate() {
                    let value = attribute.read(&data, v);
                    for c in 0..4 {
                        reg[c][l] = value[c];
                    }
                }
            }
            vs.run(&mut file, &self.vertex_constants, &views);
            let position = &file[usize::from(agal::OUTPUT_SLOT)];
            for l in 0..four.len() {
                let mut v = Vertex { position: [0, 1, 2, 3].map(|c| position[c][l]), varyings: [0.0; MAX_VARYINGS] };
                for (out, &(slot, c)) in v.varyings.iter_mut().zip(wanted) {
                    *out = file[slot][c][l];
                }
                out.push(v);
            }
        }
        (out, slots)
    }
}

impl Attribute {
    /// Components the buffer does not have are 0, and w is 1.
    fn read(&self, data: &[u8], vertex: usize) -> [f32; 4] {
        let at = vertex * self.buffer.stride + self.offset;
        let float = |i: usize| {
            let at = at + i * 4;
            data.get(at..at + 4).map_or(0.0, |b| f32::from_ne_bytes([b[0], b[1], b[2], b[3]]))
        };
        match self.format {
            Context3DVertexBufferFormat::Float1 => [float(0), 0.0, 0.0, 1.0],
            Context3DVertexBufferFormat::Float2 => [float(0), float(1), 0.0, 1.0],
            Context3DVertexBufferFormat::Float3 => [float(0), float(1), float(2), 1.0],
            Context3DVertexBufferFormat::Float4 => [float(0), float(1), float(2), float(3)],
            Context3DVertexBufferFormat::Bytes4 => {
                data.get(at..at + 4).map_or([0.0; 4], |b| [b[0], b[1], b[2], b[3]].map(|v| f32::from(v) / 255.0))
            }
        }
    }
}

impl Context3D for CpuContext3D {
    fn profile(&self) -> Context3DProfile {
        self.profile
    }

    fn bitmap_handle(&self) -> BitmapHandle {
        self.front.handle.clone()
    }

    fn back_buffer_handle(&self) -> Option<BitmapHandle> {
        self.size.map(|_| {
            self.resolve_back();
            let data = super::as_bitmap_data(&self.back.handle);
            self.whole.set(120);
            let Some((width, height)) = data.stands_for.get() else {
                return self.back.handle.clone();
            };
            // The movie wants all of it. The next ones will be; make do now.
            let small = data.pixmap.borrow();
            let mut all = sk::Pixmap::new(width, height).expect("the size was fine before");
            let from: &[u32] = bytemuck::cast_slice(small.data());
            let to: &mut [u32] = bytemuck::cast_slice_mut(all.data_mut());
            for (y, row) in to.chunks_exact_mut(width as usize).enumerate() {
                let line = &from[y * small.height() as usize / height as usize * small.width() as usize..];
                for (x, p) in row.iter_mut().enumerate() {
                    *p = line[x * small.width() as usize / width as usize];
                }
            }
            BitmapHandle(Arc::new(BitmapData::new(all)))
        })
    }

    fn back_buffer_size(&self) -> Option<(u32, u32)> {
        self.size
    }

    fn buffers_cleared(&self) -> bool {
        self.cleared
    }

    fn should_render(&self) -> bool {
        self.size.is_some()
    }

    fn create_index_buffer(&mut self, _usage: BufferUsage, num_indices: u32) -> Box<dyn IndexBuffer> {
        Box::new(Indices(vec![0; num_indices as usize * 2]))
    }

    fn create_vertex_buffer(
        &mut self,
        _usage: BufferUsage,
        num_vertices: u32,
        data_32_per_vertex: u8,
    ) -> Rc<dyn VertexBuffer> {
        let stride = usize::from(data_32_per_vertex) * 4;
        Rc::new(Vertices { data: RefCell::new(vec![0; num_vertices as usize * stride]), stride })
    }

    fn disposed_index_buffer_handle(&self) -> Rc<dyn IndexBuffer> {
        Rc::new(Indices(Vec::new()))
    }

    fn disposed_vertex_buffer_handle(&self) -> Rc<dyn VertexBuffer> {
        Rc::new(Vertices { data: RefCell::new(Vec::new()), stride: 0 })
    }

    fn create_texture(
        &mut self,
        width: u32,
        height: u32,
        format: Context3DTextureFormat,
        _optimize_for_render_to_texture: bool,
        streaming_levels: u32,
    ) -> Result<Rc<dyn Texture>, Error> {
        if streaming_levels != 0 {
            log::warn!("Context3D.createTexture: streamingLevels={streaming_levels} is ignored");
        }
        Ok(Rc::new(TextureData::new(width, height, 1, format)))
    }

    fn create_cube_texture(
        &mut self,
        size: u32,
        format: Context3DTextureFormat,
        _optimize_for_render_to_texture: bool,
        streaming_levels: u32,
    ) -> Result<Rc<dyn Texture>, Error> {
        if streaming_levels != 0 {
            log::warn!("Context3D.createCubeTexture: streamingLevels={streaming_levels} is ignored");
        }
        Ok(Rc::new(TextureData::new(size, size, 6, format)))
    }

    fn upload_shaders(
        &mut self,
        module: &RefCell<Option<Rc<dyn ShaderModule>>>,
        vertex_shader_agal: Vec<u8>,
        fragment_shader_agal: Vec<u8>,
    ) -> Result<(), AgalError> {
        let vertex = Program::new(&vertex_shader_agal)?;
        let fragment = Program::new(&fragment_shader_agal)?;
        *module.borrow_mut() = Some(Rc::new(Shaders { vertex, fragment }));
        Ok(())
    }

    fn process_command(&mut self, command: Context3DCommand<'_>) {
        match command {
            Context3DCommand::Clear { red, green, blue, alpha, depth, stencil, mask } => {
                let color = [red, green, blue, alpha].map(|v| v as f32);
                let depth_too = self.back.surface.depth.is_none() || mask & CLEAR_DEPTH != 0;
                if !self.cleared && self.target.is_none() && mask & CLEAR_COLOR != 0 && depth_too {
                    self.fit_back();
                }
                self.with_target(|target, _| target.clear(color, depth as f32, stencil as u8, mask));
                self.cleared = true;
            }
            Context3DCommand::ConfigureBackBuffer { width, height, anti_alias, depth_and_stencil, .. } => {
                self.leave_texture();
                self.anti_alias = anti_alias;
                let samples = sample_count(anti_alias);
                self.back = Buffer::new(width, height, samples, depth_and_stencil);
                self.front = Buffer::new(width, height, samples, depth_and_stencil);
                super::as_bitmap_data(&self.front.handle).pixmap.borrow_mut().fill(sk::Color::BLACK);
                self.size = Some((width, height));
                self.cleared = false;
            }
            Context3DCommand::SetRenderToTexture { texture, enable_depth_and_stencil, anti_alias, surface_selector } => {
                self.leave_texture();
                let Ok(texture) = Rc::<dyn Any>::downcast::<TextureData>(texture) else { return };
                // A texture cannot be read while it is drawn to.
                for bound in &mut self.textures {
                    if bound.as_ref().is_some_and(|t| Rc::ptr_eq(t, &texture)) {
                        *bound = None;
                    }
                }
                let float = matches!(&*texture.texels.borrow(), Texels::Floats(_));
                let samples = if float { 1 } else { sample_count(anti_alias) };
                let surface = Surface::new(texture.width, texture.height, samples, enable_depth_and_stencil);
                self.target = Some(TextureTarget { texture, layer: surface_selector, surface });
            }
            Context3DCommand::SetRenderToBackBuffer => self.leave_texture(),
            Context3DCommand::UploadToIndexBuffer { buffer, start_offset, data } => {
                if let Some(Indices(indices)) = <dyn Any>::downcast_mut(buffer) {
                    write_at(indices, start_offset * 2, data);
                }
            }
            Context3DCommand::UploadToVertexBuffer { buffer, start_vertex, data32_per_vertex, data } => {
                if let Some(vertices) = <dyn Any>::downcast_ref::<Vertices>(&*buffer) {
                    let start = start_vertex * usize::from(data32_per_vertex) * 4;
                    write_at(&mut vertices.data.borrow_mut(), start, data);
                }
            }
            Context3DCommand::DrawTriangles { index_buffer, first_index, num_triangles } => {
                if !self.cleared {
                    log::warn!("Context3D.drawTriangles called without first calling clear()");
                }
                if let Some(Indices(indices)) = <dyn Any>::downcast_ref(index_buffer) {
                    let triangles = usize::try_from(num_triangles).unwrap_or(usize::MAX);
                    self.draw_triangles(indices, first_index, triangles);
                }
            }
            Context3DCommand::SetVertexBufferAt { index, buffer, buffer_offset } => {
                let attribute = buffer.and_then(|(buffer, format)| {
                    let buffer = Rc::<dyn Any>::downcast::<Vertices>(buffer).ok()?;
                    Some(Attribute { buffer, offset: buffer_offset as usize * 4, format })
                });
                if let Some(slot) = self.attributes.get_mut(index as usize) {
                    *slot = attribute;
                }
            }
            Context3DCommand::SetShaders { module } => {
                self.shaders = module.and_then(|m| Rc::<dyn Any>::downcast::<Shaders>(m).ok());
                if let Some(shaders) = &self.shaders {
                    for (current, new) in self.samplers.iter_mut().zip(&shaders.fragment.samplers) {
                        *current = new.unwrap_or(*current);
                    }
                }
            }
            Context3DCommand::SetProgramConstants { program_type, first_register, matrix_raw_data_column_major } => {
                let constants = match program_type {
                    ProgramType::Vertex => &mut self.vertex_constants,
                    ProgramType::Fragment => &mut self.fragment_constants,
                };
                let values = constants.as_flattened_mut().iter_mut().skip(first_register as usize * 4);
                for (d, s) in values.zip(matrix_raw_data_column_major) {
                    *d = f32::from_ne_bytes(*s);
                }
            }
            Context3DCommand::SetCulling { face } => self.state.culling = face,
            Context3DCommand::CopyBitmapToTexture { source, source_width, source_height, dest, layer } => {
                if let Some(dest) = <dyn Any>::downcast_ref::<TextureData>(&*dest) {
                    dest.upload(source, source_width, source_height, layer);
                }
            }
            Context3DCommand::SetTextureAt { sampler, texture, cube: _ } => {
                if let Some(slot) = self.textures.get_mut(sampler as usize) {
                    *slot = texture.and_then(|t| Rc::<dyn Any>::downcast::<TextureData>(t).ok());
                }
            }
            Context3DCommand::SetColorMask { red, green, blue, alpha } => {
                self.state.color_mask = [red, green, blue, alpha];
            }
            Context3DCommand::SetDepthTest { depth_mask, pass_compare_mode } => {
                self.state.depth_write = depth_mask;
                self.state.depth_compare = pass_compare_mode;
            }
            Context3DCommand::SetBlendFactors { source_factor, destination_factor } => {
                self.state.source_factor = source_factor;
                self.state.dest_factor = destination_factor;
            }
            Context3DCommand::SetSamplerStateAt { sampler, wrap, filter } => {
                if let Some(slot) = self.samplers.get_mut(sampler as usize) {
                    *slot = Sampler::new(wrap, filter);
                }
            }
            Context3DCommand::SetScissorRectangle { rect } => {
                self.state.scissor = rect.map(|r| {
                    [r.x_min, r.y_min, r.x_max, r.y_max].map(|v| v.to_pixels() as i32)
                });
            }
            Context3DCommand::SetStencilActions {
                triangle_face,
                compare_mode,
                on_both_pass,
                on_depth_fail,
                on_depth_pass_stencil_fail,
            } => {
                let face = StencilFace {
                    compare: compare_mode,
                    fail: on_depth_pass_stencil_fail,
                    depth_fail: on_depth_fail,
                    pass: on_both_pass,
                };
                let (front, back) = match triangle_face {
                    Context3DTriangleFace::None => (StencilFace::IGNORE, StencilFace::IGNORE),
                    Context3DTriangleFace::Front => (face, StencilFace::IGNORE),
                    Context3DTriangleFace::Back => (StencilFace::IGNORE, face),
                    Context3DTriangleFace::FrontAndBack => (face, face),
                };
                self.state.stencil_front = front;
                self.state.stencil_back = back;
            }
            Context3DCommand::SetStencilReferenceValue { reference_value, read_mask, write_mask } => {
                self.state.stencil_reference = reference_value as u8;
                self.state.stencil_read = read_mask as u8;
                self.state.stencil_write = write_mask as u8;
            }
        }
    }

    fn present(&mut self) {
        self.leave_texture();
        self.resolve_back();
        // The picture replaces what is behind it, whatever its alpha says.
        let handle = &self.back.handle;
        for p in super::as_bitmap_data(handle).pixmap.borrow_mut().data_mut().chunks_exact_mut(4) {
            p[3] = 255;
        }
        std::mem::swap(&mut self.back, &mut self.front);
        self.cleared = false;
    }
}

fn write_at(dest: &mut [u8], start: usize, data: &[u8]) {
    if let Some(dest) = dest.get_mut(start..) {
        let len = dest.len().min(data.len());
        dest[..len].copy_from_slice(&data[..len]);
    }
}

// ---------------------------------------------------------------------------
// Drawing
// ---------------------------------------------------------------------------

pub enum Colors<'a> {
    Bytes(&'a mut [u8]),
    Floats(&'a mut [f32]),
}

pub struct Target<'a> {
    pub width: u32,
    height: u32,
    /// The size it stands for.
    full: (u32, u32),
    samples: usize,
    pub colors: Colors<'a>,
    pub depth: Option<&'a mut Depth>,
}

impl Target<'_> {
    fn clear(&mut self, color: [f32; 4], depth: f32, stencil: u8, mask: u32) {
        let len = self.width as usize * self.height as usize * self.samples;
        if mask & CLEAR_COLOR != 0 {
            match &mut self.colors {
                Colors::Bytes(b) => {
                    let color = color.map(to_byte);
                    b.chunks_exact_mut(4).take(len).for_each(|p| p.copy_from_slice(&color));
                }
                Colors::Floats(f) => f.chunks_exact_mut(4).take(len).for_each(|p| p.copy_from_slice(&color)),
            }
        }
        if let Some(d) = &mut self.depth {
            if mask & CLEAR_DEPTH != 0 {
                d.depth.fill(to_depth(depth));
            }
            if mask & CLEAR_STENCIL != 0 {
                d.stencil.fill(stencil);
            }
        }
    }
}

fn to_byte(v: f32) -> u8 {
    (v * 255.0 + 0.5) as u8
}

pub fn to_depth(v: f32) -> u32 {
    (v.clamp(0.0, 1.0) * DEPTH_MAX) as u32
}

fn compare<T: PartialOrd>(mode: Context3DCompareMode, new: T, old: T) -> bool {
    match mode {
        Context3DCompareMode::Never => false,
        Context3DCompareMode::Less => new < old,
        Context3DCompareMode::Equal => new == old,
        Context3DCompareMode::LessEqual => new <= old,
        Context3DCompareMode::Greater => new > old,
        Context3DCompareMode::NotEqual => new != old,
        Context3DCompareMode::GreaterEqual => new >= old,
        Context3DCompareMode::Always => true,
    }
}

fn factor(f: Context3DBlendFactor, s: &[f32; 4], d: &[f32; 4]) -> [f32; 4] {
    use Context3DBlendFactor as F;
    match f {
        F::Zero => [0.0; 4],
        F::One => [1.0; 4],
        F::SourceAlpha => [s[3]; 4],
        F::OneMinusSourceAlpha => [1.0 - s[3]; 4],
        F::DestinationAlpha => [d[3]; 4],
        F::OneMinusDestinationAlpha => [1.0 - d[3]; 4],
        F::SourceColor => *s,
        F::OneMinusSourceColor => s.map(|v| 1.0 - v),
        F::DestinationColor => *d,
        F::OneMinusDestinationColor => d.map(|v| 1.0 - v),
    }
}

const MAX_VARYINGS: usize = agal::VARYINGS as usize * 4;

#[derive(Clone)]
pub struct Vertex {
    /// In clip space.
    position: [f32; 4],
    pub varyings: [f32; MAX_VARYINGS],
}

impl Vertex {
    fn between(&self, other: &Self, t: f32, varyings: usize) -> Self {
        let mut out = self.clone();
        for (o, v) in out.position.iter_mut().zip(other.position) {
            *o += (v - *o) * t;
        }
        for (o, v) in out.varyings[..varyings].iter_mut().zip(&other.varyings) {
            *o += (v - *o) * t;
        }
        out
    }
}

/// How far outside the picture a triangle may reach before it is cut, in
/// multiples of the picture's size. It keeps the arithmetic below in range.
const GUARD: f32 = 16.0;

/// Distance inside each clipping plane.
fn plane(p: &[f32; 4], i: usize) -> f32 {
    match i {
        0 => p[2],
        1 => p[3] - p[2],
        2 => p[3] - 1e-6,
        3 => p[3] * GUARD + p[0],
        4 => p[3] * GUARD - p[0],
        5 => p[3] * GUARD + p[1],
        _ => p[3] * GUARD - p[1],
    }
}

const PLANES: usize = 7;

/// A value that changes evenly across a triangle.
#[derive(Clone, Copy, Default)]
pub struct Slope {
    /// At the triangle's origin.
    pub at: f32,
    pub dx: f32,
    pub dy: f32,
}

pub struct Rasterizer<'a, 'b> {
    pub target: &'a mut Target<'b>,
    state: &'a State,
    program: &'a Program,
    file: &'a mut [Reg],
    pub views: &'a [Option<TextureView<'a>>; TEXTURES],
    /// The register and component each interpolated value goes to.
    wanted: &'a [(usize, usize)],
    /// The quick way, if this draw is simple enough.
    flat: Option<&'a Flat<'a>>,
    /// The picture is smaller than the movie thinks.
    pub shrunk: bool,
    pub line: &'a mut Vec<u32>,
}

impl Rasterizer<'_, '_> {
    fn clip(&mut self, a: &Vertex, b: &Vertex, c: &Vertex) {
        let mut cut = 0u32;
        for i in 0..PLANES {
            let out = [a, b, c].map(|v| !(plane(&v.position, i) >= 0.0));
            if out == [true; 3] {
                return;
            }
            if out != [false; 3] {
                cut |= 1 << i;
            }
        }
        if cut == 0 {
            self.triangle([a, b, c]);
            return;
        }
        let n = self.wanted.len();
        let mut polygon = vec![a.clone(), b.clone(), c.clone()];
        for i in (0..PLANES).filter(|i| cut & 1 << i != 0) {
            let mut kept = Vec::with_capacity(polygon.len() + 1);
            for (j, v) in polygon.iter().enumerate() {
                let next = &polygon[(j + 1) % polygon.len()];
                let (d0, d1) = (plane(&v.position, i), plane(&next.position, i));
                if d0 >= 0.0 {
                    kept.push(v.clone());
                }
                if (d0 >= 0.0) != (d1 >= 0.0) {
                    let t = d0 / (d0 - d1);
                    if t.is_finite() {
                        kept.push(v.between(next, t, n));
                    }
                }
            }
            polygon = kept;
            if polygon.len() < 3 {
                return;
            }
        }
        for i in 1..polygon.len() - 1 {
            self.triangle([&polygon[0], &polygon[i], &polygon[i + 1]]);
        }
    }

    fn triangle(&mut self, mut v: [&Vertex; 3]) {
        let (width, height) = (self.target.width as f32, self.target.height as f32);
        let place = |v: &Vertex| {
            let p = &v.position;
            let x = (p[0] / p[3] + 1.0) * 0.5 * width;
            let y = (1.0 - p[1] / p[3]) * 0.5 * height;
            ((x * 256.0).round() as i64, (y * 256.0).round() as i64)
        };
        let mut p = v.map(place);
        let mut area = (p[1].0 - p[0].0) * (p[2].1 - p[0].1) - (p[2].0 - p[0].0) * (p[1].1 - p[0].1);
        if area == 0 {
            return;
        }
        // Clockwise on the screen is the front.
        let front = area > 0;
        match self.state.culling {
            Context3DTriangleFace::Front if front => return,
            Context3DTriangleFace::Back if !front => return,
            Context3DTriangleFace::FrontAndBack => return,
            _ => {}
        }
        if !front {
            v.swap(1, 2);
            p.swap(1, 2);
            area = -area;
        }

        // The part of the picture to look at.
        let mut clip = [0, 0, self.target.width as i32, self.target.height as i32];
        if let Some(s) = self.state.scissor {
            // As in Ruffle, a rectangle that does not fit is no rectangle.
            let full = [self.target.full.0 as i32, self.target.full.1 as i32];
            if s[0] >= 0 && s[1] >= 0 && s[2] <= full[0] && s[3] <= full[1] && s[0] < s[2] && s[1] < s[3] {
                let fit = |v: i32, i: usize| {
                    let (v, now, full) = (i64::from(v), i64::from(clip[i + 2]), i64::from(full[i]));
                    ((v * now * 2 + full) / (full * 2)) as i32
                };
                clip = [fit(s[0], 0), fit(s[1], 1), fit(s[2], 0), fit(s[3], 1)];
            }
        }
        let min = |f: fn(&(i64, i64)) -> i64| p.iter().map(f).min().unwrap_or(0);
        let max = |f: fn(&(i64, i64)) -> i64| p.iter().map(f).max().unwrap_or(0);
        let left = clip[0].max((min(|p| p.0) >> 8) as i32);
        let top = clip[1].max((min(|p| p.1) >> 8) as i32);
        let right = clip[2].min((max(|p| p.0) >> 8) as i32 + 1);
        let bottom = clip[3].min((max(|p| p.1) >> 8) as i32 + 1);
        if left >= right || top >= bottom {
            return;
        }

        // Edge i runs from corner i to the next; its value is positive inside
        // and changes by a for each 1/256 pixel right, b for each one down.
        let positions = sample_positions(self.target.samples);
        let n = positions.len();
        let mut edge = [(0i64, 0i64, 0i64); 3];
        let mut offset = [[0i64; 16]; 3];
        for i in 0..3 {
            let (from, to) = (p[i], p[(i + 1) % 3]);
            let (dx, dy) = (to.0 - from.0, to.1 - from.1);
            let (a, b) = (-dy, dx);
            // A pixel exactly on an edge belongs to the triangle right of or
            // below it, so neighbours never both draw it.
            let inside = dy < 0 || (dy == 0 && dx > 0);
            edge[i] = (a, b, -(a * from.0 + b * from.1) - i64::from(!inside));
            for lane in 0..4 {
                for (s, at) in positions.iter().enumerate() {
                    let (x, y) = ((lane as i64 & 1) * 256 + at.0, (lane as i64 >> 1) * 256 + at.1);
                    offset[i][lane * n + s] = a * x + b * y;
                }
            }
        }

        // Slopes, from the snapped corners.
        let corner = p.map(|p| (p.0 as f32 / 256.0, p.1 as f32 / 256.0));
        let origin = corner[0];
        let (x1, y1) = (corner[1].0 - origin.0, corner[1].1 - origin.1);
        let (x2, y2) = (corner[2].0 - origin.0, corner[2].1 - origin.1);
        let scale = 65536.0 / area as f32;
        let slope = |f: [f32; 3]| {
            let (d1, d2) = (f[1] - f[0], f[2] - f[0]);
            Slope { at: f[0], dx: (d1 * y2 - d2 * y1) * scale, dy: (d2 * x1 - d1 * x2) * scale }
        };
        let inverse = v.map(|v| 1.0 / v.position[3]);
        let depth = slope([0, 1, 2].map(|i| v[i].position[2] * inverse[i]));
        let flat = inverse[0] == inverse[1] && inverse[1] == inverse[2];
        if flat && let Some(simple) = self.flat {
            let place = Place {
                edge,
                part: [left, top, right, bottom],
                origin,
                depth,
                slope: &slope,
                corners: v,
            };
            if self.flat(simple, &place) {
                return;
            }
        }
        let w = slope(inverse);
        let mut slopes = [Slope::default(); MAX_VARYINGS];
        for (k, s) in slopes[..self.wanted.len()].iter_mut().enumerate() {
            *s = slope([0, 1, 2].map(|i| {
                let value = v[i].varyings[k];
                if flat { value } else { value * inverse[i] }
            }));
        }

        let stencil = if front { self.state.stencil_front } else { self.state.stencil_back };
        let all = (1u32 << (4 * n)) - 1;
        let lane_bits = (1u32 << n) - 1;
        let mut y = top & !1;
        while y < bottom {
            let mut x = left & !1;
            let mut e = edge.map(|(a, b, c)| a * i64::from(x) * 256 + b * i64::from(y) * 256 + c);
            // Lanes outside the clip rectangle.
            let rows = if y < top { 0b1100 } else { 15 } & if y + 1 >= bottom { 0b0011 } else { 15 };
            let mut entered = false;
            while x < right {
                let mut covered = 0u32;
                if e.iter().zip(&offset).all(|(e, o)| o[..4 * n].iter().any(|o| e + o >= 0)) {
                    covered = all;
                    for i in 0..3 {
                        for (bit, o) in offset[i][..4 * n].iter().enumerate() {
                            covered &= !(u32::from(e[i] + o < 0) << bit);
                        }
                    }
                    let lanes = rows & if x < left { 0b1010 } else { 15 } & if x + 1 >= right { 0b0101 } else { 15 };
                    if lanes != 15 {
                        for l in 0..4 {
                            if lanes & 1 << l == 0 {
                                covered &= !(lane_bits << (l * n));
                            }
                        }
                    }
                    entered = true;
                } else if entered {
                    break;
                }
                if covered != 0 {
                    let (fx, fy) = (x as f32 - origin.0, y as f32 - origin.1);
                    if !self.program.kills {
                        covered = self.test(covered, x, y, fx, fy, &depth, &stencil);
                    }
                    if covered != 0 {
                        self.interpolate(fx, fy, flat, &w, &slopes);
                        let alive = self.program.run(self.file, &EMPTY, self.views);
                        if self.program.kills {
                            for l in 0..4 {
                                if alive & 1 << l == 0 {
                                    covered &= !(lane_bits << (l * n));
                                }
                            }
                            covered = self.test(covered, x, y, fx, fy, &depth, &stencil);
                        }
                        self.write(covered, x, y);
                    }
                }
                x += 2;
                for i in 0..3 {
                    e[i] += edge[i].0 * 512;
                }
            }
            y += 2;
        }
    }

    /// Depth and stencil tests for the covered samples of a 2x2 block.
    #[allow(clippy::too_many_arguments)]
    fn test(&mut self, covered: u32, x: i32, y: i32, fx: f32, fy: f32, z: &Slope, stencil: &StencilFace) -> u32 {
        let n = self.target.samples;
        let width = self.target.width as usize;
        let Some(depth) = &mut self.target.depth else {
            return covered;
        };
        let state = self.state;
        let uses_stencil = !stencil.is_ignore();
        let positions = sample_positions(n);
        let mut passed = covered;
        let mut bits = covered;
        while bits != 0 {
            let bit = bits.trailing_zeros() as usize;
            bits &= bits - 1;
            let (lane, s) = (bit / n, bit % n);
            let (lx, ly) = (lane & 1, lane >> 1);
            let at = ((y as usize + ly) * width + x as usize + lx) * n + s;
            let px = fx + lx as f32 + positions[s].0 as f32 / 256.0;
            let py = fy + ly as f32 + positions[s].1 as f32 / 256.0;
            let new = to_depth(z.at + z.dx * px + z.dy * py);
            let mut action = None;
            if uses_stencil {
                let (reference, old) = (state.stencil_reference & state.stencil_read, depth.stencil[at] & state.stencil_read);
                if !compare(stencil.compare, reference, old) {
                    action = Some(stencil.fail);
                    passed &= !(1 << bit);
                }
            }
            if action.is_none() {
                if compare(state.depth_compare, new, depth.depth[at]) {
                    if state.depth_write {
                        depth.depth[at] = new;
                    }
                    action = Some(stencil.pass);
                } else {
                    passed &= !(1 << bit);
                    action = Some(stencil.depth_fail);
                }
            }
            if uses_stencil {
                let old = depth.stencil[at];
                let new = match action {
                    Some(Context3DStencilAction::DecrementSaturate) => old.saturating_sub(1),
                    Some(Context3DStencilAction::DecrementWrap) => old.wrapping_sub(1),
                    Some(Context3DStencilAction::IncrementSaturate) => old.saturating_add(1),
                    Some(Context3DStencilAction::IncrementWrap) => old.wrapping_add(1),
                    Some(Context3DStencilAction::Invert) => !old,
                    Some(Context3DStencilAction::Set) => state.stencil_reference,
                    Some(Context3DStencilAction::Zero) => 0,
                    Some(Context3DStencilAction::Keep) | None => old,
                };
                depth.stencil[at] = old & !state.stencil_write | new & state.stencil_write;
            }
        }
        passed
    }

    fn interpolate(&mut self, fx: f32, fy: f32, flat: bool, w: &Slope, slopes: &[Slope; MAX_VARYINGS]) {
        let (fx, fy) = (fx + 0.5, fy + 0.5);
        let across = |s: &Slope| {
            let v = s.at + s.dx * fx + s.dy * fy;
            [v, v + s.dx, v + s.dy, v + s.dx + s.dy]
        };
        let w = if flat { [1.0; 4] } else { across(w).map(|w| 1.0 / w) };
        for (s, &(slot, c)) in slopes.iter().zip(self.wanted) {
            let v = across(s);
            self.file[slot][c] = if flat { v } else { [v[0] * w[0], v[1] * w[1], v[2] * w[2], v[3] * w[3]] };
        }
    }

    /// Blend the program's colours into the covered samples.
    fn write(&mut self, covered: u32, x: i32, y: i32) {
        let n = self.target.samples;
        let lane_bits = (1u32 << n) - 1;
        let width = self.target.width as usize;
        let state = self.state;
        let replace = matches!(state.source_factor, Context3DBlendFactor::One)
            && matches!(state.dest_factor, Context3DBlendFactor::Zero);
        let output = self.file[usize::from(agal::OUTPUT_SLOT)];
        for lane in 0..4 {
            let mut bits = covered >> (lane * n) & lane_bits;
            if bits == 0 {
                continue;
            }
            let color = [0, 1, 2, 3].map(|c| output[c][lane]);
            let at = ((y as usize + (lane >> 1)) * width + x as usize + (lane & 1)) * n * 4;
            while bits != 0 {
                let at = at + bits.trailing_zeros() as usize * 4;
                bits &= bits - 1;
                match &mut self.target.colors {
                    Colors::Bytes(pixels) => {
                        let Some(p) = pixels.get_mut(at..at + 4) else { continue };
                        let s = color.map(|v| v.clamp(0.0, 1.0));
                        let out = if replace {
                            s
                        } else {
                            let d = [p[0], p[1], p[2], p[3]].map(|v| f32::from(v) * (1.0 / 255.0));
                            blend(state, &s, &d)
                        };
                        for c in 0..4 {
                            if state.color_mask[c] {
                                p[c] = to_byte(out[c]);
                            }
                        }
                    }
                    Colors::Floats(pixels) => {
                        let Some(p) = pixels.get_mut(at..at + 4) else { continue };
                        let out = if replace { color } else { blend(state, &color, &[p[0], p[1], p[2], p[3]]) };
                        for c in 0..4 {
                            if state.color_mask[c] {
                                p[c] = out[c];
                            }
                        }
                    }
                }
            }
        }
    }
}

#[inline(always)]
fn blend(state: &State, s: &[f32; 4], d: &[f32; 4]) -> [f32; 4] {
    let (fs, fd) = (factor(state.source_factor, s, d), factor(state.dest_factor, s, d));
    [0, 1, 2, 3].map(|c| s[c] * fs[c] + d[c] * fd[c])
}

/// Fragment programs cannot index constants; all they use is in the file.
static EMPTY: [[f32; 4]; CONSTANTS] = [[0.0; 4]; CONSTANTS];
