//! `CoverPlane::AboveWindows` (`z_index = 1100`) reconciliation and
//! composition for [`super::Renderer::render_field`].
//!
//! `FieldRoutine_Battle` (`ps4.asm:117926`) and `RunEventBattle` (`ps4.asm:120803`)
//! enter battle through `loc_58498` (`ps4.asm:117966`) before
//! `GameMode_LoadBattle` (`ps4.asm:9911`). The entry transition draws an
//! opaque CRAM-coloured band or uniform full screen above field
//! windows (`z_index = 1000`, including retained dialogue/portraits) and above
//! the disabled-display backdrop (`DISPLAY_OFF_Z = 1001`). Once
//! `battle_load_view()` becomes active, the loaded stage takes over through
//! [`super::Renderer::render_battle`].

use psiv_runtime::Runtime;

use crate::display::CoverPlane;
use crate::frame::Frame;
use crate::transitions::{Transition, TransitionKind, TransitionVisual};

use super::Unsupported;

/// Expected pre-load `CoverPlane::AboveWindows` transition kind for `runtime`,
/// matching [`crate::display::FieldDisplay::battle_entry`]'s precedence:
/// uniform entry screen first, then expanding event-battle band.
pub(super) fn expected_kind(runtime: &Runtime) -> Option<TransitionKind> {
    if runtime.battle_load_view().is_some() {
        return None;
    }
    if let Some(word) = runtime.battle_entry_screen() {
        Some(TransitionKind::Screen(word))
    } else {
        runtime.event_battle_entry_band().map(TransitionKind::Band)
    }
}

fn overlay_label(kind: TransitionKind) -> &'static str {
    match kind {
        TransitionKind::Screen(_) => "a battle's entry screen",
        TransitionKind::Band(_) => "a battle's entry band",
        _ => "a battle entry cover",
    }
}

/// Reconciles the observed [`crate::display::FieldDisplay`] transition against
/// `runtime`.
///
/// - Refuses loaded battle frames (`battle_load_view().is_some()`), which
///   belong to [`super::Renderer::render_battle`].
/// - When `runtime` has a pre-load `Screen` or `Band`, requires `cover` to
///   hold that exact active (non-expired) `CoverPlane::AboveWindows`
///   transition; missing, expired, or mismatched observation history is
///   refused rather than synthesized from the snapshot.
/// - When `runtime` has no pre-load `AboveWindows` cover, refuses any stale
///   `CoverPlane::AboveWindows` transition left on `FieldDisplay`.
pub(super) fn resolve(
    runtime: &Runtime,
    cover: Option<Transition>,
) -> Result<Option<TransitionVisual>, Unsupported> {
    if runtime.battle_load_view().is_some() {
        return Err(Unsupported::Overlay("a battle's entry screen"));
    }
    match (expected_kind(runtime), cover) {
        (Some(expected), Some(actual)) if actual.kind() == expected => actual
            .visual()
            .map(Some)
            .ok_or_else(|| Unsupported::Overlay(overlay_label(expected))),
        (Some(expected), _) => Err(Unsupported::Overlay(overlay_label(expected))),
        (None, Some(actual)) if actual.kind().plane() == CoverPlane::AboveWindows => {
            Err(Unsupported::Overlay("a battle entry cover"))
        }
        (None, _) => Ok(None),
    }
}

/// Draws `visual` (if present) on top of `frame` at `CoverPlane::AboveWindows`
/// (`z_index = 1100`), above windows (`z = 1000`) and `display_off`
/// (`z = 1001`).
pub(super) fn apply(frame: Frame, visual: Option<TransitionVisual>) -> Frame {
    apply_with_style(frame, visual, crate::display::PresentationStyle::Retail)
}

/// Draws `visual` (if present) on top of `frame` at `CoverPlane::AboveWindows`
/// (`z_index = 1100`) under render-time `style`.
pub(super) fn apply_with_style(
    mut frame: Frame,
    visual: Option<TransitionVisual>,
    style: crate::display::PresentationStyle,
) -> Frame {
    if let Some(visual) = visual {
        visual.draw_with_style(&mut frame, style);
    }
    frame
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::{Coverage, HEIGHT, Rect, WIDTH};
    use psiv_data::color::cram_rgb;
    use psiv_runtime::EventBattleBand;

    #[test]
    fn full_screen_opacity_predicate_distinguishes_screen_band_and_partial_covers() {
        let screen = Transition::new(TransitionKind::Screen(0x0EEE))
            .visual()
            .unwrap();
        assert!(screen.is_opaque_full_screen());

        let full_band = Transition::new(TransitionKind::Band(EventBattleBand {
            top: 0,
            bottom: HEIGHT as u16,
            word: 0x0EEE,
        }))
        .visual()
        .unwrap();
        assert!(full_band.is_opaque_full_screen());

        let partial_band = Transition::new(TransitionKind::Band(EventBattleBand {
            top: 104,
            bottom: 120,
            word: 0x0EEE,
        }))
        .visual()
        .unwrap();
        assert!(!partial_band.is_opaque_full_screen());

        let mut fade = Transition::new(TransitionKind::Doorway);
        fade.tick();
        assert!(!fade.visual().unwrap().is_opaque_full_screen());

        let mut wipe = Transition::new(TransitionKind::GameStart);
        wipe.tick();
        assert!(!wipe.visual().unwrap().is_opaque_full_screen());
    }

    #[test]
    fn apply_band_overwrites_existing_pixels_and_preserves_outside_coverage() {
        let mut base = Frame::new();
        base.put(50, 110, [10, 20, 30]);
        base.put(50, 130, [40, 50, 60]);
        let band = Transition::new(TransitionKind::Band(EventBattleBand {
            top: 104,
            bottom: 120,
            word: 0x0EEE,
        }))
        .visual();
        let composed = apply(base, band);
        assert_eq!(composed.pixel(50, 110), Some(cram_rgb(0x0EEE)));
        assert_eq!(composed.pixel(50, 130), Some([40, 50, 60]));
        composed
            .covered(Rect::new(0, 104, WIDTH as i32, 16))
            .unwrap();
        assert_eq!(
            composed.covered(Rect::new(0, 103, 1, 1)),
            Err(Coverage::Uncovered { x: 0, y: 103 })
        );
        assert_eq!(
            composed.covered(Rect::new(0, 120, 1, 1)),
            Err(Coverage::Uncovered { x: 0, y: 120 })
        );
    }

    #[test]
    fn expired_or_mismatched_above_windows_transition_is_refused() {
        let mut expired_screen = Transition::new(TransitionKind::Screen(0x0EEE));
        assert!(expired_screen.tick());
        assert!(expired_screen.visual().is_none());

        let mut expired_band = Transition::new(TransitionKind::Band(EventBattleBand {
            top: 104,
            bottom: 120,
            word: 0x0EEE,
        }));
        assert!(expired_band.tick());
        assert!(expired_band.visual().is_none());

        // Mismatched Screen word or mismatched Band bounds differ by TransitionKind.
        assert_ne!(
            TransitionKind::Screen(0x0CCC),
            TransitionKind::Screen(0x0EEE)
        );
        assert_ne!(
            TransitionKind::Band(EventBattleBand {
                top: 104,
                bottom: 120,
                word: 0x0EEE,
            }),
            TransitionKind::Band(EventBattleBand {
                top: 96,
                bottom: 128,
                word: 0x0EEE,
            })
        );
    }
}
