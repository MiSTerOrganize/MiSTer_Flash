//! CPU render backend for Ruffle, using tiny-skia's pixmaps, path stroker and
//! blend modes, and its own rasteriser (raster.rs) for fills.
//!
//! Ruffle ships only GPU (wgpu), WebGL and browser-canvas renderers. The
//! MiSTer's ARM side has no GPU, so this backend rasterises on the CPU.
//! Its structure follows Ruffle's canvas backend (render/canvas), which
//! targets the same 2D model: paths, gradients, bitmap patterns, clipping.
//! Where tiny-skia can do better than canvas it does (arbitrary gradient
//! transforms, clamped bitmap fills, real layers for blend modes, alpha
//! masks).
//!
//! The output size can differ from the logical viewport Ruffle lays the
//! stage out in. The MiSTer core shows 512x224 hires pixels at the SNES
//! display aspect (64:49), so Ruffle is given a square-pixel viewport of
//! 293x224 and every draw is stretched horizontally onto the 512-wide
//! output by `base`.
//!
//! Not supported yet (reported as unsupported, as the null backend does):
//! Stage3D.

mod agal;
mod context3d;
mod filters;
mod flat3d;
mod pixel_bender;
mod raster;
mod texture3d;

use std::any::Any;
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::num::NonZeroU32;
use std::rc::Rc;
use std::sync::Arc;

use ruffle_render::perspective_projection::PerspectiveProjection;
use ruffle_render::backend::{
    BitmapCacheEntry, Context3D, Context3DProfile, PixelBenderOutput, PixelBenderTarget,
    RenderBackend, ShapeHandle, ShapeHandleImpl, ViewportDimensions,
};
use ruffle_render::bitmap::{
    Bitmap, BitmapHandle, BitmapHandleImpl, BitmapSource, PixelRegion, PixelSnapping, RgbaBufRead,
    SyncHandle,
};
use ruffle_render::commands::{CommandHandler, CommandList, RenderBlendMode};
use ruffle_render::error::Error;
use ruffle_render::filters::Filter;
use ruffle_render::matrix::Matrix;
use ruffle_render::pixel_bender::{PixelBenderShader, PixelBenderShaderHandle};
use ruffle_render::pixel_bender_support::{ImageInputTexture, PixelBenderShaderArgument};
use ruffle_render::quality::StageQuality;
use ruffle_render::shape_utils::{
    DistilledShape, DrawCommand, DrawPath, FillRule as RuffleFillRule, LineScaleMode, LineScales,
};
use ruffle_render::transform::Transform as RuffleTransform;
use raster::{Raster, Source, Spread, Tint};
use swf::{BlendMode, Color, ColorTransform, Twips};
use tiny_skia as sk;

/// Gradient space is -16384..16384 twips on the gradient's own x axis.
const GRADIENT_EXTENT: f32 = 16384.0;

// ---------------------------------------------------------------------------
// Handles
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct BitmapData {
    pixmap: RefCell<sk::Pixmap>,
    /// For a Stage3D picture that is kept smaller than the movie made it: the
    /// size it stands for. And how much it was scaled when last shown.
    stands_for: Cell<Option<(u32, u32)>>,
    shown: Cell<Option<(f32, f32)>>,
}

impl BitmapData {
    fn new(pixmap: sk::Pixmap) -> Self {
        Self { pixmap: RefCell::new(pixmap), stands_for: Cell::new(None), shown: Cell::new(None) }
    }
}

impl BitmapHandleImpl for BitmapData {}

/// Drawing finishes before the call returns, so a sync handle only remembers
/// which pixels the caller may read back.
#[derive(Debug)]
struct ReadBack {
    handle: BitmapHandle,
    region: PixelRegion,
}

impl SyncHandle for ReadBack {}

fn as_bitmap_data(handle: &BitmapHandle) -> &BitmapData {
    <dyn Any>::downcast_ref(&*handle.0).expect("bitmap handle must be a tiny-skia BitmapData")
}

#[derive(Debug)]
struct GradientPaint {
    gradient: swf::Gradient,
    /// The colours for the colour transform it was last drawn with.
    colors: RefCell<Option<(ColorTransform, Rc<raster::Colors>)>>,
}

impl GradientPaint {
    fn new(gradient: &swf::Gradient) -> Self {
        Self { gradient: gradient.clone(), colors: RefCell::new(None) }
    }

    fn colors(&self, ct: &ColorTransform) -> Option<Rc<raster::Colors>> {
        let mut kept = self.colors.borrow_mut();
        if let Some((for_ct, colors)) = &*kept
            && for_ct == ct
        {
            return Some(colors.clone());
        }
        let colors = Rc::new(raster::Colors::new(gradient_table(&self.gradient, ct)?));
        *kept = Some((*ct, colors.clone()));
        Some(colors)
    }
}

#[derive(Debug)]
enum Paint {
    Color(Color),
    Linear(GradientPaint),
    Radial(GradientPaint, f32),
    Bitmap {
        handle: BitmapHandle,
        matrix: swf::Matrix,
        smoothed: bool,
        repeating: bool,
    },
}

#[derive(Debug)]
enum ShapeCommand {
    Fill {
        path: sk::Path,
        rule: sk::FillRule,
        paint: Paint,
        part: raster::Part,
    },
    Stroke {
        path: sk::Path,
        width: f32,
        cap: sk::LineCap,
        join: sk::LineJoin,
        miter_limit: f32,
        scale_mode: LineScaleMode,
        paint: Paint,
        part: raster::Part,
    },
}

#[derive(Debug)]
struct ShapeData(Vec<ShapeCommand>);

impl ShapeHandleImpl for ShapeData {}

fn as_shape_data(handle: &ShapeHandle) -> &ShapeData {
    <dyn Any>::downcast_ref(&*handle.0).expect("shape handle must be a tiny-skia ShapeData")
}

// ---------------------------------------------------------------------------
// Backend
// ---------------------------------------------------------------------------

enum MaskState {
    DrawContent,
    DrawMask(sk::Mask),
    ClearMask,
}

pub struct TinySkiaRenderBackend {
    out_width: u32,
    out_height: u32,
    viewport: ViewportDimensions,
    /// Logical viewport -> output pixels.
    base: sk::Transform,
    /// layers[0] is the frame; Blend and alpha masks push temporary layers.
    layers: Vec<sk::Pixmap>,
    /// The layer that BlendMode.ALPHA and ERASE cut into: the innermost
    /// BlendMode.LAYER, or a bitmap being drawn to. Without one they do nothing.
    cut_layer: Option<usize>,
    /// Active stencil masks; the last one is the current clip
    /// (already intersected with the ones below it).
    masks: Vec<sk::Mask>,
    mask_state: MaskState,
    anti_alias: bool,
    raster: Raster,
}

impl TinySkiaRenderBackend {
    /// `out_*` is the size of the frame this backend produces; `logical_*`
    /// is the square-pixel viewport reported to Ruffle.
    pub fn new(out_width: u32, out_height: u32, logical_width: u32, logical_height: u32) -> Self {
        let frame = sk::Pixmap::new(out_width.max(1), out_height.max(1))
            .expect("output size must be non-zero");
        let mut backend = Self {
            out_width: out_width.max(1),
            out_height: out_height.max(1),
            viewport: ViewportDimensions {
                width: logical_width,
                height: logical_height,
                scale_factor: 1.0,
            },
            base: sk::Transform::identity(),
            layers: vec![frame],
            cut_layer: None,
            masks: Vec::new(),
            mask_state: MaskState::DrawContent,
            anti_alias: true,
            raster: Raster::default(),
        };
        backend.update_base();
        backend
    }

    /// Another size for the frame. The viewport has to be set after it.
    pub fn resize(&mut self, width: u32, height: u32) {
        (self.out_width, self.out_height) = (width.max(1), height.max(1));
        self.layers = vec![self.new_layer()];
    }

    /// The last submitted frame: premultiplied RGBA, `out_width` x `out_height`.
    pub fn frame(&self) -> &sk::Pixmap {
        &self.layers[0]
    }

    fn update_base(&mut self) {
        let sx = self.out_width as f32 / self.viewport.width.max(1) as f32;
        let sy = self.out_height as f32 / self.viewport.height.max(1) as f32;
        self.base = sk::Transform::from_scale(sx, sy);
    }

    fn new_layer(&self) -> sk::Pixmap {
        sk::Pixmap::new(self.out_width, self.out_height).expect("layer size must be non-zero")
    }

    fn begin_frame(&mut self, clear: Color) {
        self.layers.truncate(1);
        self.cut_layer = None;
        self.masks.clear();
        self.mask_state = MaskState::DrawContent;
        let c = if clear.a > 0 {
            sk::Color::from_rgba8(clear.r, clear.g, clear.b, clear.a)
        } else {
            sk::Color::TRANSPARENT
        };
        self.layers[0].fill(c);
    }

    /// Draw `commands` onto `target`, one pixel per logical pixel, leaving the
    /// main frame's state untouched. `cut` lets ALPHA and ERASE act on `target`.
    fn render_onto(&mut self, target: sk::Pixmap, commands: CommandList, anti_alias: bool, cut: bool) -> sk::Pixmap {
        let (width, height) = (target.width(), target.height());
        let saved = (
            std::mem::replace(&mut self.out_width, width),
            std::mem::replace(&mut self.out_height, height),
            std::mem::replace(&mut self.base, sk::Transform::identity()),
            std::mem::replace(&mut self.layers, vec![target]),
            std::mem::replace(&mut self.cut_layer, cut.then_some(0)),
            std::mem::take(&mut self.masks),
            std::mem::replace(&mut self.mask_state, MaskState::DrawContent),
            std::mem::replace(&mut self.anti_alias, anti_alias),
        );
        commands.execute(self);
        self.layers.truncate(1);
        let target = self.layers.pop().expect("offscreen target");
        (
            self.out_width,
            self.out_height,
            self.base,
            self.layers,
            self.cut_layer,
            self.masks,
            self.mask_state,
            self.anti_alias,
        ) = saved;
        target
    }

    /// Redraw one cached-as-bitmap object and run its filters.
    fn update_cache_entry(&mut self, entry: BitmapCacheEntry) {
        let data = as_bitmap_data(&entry.handle);
        // The old contents are not needed: the entry starts from a clear.
        let mut target = {
            let old = data.pixmap.borrow();
            sk::Pixmap::new(old.width(), old.height()).expect("cache bitmap size")
        };
        if entry.clear.a > 0 {
            target.fill(sk_color(entry.clear));
        }
        let mut result = self.render_onto(target, entry.commands, self.anti_alias, false);
        for filter in &entry.filters {
            result = apply_filter_to(filters::Source::whole(&result), filter);
        }
        *data.pixmap.borrow_mut() = result;
    }

    /// Run `commands` into a fresh transparent layer and return it.
    fn render_to_layer(&mut self, commands: CommandList) -> sk::Pixmap {
        let layer = self.new_layer();
        self.layers.push(layer);
        commands.execute(self);
        self.layers.pop().expect("layer stack underflow")
    }

    fn device(&self, matrix: &Matrix) -> sk::Transform {
        self.base.pre_concat(to_sk(matrix))
    }

    /// `base` for an object `tz` pixels into the screen: Flash's perspective
    /// shrinks it towards the middle of the stage. None when it is behind the
    /// viewer.
    fn base_at_depth(&self, tz: f64) -> Option<sk::Transform> {
        if tz == 0.0 {
            return Some(self.base);
        }
        let target = self.layers.last()?;
        let (cx, cy) = (target.width() as f32 / 2.0, target.height() as f32 / 2.0);
        // The viewer stands back by the focal length, given for a stage 2 wide.
        let focal = PerspectiveProjection::default().focal_length(2.0);
        let depth = tz as f32 * self.base.sx.hypot(self.base.ky) / cx;
        let k = focal / (focal + depth);
        (k.is_finite() && k > 0.0)
            .then(|| self.base.post_concat(sk::Transform::from_row(k, 0.0, 0.0, k, cx * (1.0 - k), cy * (1.0 - k))))
    }

    /// Run `draw` with the object moved to its depth.
    fn at_depth(&mut self, tz: f64, draw: impl FnOnce(&mut Self)) {
        let Some(base) = self.base_at_depth(tz) else { return };
        let flat = std::mem::replace(&mut self.base, base);
        draw(self);
        self.base = flat;
    }

    /// Fill `path` on the current target; `ts` takes it to output pixels.
    fn fill(&mut self, path: &sk::Path, source: &Source<'_>, rule: sk::FillRule, ts: sk::Transform) {
        let Self {
            layers,
            masks,
            raster,
            anti_alias,
            ..
        } = self;
        let target = layers.last_mut().expect("no target layer");
        raster.fill(target, masks.last(), path, ts, rule, *anti_alias, source);
    }

    /// Fill one part of a shape, reusing its runs if it has not moved.
    fn fill_part(
        &mut self,
        part: &raster::Part,
        at: &raster::Placement,
        path: Option<&sk::Path>,
        outline: impl FnOnce() -> Option<(sk::Path, sk::Transform)>,
        source: &Source<'_>,
    ) {
        let target = self.layers.last_mut().expect("no target layer");
        self.raster.fill_cached(target, self.masks.last(), part, at, path, outline, self.anti_alias, source);
    }

    fn stroke(&mut self, path: &sk::Path, source: &Source<'_>, stroke: &sk::Stroke, ts: sk::Transform) {
        let detail = sk::PathStroker::compute_resolution_scale(&ts);
        if let Some(outline) = path.stroke(stroke, detail) {
            self.fill(&outline, source, sk::FillRule::Winding, ts);
        }
    }

    fn add_to_mask(&mut self, path: &sk::Path, part: Option<&raster::Part>, ts: sk::Transform) {
        if let MaskState::DrawMask(mask) = &mut self.mask_state {
            // Flash unions mask shapes; non-zero winding gives that for
            // overlapping layers (same choice as Ruffle's canvas backend).
            self.raster.cover(mask, part, path, ts, self.anti_alias);
        }
    }

    fn draw_lines(&mut self, color: Color, mut matrix: Matrix, closed: bool) {
        matrix.tx += Twips::HALF_PX;
        matrix.ty += Twips::HALF_PX;
        let path = unit_line(closed);
        match self.mask_state {
            MaskState::ClearMask => {}
            MaskState::DrawMask(_) => {
                let ts = self.device(&matrix);
                self.add_to_mask(&path, None, ts);
            }
            MaskState::DrawContent => {
                // Transform the path, not the stroke, so the line stays 1px wide.
                let Some(path) = path.transform(to_sk(&matrix)) else {
                    return;
                };
                let stroke = sk::Stroke {
                    width: 1.0,
                    line_cap: sk::LineCap::Butt,
                    line_join: sk::LineJoin::Miter,
                    ..Default::default()
                };
                let base = self.base;
                self.stroke(&path, &Source::Solid(packed(color)), &stroke, base);
            }
        }
    }

    fn composite(&mut self, layer: &sk::Pixmap, mode: &RenderBlendMode) {
        let at = match mode {
            RenderBlendMode::Builtin(BlendMode::Alpha | BlendMode::Erase) => match self.cut_layer {
                Some(at) => at,
                None => return,
            },
            _ => self.layers.len() - 1,
        };
        let target = &mut self.layers[at];
        let builtin = match mode {
            RenderBlendMode::Builtin(m) => *m,
            RenderBlendMode::Shader(shader) => {
                *target = blend_shader(as_shader(shader), target, layer);
                return;
            }
        };
        let sk_mode = match builtin {
            BlendMode::Normal | BlendMode::Layer => {
                raster::draw_layer(target, layer);
                return;
            }
            BlendMode::Multiply => sk::BlendMode::Multiply,
            BlendMode::Screen => sk::BlendMode::Screen,
            BlendMode::Lighten => sk::BlendMode::Lighten,
            BlendMode::Darken => sk::BlendMode::Darken,
            BlendMode::Difference => sk::BlendMode::Difference,
            BlendMode::Add => sk::BlendMode::Plus,
            BlendMode::Overlay => sk::BlendMode::Overlay,
            BlendMode::HardLight => sk::BlendMode::HardLight,
            BlendMode::Alpha => {
                blend_alpha(target, layer);
                return;
            }
            BlendMode::Erase => sk::BlendMode::DestinationOut,
            BlendMode::Subtract => {
                blend_subtract(target, layer);
                return;
            }
            BlendMode::Invert => {
                blend_invert(target, layer);
                return;
            }
        };
        let paint = sk::PixmapPaint {
            opacity: 1.0,
            blend_mode: sk_mode,
            quality: sk::FilterQuality::Nearest,
        };
        target.draw_pixmap(0, 0, layer.as_ref(), &paint, sk::Transform::identity(), None);
    }

    fn render_shape_content(&mut self, shape: &ShapeData, transform: &RuffleTransform) {
        let object = to_sk(&transform.matrix);
        let device = self.base.pre_concat(object);
        let mut line_scales = LineScales::new(&transform.matrix);
        let ct = &transform.color_transform;
        for command in &shape.0 {
            match command {
                ShapeCommand::Fill { path, rule, paint, part } => {
                    let at = raster::Placement {
                        ts: device,
                        object: sk::Transform::identity(),
                        width: 0.0,
                        winding: *rule == sk::FillRule::Winding,
                    };
                    with_source(paint, ct, device, |source| self.fill_part(part, &at, Some(path), || None, source));
                }
                ShapeCommand::Stroke {
                    path,
                    width,
                    cap,
                    join,
                    miter_limit,
                    scale_mode,
                    paint,
                    part,
                } => {
                    let width = line_scales.transform_width(*width, *scale_mode);
                    let stroke = sk::Stroke {
                        width,
                        line_cap: *cap,
                        line_join: *join,
                        miter_limit: *miter_limit,
                        dash: None,
                    };
                    let base = self.base;
                    let at = raster::Placement { ts: base, object, width, winding: true };
                    // Like canvas: transform the geometry, then stroke with an
                    // untransformed width so joins and caps are not distorted.
                    let outline = || {
                        let logical_path = path.clone().transform(object)?;
                        let detail = sk::PathStroker::compute_resolution_scale(&base);
                        Some((logical_path.stroke(&stroke, detail)?, base))
                    };
                    with_source(paint, ct, device, |source| self.fill_part(part, &at, None, outline, source));
                }
            }
        }
    }
}

impl RenderBackend for TinySkiaRenderBackend {
    fn viewport_dimensions(&self) -> ViewportDimensions {
        self.viewport
    }

    fn set_viewport_dimensions(&mut self, dimensions: ViewportDimensions) {
        self.viewport = dimensions;
        self.update_base();
    }

    fn register_shape(&mut self, shape: DistilledShape, bitmap_source: &dyn BitmapSource) -> ShapeHandle {
        let commands = convert_shape(&shape, bitmap_source, self);
        ShapeHandle(Arc::new(ShapeData(commands)))
    }

    fn render_offscreen(
        &mut self,
        handle: BitmapHandle,
        commands: CommandList,
        quality: StageQuality,
        bounds: PixelRegion,
    ) -> Option<Box<dyn SyncHandle>> {
        // Work on a copy: the commands may read the bitmap being drawn to.
        let target = as_bitmap_data(&handle).pixmap.borrow().clone();
        let result = self.render_onto(target, commands, quality != StageQuality::Low, true);
        *as_bitmap_data(&handle).pixmap.borrow_mut() = result;
        Some(Box::new(ReadBack { handle, region: bounds }))
    }

    fn is_offscreen_supported(&self) -> bool {
        true
    }

    fn is_filter_supported(&self, filter: &Filter) -> bool {
        filters::is_supported(filter)
    }

    fn apply_filter(
        &mut self,
        source: BitmapHandle,
        source_point: (u32, u32),
        source_size: (u32, u32),
        destination: BitmapHandle,
        dest_point: (i32, i32),
        filter: Filter,
    ) -> Option<Box<dyn SyncHandle>> {
        let result = {
            let pixmap = as_bitmap_data(&source).pixmap.borrow();
            let region = filters::Source::region(
                &pixmap,
                source_point.0,
                source_point.1,
                source_size.0,
                source_size.1,
            );
            region.map(|region| apply_filter_to(region, &filter))
        };
        let region = {
            let mut dest = as_bitmap_data(&destination).pixmap.borrow_mut();
            if let Some(result) = &result {
                copy_into(&mut dest, result, dest_point);
            }
            PixelRegion::for_whole_size(dest.width(), dest.height())
        };
        Some(Box::new(ReadBack {
            handle: destination,
            region,
        }))
    }

    fn submit_frame(&mut self, clear: Color, commands: CommandList, cache_entries: Vec<BitmapCacheEntry>) {
        for entry in cache_entries {
            self.update_cache_entry(entry);
        }
        self.begin_frame(clear);
        commands.execute(self);
    }

    fn create_empty_texture(&mut self, width: NonZeroU32, height: NonZeroU32) -> Result<BitmapHandle, Error> {
        let pixmap = sk::Pixmap::new(width.get(), height.get())
            .ok_or_else(|| Error::Unimplemented("texture too large".into()))?;
        Ok(BitmapHandle(Arc::new(BitmapData::new(pixmap))))
    }

    fn register_bitmap(&mut self, bitmap: Bitmap<'_>) -> Result<BitmapHandle, Error> {
        let pixmap = bitmap_to_pixmap(bitmap);
        Ok(BitmapHandle(Arc::new(BitmapData::new(pixmap))))
    }

    fn update_texture(&mut self, handle: &BitmapHandle, bitmap: Bitmap<'_>, region: PixelRegion) -> Result<(), Error> {
        let data = as_bitmap_data(handle);
        let src = bitmap_to_pixmap(bitmap);
        let mut dst = data.pixmap.borrow_mut();
        if dst.width() != src.width() || dst.height() != src.height() {
            *dst = src;
            return Ok(());
        }
        let w = dst.width() as usize;
        let x0 = (region.x_min as usize).min(w);
        let x1 = (region.x_max as usize).min(w);
        let y1 = (region.y_max as usize).min(dst.height() as usize);
        for y in region.y_min as usize..y1 {
            let a = (y * w + x0) * 4;
            let b = (y * w + x1) * 4;
            dst.data_mut()[a..b].copy_from_slice(&src.data()[a..b]);
        }
        Ok(())
    }

    fn create_context3d(&mut self, profile: Context3DProfile) -> Result<Box<dyn Context3D>, Error> {
        Ok(Box::new(context3d::CpuContext3D::new(profile)))
    }

    fn debug_info(&self) -> Cow<'static, str> {
        Cow::Borrowed("Renderer: tiny-skia (CPU)")
    }

    fn name(&self) -> &'static str {
        "tinyskia"
    }

    fn set_quality(&mut self, quality: StageQuality) {
        self.anti_alias = quality != StageQuality::Low;
    }

    fn compile_pixelbender_shader(&mut self, shader: PixelBenderShader) -> Result<PixelBenderShaderHandle, Error> {
        let shader = pixel_bender::Shader::new(shader)
            .map_err(|e| Error::Unimplemented(format!("Pixel Bender shader: {e}").into()))?;
        Ok(PixelBenderShaderHandle(Arc::new(shader)))
    }

    fn run_pixelbender_shader(
        &mut self,
        handle: PixelBenderShaderHandle,
        arguments: &[PixelBenderShaderArgument],
        target: &PixelBenderTarget,
    ) -> Result<PixelBenderOutput, Error> {
        let shader = as_shader(&handle);
        match target {
            PixelBenderTarget::Bitmap(target) => {
                let (width, height) = {
                    let p = as_bitmap_data(target).pixmap.borrow();
                    (p.width(), p.height())
                };
                // Into a fresh bitmap, as the target may also be an input.
                let result = run_shader(shader, arguments, None, (width, height), false);
                *as_bitmap_data(target).pixmap.borrow_mut() = result;
                Ok(PixelBenderOutput::Bitmap(Box::new(ReadBack {
                    handle: target.clone(),
                    region: PixelRegion::for_whole_size(width, height),
                })))
            }
            PixelBenderTarget::Bytes { width, height } => {
                let channels = shader.output_channels();
                let mut bytes = Vec::with_capacity(*width as usize * *height as usize * channels * 4);
                with_inputs(arguments, None, false, |run| {
                    shader.run(run, *width, *height, |_, v| {
                        for c in &v[..channels] {
                            bytes.extend_from_slice(&c.to_ne_bytes());
                        }
                    });
                });
                Ok(PixelBenderOutput::Bytes(bytes))
            }
        }
    }

    fn resolve_sync_handle(&mut self, handle: Box<dyn SyncHandle>, with_rgba: RgbaBufRead) -> Result<(), Error> {
        let handle: Box<dyn Any> = handle;
        let read = handle
            .downcast::<ReadBack>()
            .map_err(|_| Error::Unimplemented("foreign sync handle".into()))?;
        let pixmap = as_bitmap_data(&read.handle).pixmap.borrow();
        let stride = pixmap.width() * 4;
        let start = (read.region.y_min * stride + read.region.x_min * 4) as usize;
        with_rgba(pixmap.data().get(start..).unwrap_or(&[]), stride);
        Ok(())
    }
}

impl CommandHandler for TinySkiaRenderBackend {
    fn render_bitmap(
        &mut self,
        bitmap: BitmapHandle,
        transform: RuffleTransform,
        smoothing: bool,
        pixel_snapping: PixelSnapping,
        region: PixelRegion,
    ) {
        if matches!(self.mask_state, MaskState::ClearMask) {
            return;
        }
        if transform.tz != 0.0 {
            let (tz, flat) = (transform.tz, RuffleTransform { tz: 0.0, ..transform });
            self.at_depth(tz, |this| this.render_bitmap(bitmap, flat, smoothing, pixel_snapping, region));
            return;
        }
        let mut matrix = transform.matrix;
        pixel_snapping.apply(&mut matrix);
        let device = self.device(&matrix);
        let Some(rect) = sk::Rect::from_xywh(0.0, 0.0, region.width() as f32, region.height() as f32) else {
            return;
        };
        if matches!(self.mask_state, MaskState::DrawMask(_)) {
            let path = sk::PathBuilder::from_rect(rect);
            self.add_to_mask(&path, None, device);
            return;
        }
        let data = as_bitmap_data(&bitmap);
        let pixmap = data.pixmap.borrow();
        let source = device.pre_translate(-(region.x_min as f32), -(region.y_min as f32));
        if let Some(bitmap) = bitmap_source(&pixmap, &transform.color_transform, source, smoothing, false) {
            let path = sk::PathBuilder::from_rect(rect);
            self.fill(&path, &Source::Bitmap(&bitmap), sk::FillRule::Winding, device);
        }
    }

    fn render_stage3d(&mut self, bitmap: BitmapHandle, transform: RuffleTransform) {
        let mut transform = transform;
        let region = {
            let data = as_bitmap_data(&bitmap);
            let pixmap = data.pixmap.borrow();
            let d = self.device(&transform.matrix);
            data.shown.set(Some((d.sx.hypot(d.ky), d.kx.hypot(d.sy))));
            if let Some((width, height)) = data.stands_for.get() {
                let (x, y) = (width as f32 / pixmap.width() as f32, height as f32 / pixmap.height() as f32);
                let m = &mut transform.matrix;
                (m.a, m.b, m.c, m.d) = (m.a * x, m.b * x, m.c * y, m.d * y);
            }
            PixelRegion::for_whole_size(pixmap.width(), pixmap.height())
        };
        self.render_bitmap(bitmap, transform, false, PixelSnapping::Never, region);
    }

    fn render_shape(&mut self, shape: ShapeHandle, transform: RuffleTransform) {
        if transform.tz != 0.0 {
            let (tz, flat) = (transform.tz, RuffleTransform { tz: 0.0, ..transform });
            self.at_depth(tz, |this| this.render_shape(shape, flat));
            return;
        }
        let shape = as_shape_data(&shape);
        match self.mask_state {
            MaskState::ClearMask => {}
            MaskState::DrawMask(_) => {
                // Strokes do not contribute to masks in Flash.
                let device = self.device(&transform.matrix);
                for command in &shape.0 {
                    if let ShapeCommand::Fill { path, part, .. } = command {
                        self.add_to_mask(path, Some(part), device);
                    }
                }
            }
            MaskState::DrawContent => self.render_shape_content(shape, &transform),
        }
    }

    fn render_alpha_mask(&mut self, maskee_commands: CommandList, mask_commands: CommandList) {
        if !matches!(self.mask_state, MaskState::DrawContent) {
            return;
        }
        let mut maskee = self.render_to_layer(maskee_commands);
        let mask = self.render_to_layer(mask_commands);
        let paint = sk::PixmapPaint {
            opacity: 1.0,
            blend_mode: sk::BlendMode::DestinationIn,
            quality: sk::FilterQuality::Nearest,
        };
        maskee.draw_pixmap(0, 0, mask.as_ref(), &paint, sk::Transform::identity(), None);
        self.composite(&maskee, &RenderBlendMode::Builtin(BlendMode::Normal));
    }

    fn draw_rect(&mut self, color: Color, matrix: Matrix) {
        let Some(rect) = sk::Rect::from_xywh(0.0, 0.0, 1.0, 1.0) else {
            return;
        };
        let device = self.device(&matrix);
        match self.mask_state {
            MaskState::ClearMask => {}
            MaskState::DrawMask(_) => {
                let path = sk::PathBuilder::from_rect(rect);
                self.add_to_mask(&path, None, device);
            }
            MaskState::DrawContent => {
                let path = sk::PathBuilder::from_rect(rect);
                self.fill(&path, &Source::Solid(packed(color)), sk::FillRule::Winding, device);
            }
        }
    }

    fn draw_line(&mut self, color: Color, matrix: Matrix) {
        self.draw_lines(color, matrix, false);
    }

    fn draw_line_rect(&mut self, color: Color, matrix: Matrix) {
        self.draw_lines(color, matrix, true);
    }

    fn push_mask(&mut self) {
        if matches!(self.mask_state, MaskState::DrawContent) {
            let mask = sk::Mask::new(self.out_width, self.out_height).expect("mask size must be non-zero");
            self.mask_state = MaskState::DrawMask(mask);
        }
    }

    fn activate_mask(&mut self) {
        if let MaskState::DrawMask(_) = self.mask_state {
            let MaskState::DrawMask(mut mask) =
                std::mem::replace(&mut self.mask_state, MaskState::DrawContent)
            else {
                unreachable!()
            };
            if let Some(parent) = self.masks.last() {
                // Nested masks intersect.
                for (m, p) in mask.data_mut().iter_mut().zip(parent.data()) {
                    *m = ((*m as u16 * *p as u16 + 127) / 255) as u8;
                }
            }
            self.masks.push(mask);
        }
    }

    fn deactivate_mask(&mut self) {
        if matches!(self.mask_state, MaskState::DrawContent) {
            self.mask_state = MaskState::ClearMask;
        }
    }

    fn pop_mask(&mut self) {
        if matches!(self.mask_state, MaskState::ClearMask) {
            self.masks.pop();
            self.mask_state = MaskState::DrawContent;
        }
    }

    fn blend(&mut self, commands: CommandList, blend_mode: RenderBlendMode) {
        if matches!(blend_mode, RenderBlendMode::Builtin(BlendMode::Normal))
            || !matches!(self.mask_state, MaskState::DrawContent)
        {
            commands.execute(self);
            return;
        }
        // Flash blends a display object as a whole group, so render it to a
        // layer first (canvas draws children directly; this is the correct form).
        let outer = self.cut_layer;
        if matches!(blend_mode, RenderBlendMode::Builtin(BlendMode::Layer)) {
            self.cut_layer = Some(self.layers.len());
        }
        let layer = self.render_to_layer(commands);
        self.cut_layer = outer;
        self.composite(&layer, &blend_mode);
    }
}

// ---------------------------------------------------------------------------
// Shape conversion
// ---------------------------------------------------------------------------

fn convert_shape(
    shape: &DistilledShape,
    bitmap_source: &dyn BitmapSource,
    backend: &mut TinySkiaRenderBackend,
) -> Vec<ShapeCommand> {
    use swf::{LineCapStyle, LineJoinStyle};

    let mut out = Vec::new();
    for path in &shape.paths {
        match path {
            DrawPath::Fill {
                style,
                commands,
                winding_rule,
            } => {
                let Some(sk_path) = build_path(commands, false) else {
                    continue;
                };
                let Some(paint) = convert_fill_style(style, bitmap_source, backend) else {
                    continue;
                };
                let rule = match winding_rule {
                    RuffleFillRule::EvenOdd => sk::FillRule::EvenOdd,
                    RuffleFillRule::NonZero => sk::FillRule::Winding,
                };
                out.push(ShapeCommand::Fill {
                    path: sk_path,
                    rule,
                    paint,
                    part: Default::default(),
                });
            }
            DrawPath::Stroke {
                style,
                is_closed,
                commands,
            } => {
                let Some(sk_path) = build_path(commands, *is_closed) else {
                    continue;
                };
                let Some(paint) = convert_fill_style(style.fill_style(), bitmap_source, backend) else {
                    continue;
                };
                let cap = match style.start_cap() {
                    LineCapStyle::None => sk::LineCap::Butt,
                    LineCapStyle::Round => sk::LineCap::Round,
                    LineCapStyle::Square => sk::LineCap::Square,
                };
                let (join, miter_limit) = match style.join_style() {
                    LineJoinStyle::Round => (sk::LineJoin::Round, 4.0),
                    LineJoinStyle::Bevel => (sk::LineJoin::Bevel, 4.0),
                    LineJoinStyle::Miter(limit) => (sk::LineJoin::Miter, limit.to_f32().max(1.0)),
                };
                let scale_mode = match (style.allow_scale_x(), style.allow_scale_y()) {
                    (false, false) => LineScaleMode::None,
                    (true, false) => LineScaleMode::Horizontal,
                    (false, true) => LineScaleMode::Vertical,
                    (true, true) => LineScaleMode::Both,
                };
                out.push(ShapeCommand::Stroke {
                    path: sk_path,
                    width: style.width().to_pixels() as f32,
                    cap,
                    join,
                    miter_limit,
                    scale_mode,
                    paint,
                    part: Default::default(),
                });
            }
        }
    }
    out
}

fn convert_fill_style(
    style: &swf::FillStyle,
    bitmap_source: &dyn BitmapSource,
    backend: &mut TinySkiaRenderBackend,
) -> Option<Paint> {
    use swf::FillStyle;
    Some(match style {
        FillStyle::Color(color) => Paint::Color(*color),
        FillStyle::LinearGradient(g) => Paint::Linear(GradientPaint::new(g)),
        FillStyle::RadialGradient(g) => Paint::Radial(GradientPaint::new(g), 0.0),
        FillStyle::FocalGradient { gradient, focal_point } => {
            Paint::Radial(GradientPaint::new(gradient), focal_point.to_f32().clamp(-0.98, 0.98))
        }
        FillStyle::Bitmap {
            id,
            matrix,
            is_smoothed,
            is_repeating,
        } => {
            let Some(handle) = bitmap_source.bitmap_handle(*id, backend) else {
                log::warn!("shape fill uses unknown bitmap {id}");
                return None;
            };
            Paint::Bitmap {
                handle,
                matrix: *matrix,
                smoothed: *is_smoothed,
                repeating: *is_repeating,
            }
        }
    })
}

/// Build a tiny-skia path in pixel units (twips / 20).
///
/// A path of pen moves only (the drawing API emits these, e.g. a lone
/// `MoveTo` after `lineStyle`) draws nothing in Flash. Closing one would make
/// tiny-skia draw a round-cap dot, so such paths are dropped.
fn build_path(commands: &[DrawCommand], close: bool) -> Option<sk::Path> {
    if commands.iter().all(|c| matches!(c, DrawCommand::MoveTo(_))) {
        return None;
    }
    let px = |t: Twips| t.to_pixels() as f32;
    let mut pb = sk::PathBuilder::new();
    for command in commands {
        match command {
            DrawCommand::MoveTo(p) => pb.move_to(px(p.x), px(p.y)),
            DrawCommand::LineTo(p) => pb.line_to(px(p.x), px(p.y)),
            DrawCommand::QuadraticCurveTo { control, anchor } => {
                pb.quad_to(px(control.x), px(control.y), px(anchor.x), px(anchor.y))
            }
            DrawCommand::CubicCurveTo {
                control_a,
                control_b,
                anchor,
            } => pb.cubic_to(
                px(control_a.x),
                px(control_a.y),
                px(control_b.x),
                px(control_b.y),
                px(anchor.x),
                px(anchor.y),
            ),
        }
    }
    if close {
        pb.close();
    }
    pb.finish()
}

fn unit_line(closed: bool) -> sk::Path {
    let mut pb = sk::PathBuilder::new();
    pb.move_to(0.0, 0.0);
    pb.line_to(1.0, 0.0);
    if closed {
        pb.line_to(1.0, 1.0);
        pb.line_to(0.0, 1.0);
        pb.close();
    }
    pb.finish().expect("unit line is a valid path")
}

// ---------------------------------------------------------------------------
// Paint
// ---------------------------------------------------------------------------

/// Call `f` with what `paint` fills with. `device` takes shape space to output
/// pixels. A flat gradient or bitmap matrix is handled as Flash does: the
/// gradient's last colour, and nothing for a bitmap.
fn with_source(paint: &Paint, ct: &ColorTransform, device: sk::Transform, f: impl FnOnce(&Source<'_>)) {
    let gradient = |g: &GradientPaint, focal, f: &mut dyn FnMut(&Source<'_>)| {
        if let Some(gradient) = gradient_source(g, focal, ct, device) {
            f(&Source::Gradient(&gradient));
        } else if let Some(last) = g.gradient.records.last() {
            f(&Source::Solid(packed(ct * last.color)));
        }
    };
    let mut f = Some(f);
    let mut once = |source: &Source<'_>| {
        if let Some(f) = f.take() {
            f(source);
        }
    };
    match paint {
        Paint::Color(color) => once(&Source::Solid(packed(ct * *color))),
        Paint::Linear(g) => gradient(g, None, &mut once),
        Paint::Radial(g, focal) => gradient(g, Some(*focal), &mut once),
        Paint::Bitmap {
            handle,
            matrix,
            smoothed,
            repeating,
        } => {
            let pixmap = as_bitmap_data(handle).pixmap.borrow();
            let ts = device.pre_concat(swf_to_sk(matrix));
            if let Some(bitmap) = bitmap_source(&pixmap, ct, ts, *smoothed, *repeating) {
                once(&Source::Bitmap(&bitmap));
            }
        }
    }
}

fn bitmap_source<'a>(
    pixmap: &'a sk::Pixmap,
    ct: &ColorTransform,
    ts: sk::Transform,
    smooth: bool,
    repeat: bool,
) -> Option<raster::Bitmap<'a>> {
    let (opacity, tint) = if *ct == ColorTransform::IDENTITY {
        (256, None)
    } else if is_alpha_only(ct) {
        (i32::from(ct.a_multiply.get()).clamp(0, 256) as u32, None)
    } else {
        // The multipliers are stored in 1/256ths already.
        let tint = Tint {
            multiply: [ct.r_multiply, ct.g_multiply, ct.b_multiply, ct.a_multiply].map(|m| i32::from(m.get())),
            add: [ct.r_add, ct.g_add, ct.b_add, ct.a_add].map(i32::from),
        };
        (256, Some(tint))
    };
    raster::Bitmap::new(pixmap, ts, smooth, repeat, opacity, tint)
}

fn gradient_source(
    paint: &GradientPaint,
    focal: Option<f32>,
    ct: &ColorTransform,
    device: sk::Transform,
) -> Option<raster::Gradient> {
    let g = &paint.gradient;
    let spread = match g.spread {
        swf::GradientSpread::Pad => Spread::Pad,
        swf::GradientSpread::Reflect => Spread::Reflect,
        swf::GradientSpread::Repeat => Spread::Repeat,
    };
    let ts = device
        .pre_concat(swf_to_sk(&g.matrix))
        .pre_scale(GRADIENT_EXTENT, GRADIENT_EXTENT);
    raster::Gradient::new(ts, focal, spread, paint.colors(ct)?)
}

/// The gradient's 256 colours, with the rounding of Ruffle's GPU renderer.
fn gradient_table(g: &swf::Gradient, ct: &ColorTransform) -> Option<[u32; 256]> {
    let linear = g.interpolation == swf::GradientInterpolation::LinearRgb;
    let records = &g.records;
    let last_index = records.len().checked_sub(1)?;
    let plain = *ct == ColorTransform::IDENTITY;
    let light = |c: u8| if linear { to_linear(c) } else { f32::from(c) };
    let mut table = [0; 256];
    let mut at = 0;
    for (t, out) in table.iter_mut().enumerate() {
        if at < last_index && t > usize::from(records[at + 1].ratio) {
            at += 1;
        }
        let (a, b) = (&records[at], &records[(at + 1).min(last_index)]);
        let (from, to) = (f32::from(a.ratio), f32::from(b.ratio));
        // Stops can be out of order: hold the colour until its own position.
        let k = if from == to || t as f32 <= from { 0.0 } else if t as f32 > to { 1.0 } else { (t as f32 - from) / (to - from) };
        let mix = |a: f32, b: f32| (a + (b - a) * k) as u8;
        let alpha = mix(f32::from(a.color.a), f32::from(b.color.a));
        let channel = |a: u8, b: u8| {
            let c = mix(light(a), light(b));
            if linear { from_linear(c, alpha) } else { c }
        };
        let color = Color {
            r: channel(a.color.r, b.color.r),
            g: channel(a.color.g, b.color.g),
            b: channel(a.color.b, b.color.b),
            a: alpha,
        };
        *out = packed(if plain { color } else { ct * color });
    }
    Some(table)
}

/// Flash's "linearRGB" gradients blend in linear light, here 0..255.
fn to_linear(c: u8) -> f32 {
    let c = f32::from(c) / 255.0;
    255.0 * if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

/// Back again. Colours are taken as if already multiplied by their alpha,
/// which brightens the see-through parts as the reference images do.
fn from_linear(c: u8, alpha: u8) -> u8 {
    if alpha == 0 {
        return 0;
    }
    let l = f32::from(c) / f32::from(alpha);
    let s = if l <= 0.0031308 { l * 12.92 } else { 1.055 * l.powf(1.0 / 2.4) - 0.055 };
    (s * f32::from(alpha) + 0.5) as u8
}

fn is_alpha_only(ct: &ColorTransform) -> bool {
    ct.r_multiply.is_one()
        && ct.g_multiply.is_one()
        && ct.b_multiply.is_one()
        && ct.r_add == 0
        && ct.g_add == 0
        && ct.b_add == 0
        && ct.a_add == 0
}

fn packed(c: Color) -> u32 {
    raster::premultiply(c.r, c.g, c.b, c.a)
}

// ---------------------------------------------------------------------------
// Blend modes tiny-skia does not have
// ---------------------------------------------------------------------------

/// BlendMode.SUBTRACT: destination colour minus source colour.
/// Take on the object's transparency, except where there is no object at all.
fn blend_alpha(dst: &mut sk::Pixmap, src: &sk::Pixmap) {
    for (d, s) in dst.data_mut().chunks_exact_mut(4).zip(src.data().chunks_exact(4)) {
        if !matches!(s[3], 0 | 255) {
            for c in d {
                *c = ((u32::from(*c) * u32::from(s[3]) + 127) / 255) as u8;
            }
        }
    }
}

fn blend_subtract(dst: &mut sk::Pixmap, src: &sk::Pixmap) {
    for (d, s) in dst.data_mut().chunks_exact_mut(4).zip(src.data().chunks_exact(4)) {
        if s[3] == 0 {
            continue;
        }
        for i in 0..3 {
            d[i] = d[i].saturating_sub(s[i]);
        }
        d[3] = d[3].max(s[3]).max(d[0]).max(d[1]).max(d[2]);
    }
}

/// BlendMode.INVERT: invert the destination where the source is opaque.
fn blend_invert(dst: &mut sk::Pixmap, src: &sk::Pixmap) {
    for (d, s) in dst.data_mut().chunks_exact_mut(4).zip(src.data().chunks_exact(4)) {
        let sa = s[3] as u16;
        if sa == 0 {
            continue;
        }
        let da = d[3] as u16;
        for i in 0..3 {
            let c = d[i] as u16;
            let inv = da.saturating_sub(c);
            d[i] = ((c * (255 - sa) + inv * sa + 127) / 255) as u8;
        }
    }
}

// ---------------------------------------------------------------------------
// Conversions
// ---------------------------------------------------------------------------

fn as_shader(handle: &PixelBenderShaderHandle) -> &pixel_bender::Shader {
    <dyn Any>::downcast_ref(&*handle.0).expect("shader handle must be a tiny-skia Shader")
}

fn shader_image(pixmap: &sk::Pixmap) -> pixel_bender::Image<'_> {
    pixel_bender::Image::Rgba8 {
        width: pixmap.width(),
        height: pixmap.height(),
        data: pixmap.data(),
    }
}

/// Gather a shader's inputs and hand them to `body`. `first_image` replaces the
/// first image input (a filter's source).
fn with_inputs(
    arguments: &[PixelBenderShaderArgument],
    mut first_image: Option<&sk::Pixmap>,
    zero_outside: bool,
    body: impl FnOnce(&pixel_bender::Run<'_>),
) {
    use pixel_bender::Image;

    let borrowed: Vec<_> = arguments
        .iter()
        .map(|a| match a {
            PixelBenderShaderArgument::ImageInput {
                texture: Some(ImageInputTexture::Bitmap(handle)),
                ..
            } => Some(as_bitmap_data(handle).pixmap.borrow()),
            _ => None,
        })
        .collect();

    let mut run = pixel_bender::Run {
        images: Vec::new(),
        values: Vec::new(),
        zero_outside,
    };
    for (argument, borrowed) in arguments.iter().zip(&borrowed) {
        match argument {
            PixelBenderShaderArgument::ImageInput { index, texture, .. } => {
                let image = if let Some(source) = first_image.take() {
                    shader_image(source)
                } else if let Some(pixmap) = borrowed {
                    shader_image(pixmap)
                } else if let Some(ImageInputTexture::Floats { width, height, data }) = texture {
                    let channels = match data.channel_count() {
                        3 => 4,
                        n => n as usize,
                    };
                    Image::Floats {
                        width: *width,
                        height: *height,
                        channels,
                        data: data.padded_data().into_owned(),
                    }
                } else {
                    Image::Empty
                };
                let index = usize::from(*index);
                if run.images.len() <= index {
                    run.images.resize_with(index + 1, || Image::Empty);
                }
                run.images[index] = image;
            }
            PixelBenderShaderArgument::ValueInput { index, value } => {
                run.values.push((usize::from(*index), value.clone()));
            }
        }
    }
    body(&run);
}

fn to_rgba8(v: [f32; 4]) -> [u8; 4] {
    // `as` turns NaN into 0.
    v.map(|c| (c.clamp(0.0, 1.0) * 255.0 + 0.5) as u8)
}

fn run_shader(
    shader: &pixel_bender::Shader,
    arguments: &[PixelBenderShaderArgument],
    first_image: Option<&sk::Pixmap>,
    (width, height): (u32, u32),
    zero_outside: bool,
) -> sk::Pixmap {
    let mut out = sk::Pixmap::new(width, height).expect("shader output size");
    let data = out.data_mut();
    with_inputs(arguments, first_image, zero_outside, |run| {
        shader.run(run, width, height, |i, v| {
            data[i * 4..i * 4 + 4].copy_from_slice(&to_rgba8(v));
        });
    });
    out
}

/// BlendMode.SHADER: input 0 is the background, input 1 the object. Only the
/// part the object covers changes, and what was solid stays solid.
fn blend_shader(shader: &pixel_bender::Shader, background: &sk::Pixmap, object: &sk::Pixmap) -> sk::Pixmap {
    let mut out = background.clone();
    let (width, height) = (background.width(), background.height());
    let Some((xs, ys)) = covered(object) else {
        return out;
    };
    let run = pixel_bender::Run {
        images: vec![shader_image(background), shader_image(object)],
        values: Vec::new(),
        zero_outside: true,
    };
    let data = out.data_mut();
    shader.run(&run, width, height, |i, v| {
        if !xs.contains(&(i % width as usize)) || !ys.contains(&(i / width as usize)) {
            return;
        }
        let p = &mut data[i * 4..i * 4 + 4];
        let solid = p[3] == 255;
        p.copy_from_slice(&to_rgba8(v));
        if solid {
            p[3] = 255;
        }
    });
    clamp_to_alpha(&mut out);
    out
}

/// The columns and rows that hold anything at all.
fn covered(pixmap: &sk::Pixmap) -> Option<(std::ops::Range<usize>, std::ops::Range<usize>)> {
    let mut found: Option<(std::ops::Range<usize>, std::ops::Range<usize>)> = None;
    for (y, row) in pixmap.data().chunks_exact(pixmap.width() as usize * 4).enumerate() {
        let filled = |p: &[u8]| p[3] != 0;
        let Some(from) = row.chunks_exact(4).position(filled) else {
            continue;
        };
        let to = row.chunks_exact(4).rposition(filled).map_or(from, |x| x) + 1;
        found = Some(match found {
            None => (from..to, y..y + 1),
            Some((xs, ys)) => (xs.start.min(from)..xs.end.max(to), ys.start..y + 1),
        });
    }
    found
}

/// tiny-skia expects no colour above its alpha; shaders can break that.
fn clamp_to_alpha(pixmap: &mut sk::Pixmap) {
    for p in pixmap.data_mut().chunks_exact_mut(4) {
        for i in 0..3 {
            p[i] = p[i].min(p[3]);
        }
    }
}

fn apply_filter_to(source: filters::Source<'_>, filter: &Filter) -> sk::Pixmap {
    if let Filter::ShaderFilter(f) = filter {
        let mut out = run_shader(
            as_shader(&f.shader),
            &f.shader_args,
            Some(source.pixmap),
            (source.width, source.height),
            true,
        );
        clamp_to_alpha(&mut out);
        return out;
    }
    if let Filter::DisplacementMapFilter(f) = filter
        && let Some(map) = &f.map_bitmap
    {
        let map = as_bitmap_data(map).pixmap.borrow();
        return filters::apply(source, filter, Some(&map));
    }
    filters::apply(source, filter, None)
}

/// Copy `src` over `dst` (no blending) with its top left at `at`.
fn copy_into(dst: &mut sk::Pixmap, src: &sk::Pixmap, at: (i32, i32)) {
    let skip_x = at.0.min(0).unsigned_abs();
    let skip_y = at.1.min(0).unsigned_abs();
    let (dx, dy) = (at.0.max(0) as u32, at.1.max(0) as u32);
    let w = src.width().saturating_sub(skip_x).min(dst.width().saturating_sub(dx)) as usize * 4;
    let h = src.height().saturating_sub(skip_y).min(dst.height().saturating_sub(dy));
    if w == 0 {
        return;
    }
    let (src_stride, dst_stride) = (src.width() as usize * 4, dst.width() as usize * 4);
    for y in 0..h {
        let s = (y + skip_y) as usize * src_stride + skip_x as usize * 4;
        let d = (y + dy) as usize * dst_stride + dx as usize * 4;
        dst.data_mut()[d..d + w].copy_from_slice(&src.data()[s..s + w]);
    }
}

fn to_sk(m: &Matrix) -> sk::Transform {
    sk::Transform::from_row(m.a, m.b, m.c, m.d, m.tx.to_pixels() as f32, m.ty.to_pixels() as f32)
}

/// SWF fill/gradient matrices map twips to twips; in pixel units the linear
/// part is divided by 20 (as Ruffle's canvas `to_dom_matrix` does).
fn swf_to_sk(m: &swf::Matrix) -> sk::Transform {
    sk::Transform::from_row(
        m.a.to_f32() / 20.0,
        m.b.to_f32() / 20.0,
        m.c.to_f32() / 20.0,
        m.d.to_f32() / 20.0,
        m.tx.to_pixels() as f32,
        m.ty.to_pixels() as f32,
    )
}

fn sk_color(c: Color) -> sk::Color {
    sk::Color::from_rgba8(c.r, c.g, c.b, c.a)
}

fn bitmap_to_pixmap(bitmap: Bitmap<'_>) -> sk::Pixmap {
    let (w, h) = (bitmap.width(), bitmap.height());
    let empty = || sk::Pixmap::new(1, 1).expect("1x1 pixmap");
    let Some(size) = sk::IntSize::from_wh(w, h) else {
        return empty();
    };
    // Ruffle RGBA is premultiplied, the same as tiny-skia.
    sk::Pixmap::from_vec(bitmap.to_rgba().into_data(), size).unwrap_or_else(empty)
}
