//! The field's overlays: the transition cover, the cinema letterbox, the
//! map-layer blanking and the window and battle-entry syncs the field frame
//! runs around them. Split from `field_visuals.rs`, which keeps the per-frame
//! sprite pass, so both stay below the repository's one-thousand-line limit.

use godot::classes::ColorRect;
use godot::prelude::*;

use super::retail_surface::SURFACE;
use super::{Field, LETTERBOX_BARS};
use psiv_frame::viewport::MIN_ZOOM;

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

/// Control nodes snap a position and a size separately. Use the same two
/// snapped edges for the mask and its contents, including at a fractional
/// camera position. Where the aperture fills the viewport, round outwards
/// so the last device pixel stays covered even without a frame bar.
pub(crate) fn framed_surface(
    center: Vector2,
    view: Vector2,
    aperture: Vector2,
) -> (Vector2, Vector2) {
    fn edges(center: f32, view: f32, extent: f32) -> (f32, f32) {
        let start = center - extent / 2.0;
        let end = center + extent / 2.0;
        if extent >= view || (view - extent).abs() <= 2.0 * f32::EPSILON * extent {
            (start.floor(), end.ceil())
        } else {
            (start.round(), end.round())
        }
    }
    let (left, right) = edges(center.x, view.x, aperture.x);
    let (top, bottom) = edges(center.y, view.y, aperture.y);
    (
        Vector2::new(left, top),
        Vector2::new(right - left, bottom - top),
    )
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
    let (start, aperture) = framed_surface(center, view, aperture);
    let end = start + aperture;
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
    /// pixels: where the shared `z = 1000` window plane puts itself.
    pub(crate) fn surface_top_left(&self) -> Option<Vector2> {
        let camera = self.camera.as_ref()?;
        Some(camera.get_position() - super::retail_surface::SURFACE / 2.0)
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
        if self.letterbox.is_empty() || !self.presenter.borrow().letterbox() {
            return;
        }
        let Some(camera) = self.camera.as_ref() else {
            return;
        };
        let viewport = self.base().get_viewport_rect().size;
        let view = world_view_size(viewport, camera.get_zoom());
        let center = camera.get_position();
        place_frame_bars(&mut self.letterbox, center, view, SURFACE);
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
        let Some(transition) = self.presenter.borrow().display().transition() else {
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
        let [r, g, b, a] = visual.fill(self.presentation_style());
        let color = Color::from_rgba(r, g, b, a);
        let z = transition.kind().plane().z_index();
        let bounds = [top_left.x, top_left.y, view.x, view.y];
        let rects = visual.geometry.rects_over(bounds, self.wipe_surface());
        for (node, rect) in self.transition_nodes.iter_mut().zip(rects) {
            if let Some([x, y, width, height]) = rect.filter(|_| visual.level != 0) {
                node.set_color(color);
                node.set_z_index(z);
                node.set_position(Vector2::new(x, y));
                node.set_size(Vector2::new(width, height));
                node.set_visible(true);
            } else {
                node.set_visible(false);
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
    fn display_fills_and_frame_bars_meet_at_both_snapped_edges() {
        let full = Vector2::new(1280.0, 800.0) / 3.0;
        let retail = Vector2::new(320.0, 224.0);
        for (view, aperture) in [
            (full, retail),
            (full, Vector2::new(full.x, retail.y)),
            (full, Vector2::new(391.625, retail.y)),
            (retail, retail),
            (Vector2::new(480.0, 224.0), Vector2::new(368.0, 224.0)),
        ] {
            for offset in [-0.75, -0.5, 0.0, 0.25, 0.5, 0.875] {
                let center = Vector2::new(160.0 + offset, 112.0 - offset);
                let (start, size) = framed_surface(center, view, aperture);
                let end = start + size;
                let [(top, t), (bottom, _), (left, l), (right, _)] =
                    frame_bars(center, view, aperture);
                assert_eq!(start.round(), start);
                assert_eq!(size.round(), size);
                assert_eq!(top.y.round() + t.y, start.y);
                assert_eq!(left.x.round() + l.x, start.x);
                assert_eq!(bottom.y.round(), end.y);
                assert_eq!(right.x.round(), end.x);
                for (width, visible, lo, hi, c) in [
                    (aperture.x, view.x, start.x, end.x, center.x),
                    (aperture.y, view.y, start.y, end.y, center.y),
                ] {
                    if width == visible {
                        assert!(lo <= c - visible / 2.0 && hi >= c + visible / 2.0);
                    } else {
                        assert_eq!(
                            (lo, hi),
                            ((c - width / 2.0).round(), (c + width / 2.0).round())
                        );
                    }
                }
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
            let mut cover = psiv_frame::transitions::Transition::new(
                psiv_frame::transitions::TransitionKind::GameStart,
            );
            cover.tick();
            let origin = centre - view / 2.0;
            let [top, bottom, left, right] = cover
                .visual()
                .unwrap()
                .geometry
                .rects_over([origin.x, origin.y, view.x, view.y], [320.0, 224.0])
                .map(Option::unwrap);
            let outer = [top[0], top[1], top[2], bottom[1] + bottom[3] - top[1]];
            assert_eq!(outer, expected);
            assert_eq!([left[0] + left[2], right[0]], [172., 212.]);
            assert_eq!([top[1] + top[3], bottom[1]], [130., 158.]);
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
