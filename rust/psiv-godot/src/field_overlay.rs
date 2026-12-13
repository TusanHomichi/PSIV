//! The field's overlays: the transition cover, the cinema letterbox, the
//! map-layer blanking and the window and battle-entry syncs the field frame
//! runs around them. Split from `field_visuals.rs`, which keeps the per-frame
//! sprite pass, so both stay below the repository's one-thousand-line limit.

use godot::classes::ColorRect;
use godot::prelude::*;
use psiv_frame::transitions::{
    PALETTE_LEVELS, Transition, TransitionColor, TransitionGeometry, TransitionKind,
    after_palette_fade_in,
};

use super::battle::{BATTLE_FRAME_HEIGHT, BATTLE_FRAME_WIDTH};
use super::{Field, LETTERBOX_BARS};

/// The transition overlay: four rects, made on the first transition.
pub(crate) const TRANSITION_RECTS: usize = psiv_frame::transitions::WIPE_RECTS;

/// Converts a viewport pixel size into world-space dimensions by dividing
/// component-wise by camera zoom (preserving anisotropic aspect modes like
/// `Retail4x3` and `Stretch`).
pub(crate) fn world_view_size(viewport: Vector2, zoom: Vector2) -> Vector2 {
    Vector2::new(viewport.x / zoom.x.max(0.01), viewport.y / zoom.y.max(0.01))
}

impl Field {
    /// Starts one retail-timed transition. The caller owns the semantic
    /// trigger. The field ticks the shared cover at the start of each step.
    pub(super) fn start_transition(&mut self, kind: TransitionKind) {
        self.show_transition(Transition::new(kind));
    }

    /// The runtime supplies the length of a teleport or cutscene reload.
    pub(super) fn start_reload_fade_in(&mut self, frames: u16) {
        self.show_transition(Transition::reload_fade_in(frames));
    }

    fn show_transition(&mut self, transition: Transition) {
        self.transition = Some(transition);
        self.ensure_transition_nodes();
        self.sync_transition();
    }

    /// The top-left of the retail surface the camera centres, in world
    /// pixels: where the modal screens (camp, shop, job board, destination,
    /// world map) put themselves.
    pub(crate) fn surface_top_left(&self) -> Option<Vector2> {
        let camera = self.camera.as_ref()?;
        Some(camera.get_position() - super::retail_surface::SURFACE / 2.0)
    }

    /// Whether the runtime's CRAM is the cartridge's, so its fades draw
    /// themselves ([`psiv_runtime::CramView::live`]).
    pub(super) fn cram_live(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(|session| session.runtime().cram().live)
    }

    /// A cutscene (event `$8000` and up) starts. `FieldRoutine_Cutscene`
    /// fades nothing itself (`ps4.asm:120738-120758`): the scene's own
    /// `InitVRAMAndCRAM` does, on the CRAM when it is live (#637). Off a
    /// palette that is not live the shell's cover stands in for it.
    pub(super) fn start_cutscene_cover(&mut self) {
        if !self.cram_live() {
            self.start_transition(TransitionKind::SceneStart);
        }
    }

    /// A scene's `Pal_FadeIn` on a live CRAM draws its own reveal from black,
    /// so whatever cover is up ends now, as the shell's own fade-in used to
    /// replace it.
    pub(super) fn palette_fade_in_ends_cover(&mut self) {
        self.transition = None;
        self.sync_transition();
    }

    /// A runtime-owned palette fade-in starts: a cover it replaces ends now
    /// ([`after_palette_fade_in`]).
    pub(super) fn palette_fade_in_takes_over(&mut self) {
        self.transition = after_palette_fade_in(self.transition);
        self.sync_transition();
    }

    /// Hands the window this frame's runtime view. The runtime owns the
    /// window's state; the node owns its pixels.
    pub(super) fn sync_dialogue_view(&mut self) {
        // The field's visibility mask still applies when its window keeps a
        // page. Syncing that page must not reopen a node the battle hid.
        let view = if self.battle_field_visibility.is_some() {
            None
        } else {
            self.runtime().and_then(|rt| rt.dialogue_view())
        };
        if let Some(window) = self.dialogue.as_mut() {
            window.bind_mut().set_view(view);
        }
    }

    /// Draw the runtime's loaded stage, or its band and uniform hold before setup.
    /// A loaded stage replaces the cover and retains its own stepped palette.
    pub(super) fn sync_battle_entry_screen(&mut self) {
        if let Some(view) = self
            .runtime()
            .and_then(psiv_runtime::Runtime::battle_load_view)
        {
            self.present_battle_load(view);
            self.transition = None;
            self.sync_transition();
            return;
        }
        let screen = self
            .runtime()
            .and_then(psiv_runtime::Runtime::battle_entry_screen);
        if let Some(word) = screen {
            self.start_transition(TransitionKind::Screen(word));
        } else if let Some(band) = self
            .runtime()
            .and_then(psiv_runtime::Runtime::event_battle_entry_band)
        {
            self.start_transition(TransitionKind::Band(band));
        }
    }

    /// Advances transitions even while the battle presentation owns the
    /// normal runtime tick.
    pub(super) fn tick_transition(&mut self) {
        let finished = self
            .transition
            .as_mut()
            .is_some_and(|transition| transition.tick());
        if finished {
            self.transition = None;
        }
        self.sync_transition();
    }

    /// Cinema mode: letterbox bars over the world, under the dialogue box.
    pub(super) fn set_letterbox(&mut self, on: bool) {
        if on && self.letterbox.is_empty() {
            for _ in 0..LETTERBOX_BARS {
                let mut bar = godot::classes::ColorRect::new_alloc();
                bar.set_color(Color::from_rgb(0.0, 0.0, 0.0));
                bar.set_z_index(500);
                self.base_mut().add_child(&bar);
                self.letterbox.push(bar);
            }
        }
        for bar in &mut self.letterbox {
            bar.set_visible(on);
        }
    }

    /// Keeps the bars glued to the camera view and masks everything outside
    /// the authentic 320x224 frame. At the existing 3x camera zoom this is a
    /// lossless 960x672 presentation inside the 1280x800 wide viewport.
    pub(super) fn place_letterbox(&mut self) {
        if self.letterbox.is_empty() || !self.letterbox[0].is_visible() {
            return;
        }
        let Some(camera) = self.camera.as_ref() else {
            return;
        };
        let viewport = self.base().get_viewport_rect().size;
        let view = world_view_size(viewport, camera.get_zoom());
        let center = camera.get_position();
        let top_left = center - view / 2.0;
        let frame_top_left =
            center - Vector2::new(BATTLE_FRAME_WIDTH / 2.0, BATTLE_FRAME_HEIGHT / 2.0);
        let frame_bottom_right =
            center + Vector2::new(BATTLE_FRAME_WIDTH / 2.0, BATTLE_FRAME_HEIGHT / 2.0);
        // The camera centre is fractional, so a bar that starts exactly at
        // the view edge can rasterize a sub-pixel short and leak a one-pixel
        // strip of world along the screen border. Overdraw every outward
        // edge by a couple of world pixels; the frame-facing edges stay
        // exact.
        const BLEED: f32 = 2.0;
        let sizes = [
            (
                top_left - Vector2::new(BLEED, BLEED),
                Vector2::new(
                    view.x + 2.0 * BLEED,
                    (frame_top_left.y - top_left.y).max(0.0) + BLEED,
                ),
            ),
            (
                Vector2::new(top_left.x - BLEED, frame_bottom_right.y),
                Vector2::new(
                    view.x + 2.0 * BLEED,
                    (top_left.y + view.y - frame_bottom_right.y).max(0.0) + BLEED,
                ),
            ),
            (
                Vector2::new(top_left.x - BLEED, frame_top_left.y),
                Vector2::new(
                    (frame_top_left.x - top_left.x).max(0.0) + BLEED,
                    BATTLE_FRAME_HEIGHT,
                ),
            ),
            (
                Vector2::new(frame_bottom_right.x, frame_top_left.y),
                Vector2::new(
                    (top_left.x + view.x - frame_bottom_right.x).max(0.0) + BLEED,
                    BATTLE_FRAME_HEIGHT,
                ),
            ),
        ];
        for (bar, (pos, size)) in self.letterbox.iter_mut().zip(sizes) {
            bar.set_position(pos);
            bar.set_size(size);
        }
    }

    /// `InitVramAndCram` blanks the tile planes on hardware; the shell
    /// mirrors that by hiding the map layers until a scene map redraw
    /// (`load_map_visuals`) restores them. The overlay's restore stays with
    /// `load_map_visuals`, which knows whether the map has one.
    pub(super) fn set_field_map_visible(&mut self, visible: bool) {
        if let Some(sprite) = self.map_sprite.as_mut() {
            sprite.set_visible(visible);
        }
        if !visible && let Some(sprite) = self.overlay_sprite.as_mut() {
            sprite.set_visible(false);
        }
    }

    fn ensure_transition_nodes(&mut self) {
        if !self.transition_nodes.is_empty() {
            return;
        }
        for _ in 0..TRANSITION_RECTS {
            let mut node = ColorRect::new_alloc();
            node.set_visible(false);
            self.base_mut().add_child(&node);
            self.transition_nodes.push(node);
        }
    }

    pub(super) fn sync_transition(&mut self) {
        let Some(transition) = self.transition else {
            for node in &mut self.transition_nodes {
                node.set_visible(false);
            }
            return;
        };
        let Some(visual) = transition.visual() else {
            for node in &mut self.transition_nodes {
                node.set_visible(false);
            }
            return;
        };
        let Some((top_left, view)) = self.transition_view() else {
            return;
        };
        let alpha = f32::from(visual.level) / f32::from(PALETTE_LEVELS);
        let color = match visual.color {
            TransitionColor::Black => Color::from_rgba(0.0, 0.0, 0.0, alpha),
            TransitionColor::Cram(word) => {
                let rgb = psiv_data::color::cram_rgb(word);
                super::transitions::cram_transition_color(
                    rgb,
                    self.settings_store.settings().graphics.reduce_flashes,
                    self.settings_store.is_verification_neutral(),
                )
            }
        };
        let z = super::transitions::z_index(transition.kind());
        for node in &mut self.transition_nodes {
            node.set_color(color);
            node.set_z_index(z);
            node.set_visible(false);
        }
        if alpha <= 0.0 {
            return;
        }

        match visual.geometry {
            TransitionGeometry::Full => {
                let node = &mut self.transition_nodes[0];
                node.set_position(top_left);
                node.set_size(view);
                node.set_visible(true);
            }
            TransitionGeometry::Band(rect) => {
                let origin = top_left + (view - super::retail_surface::SURFACE) / 2.0;
                let node = &mut self.transition_nodes[0];
                node.set_position(origin + Vector2::new(rect.x as f32, rect.y as f32));
                node.set_size(Vector2::new(rect.width as f32, rect.height as f32));
                node.set_visible(true);
            }
            TransitionGeometry::Wipe(wipe) => {
                let rects = wipe.rects_in([top_left.x, top_left.y, view.x, view.y]);
                for (node, [x, y, width, height]) in self.transition_nodes.iter_mut().zip(rects) {
                    node.set_position(Vector2::new(x, y));
                    node.set_size(Vector2::new(width, height));
                    node.set_visible(true);
                }
            }
        }
    }

    fn transition_view(&self) -> Option<(Vector2, Vector2)> {
        let camera = self.camera.as_ref()?;
        let viewport = self.base().get_viewport_rect().size;
        let view = world_view_size(viewport, camera.get_zoom());
        Some((camera.get_position() - view / 2.0, view))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn world_view_size_divides_anisotropic_zoom_component_wise() {
        // Stretch on 1920x1080: zoom = (6.0, 4.8214283). Scalar x-zoom division
        // erroneously returned 1080 / 6 = 180.0 instead of 224.0.
        let stretch = world_view_size(Vector2::new(1920.0, 1080.0), Vector2::new(6.0, 4.821_428_3));
        assert!((stretch.x - 320.0).abs() < 1e-3, "got {}", stretch.x);
        assert!((stretch.y - 224.0).abs() < 1e-3, "got {}", stretch.y);

        // Retail 4:3 at 3x vertical integer scale: zoom = (2.8, 3.0).
        let retail = world_view_size(Vector2::new(1280.0, 800.0), Vector2::new(2.8, 3.0));
        assert!((retail.x - (1280.0 / 2.8)).abs() < 1e-3);
        assert!((retail.y - (800.0 / 3.0)).abs() < 1e-3);

        // Zero or negative zoom clamps safely to 0.01 per axis.
        let clamped = world_view_size(Vector2::new(320.0, 224.0), Vector2::new(0.0, -2.0));
        assert!((clamped.x - 32_000.0).abs() < 1e-2);
        assert!((clamped.y - 22_400.0).abs() < 1e-2);
    }
}
