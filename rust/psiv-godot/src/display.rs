//! Place the game's covers and display fills against one camera snapshot.
//! Framing bars and shell controls are independent of these colour layers.

use crate::Field;
use crate::field_overlay::{framed_surface, world_view_size};
use crate::transitions::FadeMaterial;
use godot::classes::ColorRect;
use godot::prelude::*;
use psiv_frame::display::{CoverPlane, DisplayOverlays, PresentationStyle};
use psiv_frame::transitions::{TransitionVisual, WIPE_RECTS};

// Keep a stable slot for every possible rectangle. Only the first cover
// can use the screen-reading material. The two display layers follow it
// in the presenter's order, independently of when each node is created.
const FLASH: usize = WIPE_RECTS;
const SLOTS: usize = WIPE_RECTS + 2;

#[derive(Default)]
pub(super) struct GameOverlays {
    nodes: [Option<Gd<ColorRect>>; SLOTS],
    fade: FadeMaterial,
}

impl GameOverlays {
    pub(super) fn transition_count(&self) -> usize {
        self.nodes[..WIPE_RECTS].iter().flatten().count()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Quad {
    bounds: [f32; 4],
    z: i32,
    color: [f32; 4],
}

#[derive(Default)]
struct Layout {
    quads: [Option<Quad>; SLOTS],
    cover: Option<TransitionVisual>,
}

impl Layout {
    fn new(
        view: Vector2,
        aperture: Vector2,
        transition: Option<(CoverPlane, TransitionVisual)>,
        display: DisplayOverlays,
        style: PresentationStyle,
    ) -> Self {
        let mut layout = Self::default();
        if let Some((plane, visual)) = transition {
            let origin = -view / 2.0;
            let rects = visual.geometry.rects_over(
                [origin.x, origin.y, view.x, view.y],
                [aperture.x, aperture.y],
            );
            let color = visual.fill(style);
            for (slot, bounds) in layout.quads.iter_mut().zip(rects) {
                *slot = bounds.map(|bounds| Quad {
                    bounds,
                    z: plane.z_index(),
                    color,
                });
            }
            layout.cover = Some(visual);
        }
        let (origin, size) = framed_surface(Vector2::ZERO, view, aperture);
        for (slot, (z, color)) in layout.quads[WIPE_RECTS..].iter_mut().zip(display.layers()) {
            *slot = color.map(|color| Quad {
                bounds: [origin.x, origin.y, size.x, size.y],
                z,
                color,
            });
        }
        layout
    }
}

impl Field {
    pub(super) fn poison_flash_node(&self) -> Option<&Gd<ColorRect>> {
        self.game_overlays.nodes[FLASH].as_ref()
    }

    fn overlay_layout(&self) -> Layout {
        let (Some(session), Some(camera)) = (&self.session, &self.camera) else {
            return Layout::default();
        };
        let presenter = self.presenter.borrow();
        let style = self.presentation_style();
        let transition = presenter.visible_transition(session);
        let display = presenter.display_overlays(session, style);
        if transition.is_none() && display == DisplayOverlays::default() {
            return Layout::default();
        }
        let (width, height) = self.presentation_aperture();
        Layout::new(
            world_view_size(self.base().get_viewport_rect().size, camera.get_zoom()),
            Vector2::new(width, height),
            transition,
            display,
            style,
        )
    }

    /// Sync after the viewport picks zoom and camera position. This also
    /// repositions a held cover on a redraw without taking a simulation step.
    pub(super) fn sync_game_overlays(&mut self) {
        let layout = self.overlay_layout();
        for (index, slot) in layout.quads.into_iter().enumerate() {
            let Some(quad) = slot else {
                if let Some(node) = self.game_overlays.nodes[index].as_mut() {
                    node.hide();
                }
                continue;
            };
            let mut node = self.game_overlays.nodes[index].take().unwrap_or_else(|| {
                let node = ColorRect::new_alloc();
                // Match the camera-local mask even at fractional field positions.
                self.camera
                    .as_mut()
                    .expect("overlay layout has a camera")
                    .add_child(&node);
                node
            });
            if index == 0
                && let Some(visual) = layout.cover
            {
                self.game_overlays.fade.apply(&mut node, visual);
            }
            let [x, y, width, height] = quad.bounds;
            let [r, g, b, a] = quad.color;
            node.set_z_index(quad.z);
            node.set_color(Color::from_rgba(r, g, b, a));
            node.set_position(Vector2::new(x, y));
            node.set_size(Vector2::new(width, height));
            node.show();
            self.game_overlays.nodes[index] = Some(node);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use psiv_frame::Rect;
    use psiv_frame::transitions::{
        PALETTE_LEVELS, Transition, TransitionColor, TransitionGeometry, TransitionKind,
    };

    const VIEW: Vector2 = Vector2::new(480.0, 256.0);
    const FIELD: Vector2 = Vector2::new(360.0, 224.0);

    fn plan(plane: CoverPlane, visual: TransitionVisual, display: DisplayOverlays) -> Layout {
        Layout::new(
            VIEW,
            FIELD,
            Some((plane, visual)),
            display,
            PresentationStyle::ReduceFlashes,
        )
    }

    #[test]
    fn wipe_uses_the_wide_field_and_replaces_the_solid_screen() {
        let mut wipe = Transition::new(TransitionKind::GameStart);
        let draw = |transition: Transition| {
            let visual = transition.visual().unwrap();
            let layout = plan(
                transition.kind().plane(),
                visual,
                DisplayOverlays::default(),
            );
            assert_eq!(layout.cover, Some(visual));
            assert!(
                layout
                    .quads
                    .iter()
                    .flatten()
                    .all(|q| { q.z == 600 && q.color == [0.0, 0.0, 0.0, 1.0] })
            );
            layout.quads.map(|q| q.map(|q| q.bounds))
        };
        let full = draw(wipe);
        assert_eq!(full[0], Some([-240.0, -128.0, 480.0, 256.0]));
        assert!(full[1..].iter().all(Option::is_none));
        for _ in 0..2 {
            assert!(!wipe.tick());
        }
        assert_eq!(
            draw(wipe),
            [
                Some([-240.0, -128.0, 480.0, 100.0]),
                Some([-240.0, 28.0, 480.0, 100.0]),
                Some([-240.0, -28.0, 195.0, 56.0]),
                Some([45.0, -28.0, 195.0, 56.0]),
                None,
                None,
            ]
        );
    }

    #[test]
    fn band_uses_retail_rows_while_both_display_fills_follow_the_aperture() {
        let visual = TransitionVisual {
            color: TransitionColor::Cram(0x0eee),
            level: PALETTE_LEVELS,
            geometry: TransitionGeometry::Band(Rect::new(0, 4, 320, 8)),
        };
        let poison_flash = Some([0.4, 0.2, 0.1, 0.5]);
        let layout = plan(
            CoverPlane::AboveWindows,
            visual,
            DisplayOverlays {
                poison_flash,
                display_off: Some([0, 255, 0]),
            },
        );
        let band = layout.quads[0].unwrap();
        assert_eq!(band.bounds, [-160.0, -108.0, 320.0, 8.0]);
        assert_eq!(band.z, 1100);
        assert_eq!(band.color, visual.fill(PresentationStyle::ReduceFlashes));
        assert!(band.color[3] < 1.0);
        assert!(layout.quads[1..WIPE_RECTS].iter().all(Option::is_none));
        let flash = layout.quads[FLASH].unwrap();
        let blank = layout.quads[FLASH + 1].unwrap();
        assert_eq!(flash.bounds, [-180.0, -112.0, 360.0, 224.0]);
        assert_eq!(blank.bounds, flash.bounds);
        assert_eq!((flash.z, blank.z), (1001, 1002));
        assert_eq!(Some(flash.color), poison_flash);
        assert_eq!(blank.color, [0.0, 1.0, 0.0, 1.0]);
    }

    #[test]
    fn partial_black_keeps_its_transfer_and_an_empty_frame_hides_all_slots() {
        let visual = TransitionVisual {
            color: TransitionColor::Black,
            level: 2,
            geometry: TransitionGeometry::Full,
        };
        let layout = plan(CoverPlane::Field, visual, DisplayOverlays::default());
        assert_eq!(layout.quads[0].unwrap().z, 25);
        assert!(
            layout
                .cover
                .and_then(TransitionVisual::black_ramp)
                .is_some()
        );
        assert!(layout.quads[1..].iter().all(Option::is_none));
        let empty = Layout::new(
            VIEW,
            FIELD,
            None,
            DisplayOverlays::default(),
            PresentationStyle::Retail,
        );
        assert!(empty.quads.iter().all(Option::is_none));
        assert!(empty.cover.is_none());
    }
}
