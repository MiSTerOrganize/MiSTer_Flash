//! 3D without a graphics card: upstream's scene code (scene3d.rs, mesh3d.rs, context.rs, copied as
//! they are) on top of softgl.rs, and the part that gives a 3D sprite its picture.

mod context;
mod mesh3d;
mod ready;
mod scene3d;
pub mod softgl;

use std::cell::RefCell;
use std::rc::Rc;

use crate::director::chunks::w3d::types::{W3dNodeType, W3dScene};
use crate::player::{
    bitmap::bitmap::{get_system_default_palette, Bitmap, PaletteRef},
    cast_lib::CastMemberRef,
    cast_member::{CastMemberType, Shockwave3dRuntimeState},
    sprite::SpriteCamera,
    symbols::symbol::Symbol,
    DirPlayer,
};

struct Soft {
    context: context::WebGL2Context,
    scene: scene3d::Scene3dRenderer,
    pace: Pace,
}
/// Half as many dots across while the full picture takes too long.
#[derive(Default)]
struct Pace {
    half: bool,
    drawn: u32,
    time: f64,
}
impl Pace {
    /// A picture took so many seconds; there are this many for a frame. Whether the width changes.
    fn took(&mut self, time: f64, frame: f64) -> bool {
        self.drawn += 1;
        self.time += time;
        if self.drawn < 12 {
            return false;
        }
        let part = self.time / self.drawn as f64 / frame;
        (self.drawn, self.time) = (0, 0.0);
        let half = if self.half { part > 0.2 } else { part > 0.6 };
        let new = half != self.half;
        self.half = half;
        new
    }
}
impl Soft {
    fn new() -> Self {
        Soft {
            context: context::WebGL2Context::new(softgl::WebGl2RenderingContext::soft()).unwrap(),
            scene: scene3d::Scene3dRenderer::new(),
            pace: Pace::default(),
        }
    }
    fn picture(&self, w: u32, h: u32) -> Option<Bitmap> {
        let mut b = Bitmap::new(w as u16, h as u16, 32, 32, 8, PaletteRef::BuiltIn(get_system_default_palette()));
        self.put(w, h, &mut b, 0, 0)?;
        b.use_alpha = false;
        Some(b)
    }
    /// The picture, w x h, onto another one.
    fn put(&self, w: u32, h: u32, to: &mut Bitmap, x: i32, y: i32) -> Option<()> {
        let (pw, cols, rows, px) = self.context.gl().picture(self.scene.fbo_texture.as_ref()?)?;
        let (w, tw, th) = (w as usize, to.width as usize, to.height as i32);
        let (x0, x1) = (x.clamp(0, tw as i32) as usize, (x + w as i32).clamp(0, tw as i32) as usize);
        if x0 >= x1 {
            return Some(());
        }
        let skip = (x0 as i32 - x) as usize;
        let mut line = vec![0u32; w + 1];
        let mut have = usize::MAX;
        for ty in y.max(0)..(y + h as i32).min(th) {
            let row = (ty - y) as usize / rows;
            if row != have {
                have = row;
                let px = px.get(row * pw..(row + 1) * pw)?;
                if cols == 2 {
                    // Between two dots: half of each.
                    for ((d, &p), &n) in line.chunks_exact_mut(2).zip(px).zip(px[1..].iter().chain(px.last())) {
                        d[0] = p | 0xff00_0000;
                        d[1] = (p & n) + ((p ^ n) >> 1 & 0x7f7f_7f7f) | 0xff00_0000;
                    }
                } else {
                    for (d, &p) in line.iter_mut().zip(px) {
                        *d = p | 0xff00_0000;
                    }
                }
            }
            let from = &line[skip..skip + (x1 - x0)];
            // The dots of a picture are red, green, blue, opacity: the same as here in memory.
            let from = unsafe { std::slice::from_raw_parts(from.as_ptr() as *const u8, from.len() * 4) };
            let at = (ty as usize * tw + x0) * 4;
            to.data.get_mut(at..at + from.len())?.copy_from_slice(from);
        }
        Some(())
    }
}
thread_local! {
    static SOFT: RefCell<Option<Soft>> = const { RefCell::new(None) };
}

struct Pass {
    key: (i32, i32),
    scene: Rc<W3dScene>,
    state: Shockwave3dRuntimeState,
    camera: Option<Symbol>,
}

pub enum Drawn { Picture(Bitmap), There }

/// The picture of a 3D sprite, w x h; put straight onto another one if there is one given (and where).
pub fn draw(player: &mut DirPlayer, member_ref: &CastMemberRef, cams: Vec<SpriteCamera>, w: u32, h: u32, onto: Option<(&mut Bitmap, i32, i32)>) -> Option<Drawn> {
    SOFT.with(|s| {
        let mut s = s.borrow_mut();
        let soft = s.get_or_insert_with(Soft::new);
        // The core shows 224 lines of the stage, however many it has.
        softgl::set_rows(std::env::var("ROWS").ok().and_then(|r| r.parse().ok()).unwrap_or((player.movie.rect.height() + 48) / 224));
        static FIXED: std::sync::OnceLock<Option<i32>> = std::sync::OnceLock::new();
        let fixed = *FIXED.get_or_init(|| std::env::var("COLS").ok().and_then(|c| c.parse().ok()));
        softgl::set_cols(fixed.unwrap_or(1 + soft.pace.half as i32));
        let began = softgl::cpu();
        ready::ready(player, member_ref, &mut soft.scene);

        let own = (member_ref.cast_lib, member_ref.cast_member);
        let of = |key: (i32, i32)| {
            let m = CastMemberRef { cast_lib: key.0, cast_member: key.1 };
            let m = player.movie.cast_manager.find_member_by_ref(&m)?.member_type.as_shockwave3d()?;
            Some((m.parsed_scene.clone()?, m.runtime_state.clone()))
        };
        let mut passes = Vec::new();
        for cam in &cams {
            let key = cam.member.unwrap_or(own);
            let Some((scene, state)) = of(key) else { continue };
            if scene.nodes.iter().any(|n| n.node_type == W3dNodeType::View && n.name.eq_ignore_ascii_case(&cam.name)) {
                passes.push(Pass { key, scene, state, camera: Some(Symbol::from_str(&cam.name)) });
            }
        }
        if passes.is_empty() {
            let (scene, state) = of(own)?;
            passes.push(Pass { key: own, scene, state, camera: cams.first().map(|c| Symbol::from_str(&c.name)) });
        }
        for (i, p) in passes.iter().enumerate() {
            let clear = i == 0
                || p.camera.as_ref().and_then(|c| p.state.camera_clear_at_render.get(c).copied()).unwrap_or(true);
            soft.scene.active_camera = p.camera.clone();
            if let Err(e) = soft.scene.render_scene_with_state_ex(&soft.context, p.key, &p.scene, w, h, Some(&p.state), clear) {
                log::error!("3D: {e:?}");
            }
        }
        for p in &passes {
            for overlays in p.state.camera_overlays.values() {
                soft.scene.render_overlays_to_fbo(&soft.context, &p.key, overlays, w, h);
            }
        }
        player.w3d_any_rendered = true;
        let first = passes[0].key;
        let direct = onto.filter(|_| !softgl::watch() && !player.w3d_image_requested.contains(&first));
        let there = direct.is_some();
        let b = match direct {
            Some((to, x, y)) => {
                soft.put(w, h, to, x, y)?;
                None
            }
            None => Some(soft.picture(w, h)?),
        };
        if soft.pace.took(softgl::cpu() - began, 1.0 / player.get_fps().clamp(1, 60) as f64) && fixed.is_none() {
            soft.scene.fbo_width = 0; // made anew
        }
        if there {
            return Some(Drawn::There);
        }
        let b = b?;
        if softgl::watch() {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            b.data.hash(&mut h);
            let h = h.finish();
            unsafe {
                softgl::SAME.1 += 1;
                softgl::SAME.0 += (softgl::SAME.2 == h) as u32;
                softgl::SAME.2 = h;
            }
        }
        // member("3d").image: the last picture, once a game has asked for it.
        if player.w3d_image_requested.contains(&first) {
            if let Some(&r) = player.w3d_frame_buffers.get(&first) {
                player.bitmap_manager.replace_bitmap(r, b.clone());
            } else {
                let r = player.bitmap_manager.add_bitmap(b.clone());
                player.w3d_frame_buffers.insert(first, r);
            }
        }
        Some(Drawn::Picture(b))
    })
}

/// A 3D world that is on no sprite, for member("3d").image. Red, green, blue, opacity.
pub fn alone(scene: &Option<Rc<W3dScene>>, state: &Shockwave3dRuntimeState, w: u32, h: u32) -> Vec<u8> {
    let grey = || vec![128u8; (w * h * 4) as usize];
    let Some(scene) = scene else { return grey() };
    let mut soft = Soft::new();
    softgl::set_rows(1);
    softgl::set_cols(1);
    if soft.scene.render_scene_with_state(&soft.context, (0, 0), scene, w, h, Some(state)).is_err() {
        return grey();
    }
    soft.picture(w, h).map(|b| b.data).unwrap_or_else(grey)
}

/// Is this one of the 3D sprites that Director draws last, straight on the screen?
pub fn on_top(player: &DirPlayer, member_ref: &CastMemberRef) -> bool {
    player.movie.cast_manager.find_member_by_ref(member_ref)
        .is_some_and(|m| matches!(&m.member_type, CastMemberType::Shockwave3d(w) if w.info.direct_to_stage))
}
