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
fn responsive_scale_and_bounds_cover_640x448_deck_1080p_and_4k() {
    // 640x448 (2x compact window)
    assert!((ui_scale_factor(448.0, 100) - 0.85).abs() < 1e-4);
    assert!((ui_scale_factor(448.0, 125) - 1.0625).abs() < 1e-4);
    assert!((ui_scale_factor(448.0, 150) - 1.275).abs() < 1e-4);

    // 1280x800 (Steam Deck)
    assert!((ui_scale_factor(800.0, 100) - 1.0).abs() < 1e-4);
    assert!((ui_scale_factor(800.0, 125) - 1.25).abs() < 1e-4);
    assert!((ui_scale_factor(800.0, 150) - 1.50).abs() < 1e-4);

    // 1920x1080 (Full HD)
    assert!((ui_scale_factor(1080.0, 100) - 1.20).abs() < 1e-4);
    assert!((ui_scale_factor(1080.0, 150) - 1.80).abs() < 1e-4);

    // 3840x2160 (4K HiDPI) scales proportionally above 1080p with distinct 100/125/150 steps.
    let s4k_100 = ui_scale_factor(2160.0, 100);
    let s4k_125 = ui_scale_factor(2160.0, 125);
    let s4k_150 = ui_scale_factor(2160.0, 150);
    assert!((s4k_100 - 2.00).abs() < 1e-4);
    assert!((s4k_125 - 2.50).abs() < 1e-4);
    assert!((s4k_150 - 2.75).abs() < 1e-4);
    assert!(s4k_100 > ui_scale_factor(1080.0, 100));
    assert!(s4k_125 > s4k_100 && s4k_150 > s4k_125);

    assert_eq!(scaled_font(12, 1.0), 12);
    assert_eq!(scaled_font(12, 1.25), 15);
    assert_eq!(scaled_font(12, 2.0), 24);
    assert_eq!(scaled_font(8, 1.0), 10);

    // 38% drawer width scales cleanly from 640x448 through 4K while preserving >= 160 px playfield.
    assert_eq!(drawer_width_px(500.0), 340.0);
    assert_eq!(drawer_width_px(640.0), 460.0);
    assert!(640.0 - drawer_width_px(640.0) >= 160.0);
    assert_eq!(drawer_width_px(900.0), 460.0);
    assert_eq!(drawer_width_px(1280.0), 486.0);
    assert_eq!(drawer_width_px(1920.0), 730.0);
    assert_eq!(drawer_width_px(3840.0), 1459.0);
    assert!(3840.0 - drawer_width_px(3840.0) >= 160.0);

    for (vw, vh) in [
        (640.0, 448.0),
        (1280.0, 800.0),
        (1920.0, 1080.0),
        (3840.0, 2160.0),
    ] {
        let vp = Vector2::new(vw, vh);
        let drawer = OverlayBounds::for_viewport(vp, true);
        assert_eq!(drawer.panel_rect, drawer.blur_rect);
        assert_eq!(drawer.panel_rect.size.y, vh);
        assert!(vw - drawer.panel_rect.size.x >= 160.0);

        let modal = OverlayBounds::for_viewport(vp, false);
        assert_eq!(modal.blur_rect, Rect2::new(Vector2::ZERO, vp));
        assert!(modal.panel_rect.position.x >= 15.0);
        assert!(modal.panel_rect.position.y >= 15.0);
        assert!(modal.panel_rect.position.x + modal.panel_rect.size.x <= vw - 15.0);
        assert!(modal.panel_rect.position.y + modal.panel_rect.size.y <= vh - 15.0);
    }

    let modal_1080 = OverlayBounds::for_viewport(Vector2::new(1920.0, 1080.0), false);
    let modal_4k = OverlayBounds::for_viewport(Vector2::new(3840.0, 2160.0), false);
    assert!(modal_4k.panel_rect.size.x > modal_1080.panel_rect.size.x);
    assert!(modal_4k.panel_rect.size.y > modal_1080.panel_rect.size.y);
    assert_eq!(modal_4k.panel_rect.size.x, 2200.0);
    assert_eq!(modal_4k.panel_rect.size.y, 1680.0);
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
                psiv_shell::options_model::format_joy_button_label(family, btn.ord() as u8),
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
