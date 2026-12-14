//! The field's overlays: the transition cover, the cinema letterbox, the
//! map-layer blanking and the window and battle-entry syncs the field frame
//! runs around them. Split from `field_visuals.rs`, which keeps the per-frame
//! sprite pass, so both stay below the repository's one-thousand-line limit.

use godot::classes::ColorRect;
use godot::prelude::*;
use psiv_frame::transitions::{TransitionColor, TransitionGeometry};

use super::battle::{BATTLE_FRAME_HEIGHT, BATTLE_FRAME_WIDTH};
use super::viewport::MIN_ZOOM;
use super::{Field, LETTERBOX_BARS};

/// The transition overlay: four rects, made on the first transition.
pub(crate) const TRANSITION_RECTS: usize = psiv_frame::transitions::WIPE_RECTS;

/// Converts a viewport pixel size into world-space dimensions by dividing
/// component-wise by camera zoom (preserving anisotropic aspect modes like
/// `Retail4x3` and `Stretch`).
pub(crate) fn world_view_size(viewport: Vector2, zoom: Vector2) -> Vector2 {
    Vector2::new(
        viewport.x / zoom.x.max(MIN_ZOOM),
        viewport.y / zoom.y.max(MIN_ZOOM),
    )
}

/// Control rounds its position and size independently. Extend the outside
/// edges symmetrically to whole world pixels, keeping the aperture centred.
/// At 3x zoom a 1280x800 viewport otherwise loses one device pixel along
/// both the left and the top of the opening.
fn wipe_bounds(origin: Vector2, view: Vector2) -> [f32; 4] {
    let half = view / 2.0;
    let extent = half.ceil();
    let start = origin + half - extent;
    [start.x, start.y, extent.x * 2.0, extent.y * 2.0]
}

/// Keep the inner edges at the camera aperture. Godot snaps a Control's
/// origin before applying its extent, so a fractional top or left margin
/// can hide a device pixel at 3× zoom. Round the bar thickness outwards,
/// then measure its position from the inside edge. Extra coverage stays
/// beyond the viewport during subpixel camera movement.
fn frame_bars(
    center: Vector2,
    view: Vector2,
    aperture: Vector2,
) -> [(Vector2, Vector2); LETTERBOX_BARS] {
    let start = center - aperture / 2.0;
    let end = center + aperture / 2.0;
    let margin = ((view - aperture) / 2.0).ceil();
    let pad = Vector2::new(margin.x.max(0.0), margin.y.max(0.0)) + Vector2::splat(2.0);
    let outer = start - pad;
    let horizontal = Vector2::new(aperture.x + 2.0 * pad.x, pad.y);
    let vertical = Vector2::new(pad.x, aperture.y);
    [
        (outer, horizontal),
        (Vector2::new(outer.x, end.y), horizontal),
        (Vector2::new(outer.x, start.y), vertical),
        (Vector2::new(end.x, start.y), vertical),
    ]
}

pub(crate) fn place_frame_bars(
    bars: &mut [Gd<ColorRect>],
    center: Vector2,
    view: Vector2,
    aperture: Vector2,
) {
    for (bar, (pos, size)) in bars.iter_mut().zip(frame_bars(center, view, aperture)) {
        if !bar.is_visible() {
            bar.set_visible(true);
        }
        if bar.get_position() != pos {
            bar.set_position(pos);
        }
        if bar.get_size() != size {
            bar.set_size(size);
        }
    }
}

impl Field {
    /// The top-left of the retail surface the camera centres, in world
    /// pixels: where the modal screens (camp, shop, job board, destination,
    /// world map) put themselves.
    pub(crate) fn surface_top_left(&self) -> Option<Vector2> {
        let camera = self.camera.as_ref()?;
        Some(camera.get_position() - super::retail_surface::SURFACE / 2.0)
    }

    /// The dialogue and debug entry points can start a scene without
    /// emitting a separate interaction event.
    pub(super) fn start_scene_display(&mut self, event: u16) {
        self.set_letterbox(true);
        let live = self.runtime().is_some_and(|rt| rt.cram().live);
        self.animation.display.scene_start(event, live);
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

    /// Sync the entry band or uniform hold before setup. Once the runtime
    /// produces a loaded stage, clear the cover here so the shared battle
    /// presenter draws its stepped palette.
    pub(super) fn sync_battle_entry_screen(&mut self) {
        if let Some(session) = self.session.as_ref() {
            let _ = self.animation.display.battle_entry(session.runtime());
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
        let aperture = Vector2::new(BATTLE_FRAME_WIDTH, BATTLE_FRAME_HEIGHT);
        place_frame_bars(&mut self.letterbox, center, view, aperture);
    }

    /// `InitVramAndCram`, `ClearPlanes` or a scene picture `DmaPlanes` blanks
    /// the tile planes on hardware; the shell mirrors that in `SceneVisuals`
    /// so `FieldCanvas` omits the map and overlay planes until a map redraw
    /// (`prepare_field_map`) restores them.
    pub(super) fn set_field_map_visible(&mut self, visible: bool) {
        self.presentation.visuals.set_map_blanked(!visible);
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
        let Some(transition) = self.animation.display.transition() else {
            for node in &mut self.transition_nodes {
                node.set_visible(false);
            }
            return;
        };
        self.ensure_transition_nodes();
        let Some(visual) = transition.visual() else {
            for node in &mut self.transition_nodes {
                node.set_visible(false);
            }
            return;
        };
        let Some((top_left, view)) = self.transition_view() else {
            return;
        };
        self.fade.apply(&mut self.transition_nodes[0], visual);
        let color = match visual.color {
            TransitionColor::Black => Color::from_rgb(0.0, 0.0, 0.0),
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
        if visual.level == 0 {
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
                let rects = wipe.rects_over(wipe_bounds(top_left, view), self.wipe_surface());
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
    fn snapped_bars_keep_the_full_aperture_and_cover_the_view_edges() {
        let center = Vector2::new(192.0, 144.0);
        let retail = Vector2::new(320.0, 224.0);
        for (window, zoom, aperture) in [
            (Vector2::new(1280.0, 800.0), Vector2::splat(3.0), retail),
            (Vector2::new(1280.0, 800.0), Vector2::new(2.8, 3.0), retail),
            (Vector2::new(961.0, 679.0), Vector2::splat(3.0), retail),
            (Vector2::new(960.0, 672.0), Vector2::splat(3.0), retail),
            (
                Vector2::new(1920.0, 1080.0),
                Vector2::splat(4.0),
                Vector2::new(368.0, 224.0),
            ),
        ] {
            let view = world_view_size(window, zoom);
            let [(top, t), (bottom, b), (left, l), (right, r)] = frame_bars(center, view, aperture);
            let min = center - aperture / 2.0;
            let max = center + aperture / 2.0;
            assert_eq!(top.y.round() + t.y, min.y);
            assert_eq!(bottom.y.round(), max.y);
            assert_eq!(left.x.round() + l.x, min.x);
            assert_eq!(right.x.round(), max.x);
            let outside = center - view / 2.0;
            let far = center + view / 2.0;
            assert!(top.y <= outside.y && bottom.y + b.y >= far.y);
            assert!(left.x <= outside.x && right.x + r.x >= far.x);
            for (p, size) in [(top, t), (bottom, b)] {
                assert!(p.x <= outside.x && p.x + size.x >= far.x);
            }
            for (p, size) in [(left, l), (right, r)] {
                assert_eq!((p.y, p.y + size.y), (min.y, max.y));
            }
        }
    }

    #[test]
    fn the_game_start_mask_keeps_fractional_view_margins_outside_the_opening() {
        let centre = Vector2::new(192.0, 144.0);
        for (window, expected) in [
            (Vector2::new(1280.0, 800.0), [-22., 10., 428., 268.]),
            (Vector2::new(960.0, 672.0), [32., 32., 320., 224.]),
        ] {
            let view = world_view_size(window, Vector2::splat(3.0));
            assert_eq!(wipe_bounds(centre - view / 2.0, view), expected);
        }
    }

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
