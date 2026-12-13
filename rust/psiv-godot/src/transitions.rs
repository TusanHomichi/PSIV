//! Godot layer order and accessibility colours for the shared covers.

use psiv_frame::transitions::TransitionKind;

/// Scene fades sit below field windows. A uniform screen replaces every
/// field surface, including a window whose text has already returned.
pub(crate) fn z_index(kind: TransitionKind) -> i32 {
    match kind {
        TransitionKind::Screen(_) | TransitionKind::Band(_) => super::dialogue::Z_INDEX + 100,
        TransitionKind::GameStart | TransitionKind::SceneFadeIn | TransitionKind::SceneFadeOut => {
            600
        }
        TransitionKind::Doorway | TransitionKind::SceneStart => 25,
    }
}

/// Converts a cartridge CRAM transition RGB triple into the screen overlay color,
/// softly attenuating bright full-screen flashes when accessibility `reduce_flashes`
/// is enabled outside `verification_neutral`.
pub(crate) fn cram_transition_color(
    rgb: [u8; 3],
    reduce_flashes: bool,
    neutral: bool,
) -> godot::prelude::Color {
    let [r, g, b] = rgb;
    if neutral || !reduce_flashes {
        return godot::prelude::Color::from_rgba8(r, g, b, 255);
    }
    let rf = f32::from(r) / 255.0;
    let gf = f32::from(g) / 255.0;
    let bf = f32::from(b) / 255.0;
    let luma = 0.299 * rf + 0.587 * gf + 0.114 * bf;
    if luma > 0.60 {
        let scale = 0.45 / luma;
        godot::prelude::Color::from_rgba(rf * scale, gf * scale, bf * scale, 0.62)
    } else {
        godot::prelude::Color::from_rgba8(r, g, b, 255)
    }
}

#[cfg(test)]
mod tests {
    use super::{TransitionKind, cram_transition_color, z_index};

    #[test]
    fn transition_layer_order_keeps_scene_fades_below_windows_and_entry_above() {
        let band = psiv_runtime::EventBattleBand {
            top: 104,
            bottom: 120,
            word: 0xEEE,
        };
        assert!(z_index(TransitionKind::Band(band)) > crate::dialogue::Z_INDEX);
        assert!(z_index(TransitionKind::Screen(0xCCC)) > crate::dialogue::Z_INDEX);
        assert!(z_index(TransitionKind::SceneFadeOut) < crate::dialogue::Z_INDEX);
    }

    #[test]
    fn reduce_flashes_attenuates_bright_cram_screens_unless_verification_neutral() {
        let white = cram_transition_color([255, 255, 255], true, true);
        assert_eq!(white.a, 1.0);
        assert!((white.r - 1.0).abs() < 1e-5);

        let softened = cram_transition_color([255, 255, 255], true, false);
        assert!(softened.r < 0.5 && softened.a < 0.7);

        let dark = cram_transition_color([0, 0, 0], true, false);
        assert_eq!(dark.r, 0.0);
        assert_eq!(dark.a, 1.0);
    }
}
