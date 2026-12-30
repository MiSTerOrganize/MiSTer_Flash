//! From upstream's webgl2/mod.rs: what a 3D member needs before it is drawn.
use log::debug;
use crate::player::{cast_lib::CastMemberRef, cast_member::CastMemberType, symbols::symbol::Symbol, DirPlayer};

pub fn ready(player: &mut DirPlayer, member_ref: &CastMemberRef, scene3d: &mut super::scene3d::Scene3dRenderer) {
        // Resolve 1x1 placeholder textures in W3D scenes from cast member bitmaps.
        // IFX stores 1x1 white placeholders for textures that should be loaded from cast members.
        {
            // Step 1: Collect placeholder names (immutable borrow of scene)
            let placeholder_names: Vec<Symbol> = {
                let member = player.movie.cast_manager.find_member_by_ref(member_ref);
                member.and_then(|m| m.member_type.as_shockwave3d())
                    .and_then(|w3d| w3d.parsed_scene.as_ref())
                    .map(|scene| {
                        scene.texture_images.iter()
                            .filter(|(_, data)| data.len() == 12 && data[..8] == [1,0,0,0, 1,0,0,0])
                            .map(|(name, _)| name.clone())
                            .collect()
                    })
                    .unwrap_or_default()
            };
            // Step 2: Resolve each placeholder from cast member bitmaps
            if !placeholder_names.is_empty() {
                static PH_LOG: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
                let ph_log = !PH_LOG.swap(true, std::sync::atomic::Ordering::Relaxed);
                if ph_log {
                    debug!(
                        "[W3D-PH] {} placeholders to resolve", placeholder_names.len()
                    );
                }
                let mut resolved: Vec<(Symbol, Vec<u8>)> = Vec::new();
                let palettes = player.movie.cast_manager.palettes();
                for tex_name in &placeholder_names {
                    let tex_name_str = tex_name.to_string();
                    let found_ref = player.movie.cast_manager.find_member_ref_by_name(&tex_name_str);
                    if ph_log && tex_name.as_str().contains("panel") {
                        let status = match &found_ref {
                            Some(r) => {
                                let m = player.movie.cast_manager.find_member_by_ref(r);
                                match m {
                                    Some(m) => {
                                        let bmp_size = match &m.member_type {
                                            CastMemberType::Bitmap(bm) => {
                                                player.bitmap_manager.get_bitmap(bm.image_ref)
                                                    .map(|b| format!("{}x{}", b.width, b.height))
                                                    .unwrap_or("no_bmp".into())
                                            }
                                            _ => format!("type={}", m.member_type.type_string()),
                                        };
                                        format!("found {}:{} '{}' {}", r.cast_lib, r.cast_member, m.name, bmp_size)
                                    }
                                    None => "ref_but_no_member".into(),
                                }
                            }
                            None => "NOT_FOUND".into(),
                        };
                        debug!("[W3D-PH] '{}' -> {}", tex_name, status);
                    }
                    if let Some(src_ref) = found_ref {
                        if let Some(src_member) = player.movie.cast_manager.find_member_by_ref(&src_ref) {
                            if let CastMemberType::Bitmap(bmp_member) = &src_member.member_type {
                                if let Some(bmp) = player.bitmap_manager.get_bitmap(bmp_member.image_ref) {
                                    if bmp.width > 1 || bmp.height > 1 {
                                        let w = bmp.width;
                                        let h = bmp.height;
                                        let mut rgba = vec![0u8; (w as usize) * (h as usize) * 4];
                                        for y in 0..h as usize {
                                            for x in 0..w as usize {
                                                let (r, g, b, a) = bmp.get_pixel_color_with_alpha(&palettes, x as u16, y as u16);
                                                let idx = (y * w as usize + x) * 4;
                                                rgba[idx] = r;
                                                rgba[idx + 1] = g;
                                                rgba[idx + 2] = b;
                                                rgba[idx + 3] = a;
                                            }
                                        }
                                        let mut tex_data = Vec::with_capacity(8 + rgba.len());
                                        tex_data.extend_from_slice(&(w as u32).to_le_bytes());
                                        tex_data.extend_from_slice(&(h as u32).to_le_bytes());
                                        tex_data.extend_from_slice(&rgba);
                                        resolved.push((tex_name.clone(), tex_data));
                                    }
                                }
                            }
                        }
                    }
                }
                // Step 3: Insert resolved textures into scene (mutable borrow)
                if !resolved.is_empty() {
                    if let Some(member) = player.movie.cast_manager.find_mut_member_by_ref(member_ref) {
                        if let Some(w3d) = member.member_type.as_shockwave3d_mut() {
                            if let Some(scene) = w3d.scene_mut() {
                                for (name, data) in resolved {
                                    scene.put_texture(name, data);
                                    scene.texture_content_version += 1;
                                }
                            }
                        }
                    }
                }
            }
        }

        // Auto-advance: when a non-looping motion ends, play next queued motion
        if scene3d.motion_ended {
            if let Some(member) = player.movie.cast_manager.find_mut_member_by_ref(member_ref) {
                if let Some(w3d) = member.member_type.as_shockwave3d_mut() {
                    if !w3d.runtime_state.motion_queue.is_empty() {
                        let next = w3d.runtime_state.motion_queue.remove(0);
                        w3d.runtime_state.current_motion = Some(next.name);
                        w3d.runtime_state.animation_loop = next.looped;
                        w3d.runtime_state.animation_start_time = next.start_time;
                        w3d.runtime_state.animation_end_time = next.end_time;
                        w3d.runtime_state.animation_scale = next.scale;
                        w3d.runtime_state.animation_time = if next.offset >= 0.0 { next.offset } else { 0.0 };
                        w3d.runtime_state.animation_playing = true;
                        w3d.runtime_state.motion_ended = false;
                        scene3d.motion_ended = false;
                    }
                }
            }
        }

        // Auto-start animation for Shockwave3D members with animationEnabled
        // This triggers when the sprite first appears on stage during playback.
        if let Some(member) = player.movie.cast_manager.find_mut_member_by_ref(member_ref) {
            if let Some(w3d) = member.member_type.as_shockwave3d_mut() {
                if w3d.info.animation_enabled {
                    let first_motion = w3d.parsed_scene.as_ref()
                        .and_then(|s| s.motions.first()).map(|m| m.name.clone());
                    let loops = w3d.info.loops;
                    if let Some(motion_name) = first_motion {
                        // Per-MODEL auto-play: seed the first motion into EACH skinned
                        // model's own bonesPlayer entry. The dino animates only via
                        // auto-play (its behavior never calls play()/rootLock), so its
                        // pause()/resume() buttons must act on the SAME per-model state
                        // the renderer reads — otherwise they hit a bare stub whose sync
                        // clobbered the legacy clock (pause restarted, play froze).
                        let skinned: Vec<String> = w3d.parsed_scene.as_ref().map(|s| {
                            s.nodes.iter()
                                .filter(|n| n.node_type == crate::director::chunks::w3d::types::W3dNodeType::Model)
                                .filter(|n| {
                                    let key = if !n.model_resource_name.as_str().is_empty() {
                                        n.model_resource_name
                                    } else { n.resource_name };
                                    s.skeletons.iter().any(|sk| sk.name == key && sk.bones.len() > 1)
                                })
                                .map(|n| n.name.to_string())
                                .collect()
                        }).unwrap_or_default();
                        let any_skinned = !skinned.is_empty();
                        for model in &skinned {
                            let bp = w3d.runtime_state.bones_player_mut(Symbol::from_str(model));
                            if bp.current_motion.is_none() && !bp.animation_playing {
                                bp.current_motion = Some(Symbol::from_str(&motion_name.clone().to_string()));
                                bp.animation_playing = true;
                                bp.animation_loop = loops;
                            }
                        }
                        // Legacy member-level auto-play for non-skinned (keyframe) content.
                        if !any_skinned
                            && !w3d.runtime_state.animation_playing
                            && w3d.runtime_state.current_motion.is_none()
                        {
                            w3d.runtime_state.current_motion = Some(motion_name);
                            w3d.runtime_state.animation_playing = true;
                            w3d.runtime_state.animation_loop = loops;
                        }
                    }
                }
            }
        }
}
