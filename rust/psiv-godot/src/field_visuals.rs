//! Per-frame field presentation coordination: CRAM/backdrop/window-line sync,
//! map load diagnostics, per-simulation observation handoff, and `FieldCanvas`
//! upload orchestration.

use godot::prelude::*;

use super::window_palette::{WINDOW_LINE_ROM, WindowFamily, WindowLine, WindowNode, unlit_line};
use super::{Field, Session};

/// The one material per CRAM line that the native windows draw their art
/// through (`window_palette`), and `debug_window_line`'s words for each
/// line, if any.
#[derive(Default)]
pub(crate) struct WindowLineState {
    materials: [Option<Gd<godot::classes::ShaderMaterial>>; 4],
    debug_live: [Option<[u16; 16]>; 4],
}

#[godot_api(secondary)]
impl Field {
    /// Evaluation only (`PSIV_DEBUG_ROUTE=1`): draws the window art on CRAM
    /// `line` in `words` (sixteen CRAM words) instead of the live CRAM's, or
    /// in the live CRAM's again when `words` is empty. Nothing else reads
    /// it: the runtime's CRAM, the map, the sprites and the windows on other
    /// lines keep their words. False when refused.
    #[func]
    fn debug_window_line(&mut self, line: i32, words: PackedInt32Array) -> bool {
        self.window_line_probe(line, words.as_slice())
    }
}

impl Field {
    /// Restores field planes and reports any runtime map-effect diagnostics on
    /// map entry, refresh, scene reload, or hot-reload. Actual map picture,
    /// belt and sprite decoding lives in `psiv_frame::field::FieldCanvas`.
    pub(crate) fn prepare_field_map(&mut self) {
        self.sync_leader_char();
        self.presentation.visuals.restore_field_planes();
        let Some(runtime) = self.session.as_ref().map(Session::runtime) else {
            return;
        };
        let id = runtime.map_id().0;
        let fx = runtime.map_effects();
        for skipped in &runtime.map_updates().unsupported {
            godot_warn!(
                "map {id:#05x}: update {:#04x} requires {} (#41)",
                skipped.index,
                skipped.missing
            );
        }
        if fx.unresolved_layout_writes > 0 {
            godot_warn!(
                "map {id:#05x}: {} layout write(s) active but unresolved - collision/visual patch pending pack support",
                fx.unresolved_layout_writes
            );
        }
        if fx.undecoded_entries > 0 {
            godot_print!(
                "map {id:#05x}: {} undecoded effect entr(ies) - possibly incompletely patched",
                fx.undecoded_entries
            );
        }
        if fx.variant.is_some() {
            godot_print!("map {id:#05x}: layout variant active");
        }
    }

    /// Per-simulation observation: samples party/NPC poses and latches
    /// rewritten NPC playback start ticks once per simulation step.
    pub(super) fn sample_field(&mut self, input: Option<psiv_core::Input>) {
        if let Some(session) = self.session.as_ref() {
            self.animation.sample_with_scene(
                session,
                input,
                &mut self.presentation.visuals,
                &self.temporary_sheets,
            );
        }
    }

    /// Syncs CRAM, camera, `FieldCanvas` upload, letterbox and transitions for
    /// the current simulation step.
    pub(super) fn sync_visuals(&mut self) {
        self.sync_cram();
        self.sync_leader_char();
        if let Some(layer) = self.cutscene_layer.as_mut() {
            let credits = self
                .session
                .as_ref()
                .and_then(|session| session.runtime().ending_credits());
            layer.bind_mut().sync_credits(credits);
        }
        let Some(camera_position) = self.runtime().map(|rt| rt.camera().position()) else {
            return;
        };
        let center = self.presentation_camera_center_for(camera_position);
        if let Some(camera) = self.camera.as_mut() {
            camera.set_position(center);
        }
        self.render_field_canvas_step();
        self.place_letterbox();
        self.sync_transition();
    }

    /// Copies the runtime's CRAM model into the shared live palette
    /// (`cram_art`) for scene panels/opening/credits, window line shaders, and
    /// the VDP backdrop clear colour. `FieldCanvas` reads `Runtime::cram`
    /// directly when compositing the field surface.
    fn sync_cram(&mut self) {
        let Some(runtime) = self.session.as_ref().map(Session::runtime) else {
            return;
        };
        let view = runtime.cram();
        let (live, words, revision) = (view.live, view.words, view.revision);
        let changed = self.cram.borrow_mut().update(live, &words, revision);
        if changed {
            if let Some(layer) = self.cutscene_layer.as_mut() {
                layer.bind_mut().palette_changed();
            }
            // The VDP's backdrop is CRAM word 0 (register 7 `$8700`: palette
            // 0, colour 0, `ps4.asm:86053`): it shows wherever no plane or
            // sprite pixel does, so a tone or a fade reaches it too. With no
            // live palette it stays the project's black.
            let [r, g, b] = if live {
                psiv_data::color::cram_rgb(words[0])
            } else {
                [0, 0, 0]
            };
            godot::classes::RenderingServer::singleton()
                .set_default_clear_color(Color::from_rgba8(r, g, b, 255));
            self.apply_window_line();
        }
    }

    /// Gives every native window node ([`WindowFamily::nodes`]) the
    /// material of the CRAM line its art is drawn on, one per line. Run once
    /// the window nodes exist.
    pub(super) fn attach_window_line(&mut self) {
        for family in WindowFamily::ALL {
            for &node in family.nodes() {
                let material = self.window_line.materials[node.line()]
                    .get_or_insert_with(crate::cram_art::window_line_material)
                    .clone();
                match node {
                    WindowNode::Dialogue => {
                        if let Some(dialogue) = self.dialogue.as_mut() {
                            dialogue.set_material(&material);
                        }
                    }
                    WindowNode::Camp => {
                        if let Some(camp) = self.camp_menu.as_mut() {
                            camp.set_material(&material);
                        }
                    }
                    WindowNode::Shop => {
                        if let Some(shop) = self.shop.as_mut() {
                            shop.set_material(&material);
                        }
                    }
                    WindowNode::JobBoard | WindowNode::JobDone | WindowNode::JobClosed => {
                        if let Some(board) = self.job_board.as_mut() {
                            board.bind_mut().layer(node).set_material(&material);
                        }
                    }
                    WindowNode::Destination => {
                        if let Some(screen) = self.destination.as_mut() {
                            screen.bind_mut().windows().set_material(&material);
                        }
                    }
                    WindowNode::WorldMap => {
                        if let Some(screen) = self.world_map.as_mut() {
                            screen.bind_mut().windows().set_material(&material);
                        }
                    }
                }
            }
        }
        self.apply_window_line();
    }

    /// Points each line's window material at that line of the shared CRAM:
    /// the art's `Pal_Init_Line_3` words and the live ones, or, while no
    /// live palette is known, the baked words on line 2 and the guild's
    /// colours on lines 1 and 3 ([`WindowLine::new`], [`unlit_line`]).
    pub(super) fn apply_window_line(&mut self) {
        let Some(runtime) = self.session.as_ref().map(Session::runtime) else {
            return;
        };
        let data = runtime.data();
        let baked = data.scene_palettes().words(WINDOW_LINE_ROM).unwrap_or(&[]);
        let cram = self.cram.borrow();
        for (line, material) in self.window_line.materials.iter_mut().enumerate() {
            let Some(material) = material.as_mut() else {
                continue;
            };
            let unlit = unlit_line(line, data.guild());
            let Some(drawn) = WindowLine::new(line, cram.words(), cram.live(), baked, unlit) else {
                continue;
            };
            let drawn =
                self.window_line.debug_live[line].map_or(drawn, |live| drawn.with_live(live));
            crate::cram_art::set_window_line(material, &drawn);
        }
    }

    /// `debug_window_line`'s body: `words` empty clears `line`'s override.
    fn window_line_probe(&mut self, line: i32, words: &[i32]) -> bool {
        if !crate::debug_config::is_one(crate::debug_config::DebugVar::Route) {
            return false;
        }
        let Some(line) = usize::try_from(line).ok().filter(|&line| line < 4) else {
            godot_error!("debug_window_line: {line} is not a CRAM line");
            return false;
        };
        if self.window_line.materials[line].is_none() {
            godot_error!("debug_window_line: no window draws on line {line}");
            return false;
        }
        self.window_line.debug_live[line] = if words.is_empty() {
            None
        } else {
            let Ok(live) = <[i32; 16]>::try_from(words) else {
                godot_error!("debug_window_line takes sixteen words, not {}", words.len());
                return false;
            };
            let mut drawn = [0u16; 16];
            for (word, &value) in drawn.iter_mut().zip(&live) {
                let Ok(value) = u16::try_from(value) else {
                    godot_error!("debug_window_line: {value} is not a CRAM word");
                    return false;
                };
                *word = value;
            }
            Some(drawn)
        };
        self.apply_window_line();
        true
    }
}
