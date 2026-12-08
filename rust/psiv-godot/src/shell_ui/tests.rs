use godot::global::JoyButton;
use godot::obj::EngineEnum;
use godot::prelude::{Rect2, Vector2};
use psiv_data::settings::ControllerGlyphs;

use super::anim::{CLOSE_DURATION_SECS, OPEN_DURATION_SECS, PanelTransition, SLIDE_OFFSET_PX};
use super::theme::{OverlayBounds, drawer_width_px, scaled_font, ui_scale_factor};
use super::toast::{ToastQueue, ToastTone};
use super::widgets::{
    PromptAction, joy_button_prompt_action, prompt_joy_button, prompt_keycap, slider_fill_ratio,
};

#[test]
fn responsive_scale_and_drawer_bounds_match_1280x800_and_1920x1080() {
    assert!((ui_scale_factor(800.0, 100) - 1.0).abs() < 1e-4);
    assert!((ui_scale_factor(800.0, 125) - 1.25).abs() < 1e-4);
    assert!((ui_scale_factor(1080.0, 100) - 1.20).abs() < 1e-4);
    assert!((ui_scale_factor(1080.0, 150) - 1.80).abs() < 1e-4);
    assert_eq!(scaled_font(12, 1.0), 12);
    assert_eq!(scaled_font(12, 1.25), 15);
    assert_eq!(scaled_font(8, 1.0), 10);

    // 38% width clamped to 460..=720 px while leaving >= 160 px playfield.
    assert_eq!(drawer_width_px(1280.0), 486.0);
    assert_eq!(drawer_width_px(1920.0), 720.0);
    assert_eq!(drawer_width_px(900.0), 460.0);
    assert_eq!(drawer_width_px(500.0), 340.0);

    let drawer = OverlayBounds::for_viewport(Vector2::new(1280.0, 800.0), true);
    assert_eq!(
        drawer.blur_rect,
        Rect2::new(Vector2::ZERO, Vector2::new(486.0, 800.0))
    );
    assert_eq!(drawer.panel_rect, drawer.blur_rect);

    let modal = OverlayBounds::for_viewport(Vector2::new(1920.0, 1080.0), false);
    assert_eq!(
        modal.blur_rect,
        Rect2::new(Vector2::ZERO, Vector2::new(1920.0, 1080.0))
    );
    assert_eq!(modal.panel_rect.size.x, 1020.0);
    assert_eq!(modal.panel_rect.size.y, 840.0);
}

#[test]
fn panel_transition_eases_smoothly_and_supports_instant_reduce_flashes() {
    let mut tr = PanelTransition::new_closed();
    assert!(!tr.is_open());
    assert!(!tr.is_visible());
    assert_eq!(tr.eased_alpha(), 0.0);
    assert_eq!(tr.slide_offset_px(), SLIDE_OFFSET_PX);

    tr.set_open(true, false);
    assert!(tr.is_open());
    assert!(tr.is_visible());
    assert!(tr.tick(OPEN_DURATION_SECS * 0.5));
    assert!(tr.eased_alpha() > 0.5);
    assert!(tr.slide_offset_px() < SLIDE_OFFSET_PX * 0.5);

    tr.tick(OPEN_DURATION_SECS);
    assert!((tr.eased_alpha() - 1.0).abs() < 1e-5);
    assert!(tr.slide_offset_px().abs() < 1e-5);
    assert!(!tr.tick(0.016));

    tr.set_open(false, false);
    assert!(!tr.is_open());
    assert!(tr.is_visible());
    tr.tick(CLOSE_DURATION_SECS + 0.01);
    assert!(!tr.is_visible());
    assert_eq!(tr.eased_alpha(), 0.0);

    tr.set_open(true, true);
    assert_eq!(tr.eased_alpha(), 1.0);
    assert_eq!(tr.slide_offset_px(), 0.0);
}

#[test]
fn prompt_keycaps_cover_every_glyph_family_and_action() {
    let actions = [
        PromptAction::Confirm,
        PromptAction::Cancel,
        PromptAction::Reset,
        PromptAction::Clear,
        PromptAction::PrevNextTab,
        PromptAction::Adjust,
        PromptAction::Navigate,
        PromptAction::Mods,
        PromptAction::Options,
    ];
    for family in ControllerGlyphs::ALL {
        for action in actions {
            assert!(!prompt_keycap(*family, action).is_empty());
        }
    }
    assert_eq!(
        prompt_keycap(ControllerGlyphs::PlayStation, PromptAction::Confirm),
        "Cross"
    );
    assert_eq!(
        prompt_keycap(ControllerGlyphs::Nintendo, PromptAction::Reset),
        "X"
    );
    assert_eq!(
        prompt_keycap(ControllerGlyphs::Xbox, PromptAction::PrevNextTab),
        "LB/RB"
    );
}

#[test]
fn slider_fill_ratio_and_toast_queue_respect_bounds_and_fifo_stack() {
    assert_eq!(slider_fill_ratio(0, 0, 100), 0.0);
    assert_eq!(slider_fill_ratio(50, 0, 100), 0.5);
    assert_eq!(slider_fill_ratio(100, 0, 100), 1.0);
    assert_eq!(slider_fill_ratio(5, 5, 60), 0.0);
    assert_eq!(slider_fill_ratio(60, 5, 60), 1.0);
    assert_eq!(slider_fill_ratio(10, 10, 10), 0.0);

    let mut q = ToastQueue::default();
    q.push(ToastTone::Info, "1", "");
    q.push(ToastTone::Success, "2", "");
    q.push(ToastTone::Warning, "3", "");
    q.push(ToastTone::Info, "4", "");
    assert_eq!(q.entries().len(), 3);
    assert_eq!(q.entries()[0].title, "2");
    assert_eq!(q.entries()[2].title, "4");

    assert!(!q.tick(1.0));
    assert!(q.tick(1.7)); // enters fade window
    assert!(q.entries()[0].alpha() < 1.0);
    assert!(q.tick(0.3));
    assert!(q.entries().is_empty());
}

#[test]
fn joypad_prompt_actions_match_face_labels_for_every_controller_family() {
    let families = [
        ControllerGlyphs::Xbox,
        ControllerGlyphs::PlayStation,
        ControllerGlyphs::Nintendo,
    ];
    let face_actions = [
        PromptAction::Confirm,
        PromptAction::Cancel,
        PromptAction::Reset,
        PromptAction::Clear,
    ];
    for family in families {
        for action in face_actions {
            let btn = prompt_joy_button(family, action).expect("face action maps to joy button");
            assert_eq!(joy_button_prompt_action(family, btn), Some(action));
            assert_eq!(
                crate::options_model::format_joy_button_label(family, btn.ord() as u8),
                prompt_keycap(family, action)
            );
        }
    }
    assert_eq!(
        joy_button_prompt_action(ControllerGlyphs::Nintendo, JoyButton::B),
        Some(PromptAction::Confirm)
    );
    assert_eq!(
        prompt_keycap(ControllerGlyphs::Nintendo, PromptAction::Confirm),
        "A"
    );
    assert_eq!(
        joy_button_prompt_action(ControllerGlyphs::Nintendo, JoyButton::A),
        Some(PromptAction::Cancel)
    );
    assert_eq!(
        prompt_keycap(ControllerGlyphs::Nintendo, PromptAction::Cancel),
        "B"
    );
    assert_eq!(
        joy_button_prompt_action(ControllerGlyphs::Xbox, JoyButton::A),
        Some(PromptAction::Confirm)
    );
    assert_eq!(
        joy_button_prompt_action(ControllerGlyphs::PlayStation, JoyButton::B),
        Some(PromptAction::Cancel)
    );
}
