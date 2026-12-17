use std::collections::BTreeMap;

use godot::global::{JoyButton, Key};
use godot::prelude::{Rect2, Vector2};
use psiv_data::settings::{
    ActionBinding, BindingSlot, ControllerGlyphs, JoyAxisBinding, default_action_bindings,
};

use super::close_button_label;
use super::input_bridge::{JoyNavAction, joy_button_nav_action};
use super::nav::{HoldRepeater, OptionsNavState, RectLerp, StickAxisState};
use super::rebind::{
    CapturedInput, REBIND_TIMEOUT_S, RebindCaptureDecision, RebindListenState,
    apply_rebind_with_swap, classify_rebind_joy_button, classify_rebind_key, clear_secondary_slot,
    deadzone_threshold, stick_exceeds_deadzone, stick_magnitude,
};
use super::rows::{BindingButtonState, OptionsStyleCache, StyleCacheKey};
use crate::shell_ui::ToastTone;
use psiv_shell::options_model::OptionsTab;

#[test]
fn nav_state_remembers_per_tab_row_wraps_clamps_and_switches_binding_slots() {
    let mut nav = OptionsNavState::new();
    assert_eq!(nav.tab(), OptionsTab::Graphics);
    assert_eq!(nav.focused_row(), 0);
    assert_eq!(nav.binding_slot(), BindingSlot::Primary);

    // Single press wraps; repeat clamps cleanly at ends.
    assert!(nav.move_vertical(-1, 16, true));
    assert_eq!(nav.focused_row(), 15);
    assert!(!nav.move_vertical(1, 16, false));
    assert_eq!(nav.focused_row(), 15);
    assert!(nav.move_vertical(1, 16, true));
    assert_eq!(nav.focused_row(), 0);
    assert!(!nav.move_vertical(-1, 16, false));
    assert_eq!(nav.focused_row(), 0);

    nav.set_focused_row(7, 16);
    nav.select_tab(nav.tab().next(), 10);
    assert_eq!(nav.tab(), OptionsTab::Audio);
    assert_eq!(nav.focused_row(), 0);
    nav.set_focused_row(4, 10);

    nav.select_tab(nav.tab().prev(), 16);
    assert_eq!(nav.tab(), OptionsTab::Graphics);
    assert_eq!(nav.focused_row(), 7);

    nav.select_tab(OptionsTab::Audio, 3);
    assert_eq!(nav.focused_row(), 2);

    assert!(nav.step_binding_slot(1));
    assert_eq!(nav.binding_slot(), BindingSlot::Secondary);
    assert!(!nav.step_binding_slot(1));
    assert!(nav.step_binding_slot(-1));
    assert_eq!(nav.binding_slot(), BindingSlot::Primary);
}

#[test]
fn hold_repeater_delays_accelerates_horizontal_sliders_and_caps_hitches() {
    let mut rep = HoldRepeater::new();
    assert_eq!(rep.tick(0.20, true), (0, 0));

    rep.set_horizontal(1);
    assert_eq!(rep.tick(0.20, true), (0, 0));
    // Past 0.34s initial delay triggers 1 step.
    assert_eq!(rep.tick(0.16, true), (0, 1));
    // Inside normal repeat window (0.11s), no extra step yet.
    assert_eq!(rep.tick(0.05, true), (0, 0));
    assert_eq!(rep.tick(0.08, true), (0, 1));

    // Advance past 1.15s fast threshold and confirm accelerated 0.045s cadence.
    let mut elapsed = 0.49_f32;
    while elapsed < 1.25 {
        let _ = rep.tick(0.05, true);
        elapsed += 0.05;
    }
    let fast_steps: i32 = (0..10).map(|_| rep.tick(0.045, true).1).sum();
    assert!(
        fast_steps >= 8,
        "expected accelerated repeat ~1/tick past 1.15s, got {fast_steps}"
    );

    // Non-accelerated (non-slider) keeps slower 0.11s cadence.
    rep.set_horizontal(0);
    rep.set_horizontal(-1);
    let _ = rep.tick(1.30, false);
    let slow_steps: i32 = (0..10).map(|_| rep.tick(0.045, false).1).sum();
    assert!(
        (-5..=-3).contains(&slow_steps),
        "expected ~4 slow steps across 0.45s, got {slow_steps}"
    );

    // Hitch cap prevents overshoot (max +/-2 steps per frame).
    rep.clear();
    rep.set_vertical(1);
    let (dy, dx) = rep.tick(2.0, false);
    assert_eq!((dy, dx), (2, 0));

    rep.clear();
    assert_eq!(rep.tick(0.5, true), (0, 0));
}

#[test]
fn stick_axis_hysteresis_engages_holds_and_reverses_cleanly() {
    let mut stick = StickAxisState::new();
    assert_eq!(stick.update(0.20, -0.50), (None, None));
    assert_eq!(stick.update(0.55, -0.56), (Some(1), Some(-1)));
    // Holds between 0.35 and 0.55 without fluttering.
    assert_eq!(stick.update(0.40, -0.40), (None, None));
    // Releases below 0.35.
    assert_eq!(stick.update(0.30, -0.34), (Some(0), Some(0)));
    // Direct reversal across neutral.
    assert_eq!(stick.update(0.70, 0.0), (Some(1), None));
    assert_eq!(stick.update(-0.65, 0.0), (Some(-1), None));
}

#[test]
fn rect_lerp_morphs_smoothly_and_snaps_when_reduce_flashes_enabled() {
    let a = Rect2::new(Vector2::new(0.0, 0.0), Vector2::new(486.0, 800.0));
    let b = Rect2::new(Vector2::new(205.0, 80.0), Vector2::new(870.0, 640.0));

    let mut instant = RectLerp::new(a);
    instant.set_target(b, true);
    assert_eq!(instant.current(), b);
    assert!(!instant.tick(0.016));

    let mut lerp = RectLerp::new(a);
    lerp.set_target(b, false);
    assert!(lerp.tick(0.04));
    let mid1 = lerp.current();
    assert!(mid1.position.x > 0.0 && mid1.position.x < b.position.x);
    assert!(mid1.size.x > a.size.x && mid1.size.x < b.size.x);

    assert!(lerp.tick(0.05));
    let mid2 = lerp.current();
    assert!(mid2.position.x > mid1.position.x);

    assert!(lerp.tick(0.10));
    assert_eq!(lerp.current(), b);
    assert!(!lerp.tick(0.016));
}

#[test]
fn smart_rebind_swaps_moves_clears_secondary_and_evaluates_deadzone() {
    let mut bindings = default_action_bindings();

    // Conflict-free key bind.
    let clean = apply_rebind_with_swap(
        &mut bindings,
        "ui_accept",
        BindingSlot::Secondary,
        CapturedInput::Key("K".to_owned()),
        ControllerGlyphs::Xbox,
    );
    assert_eq!(clean.swapped_with, None);
    assert_eq!(clean.toast, None);
    assert_eq!(
        bindings["ui_accept"].key_in_slot(BindingSlot::Secondary),
        Some("K")
    );

    // Case-insensitive conflict between ui_accept Primary ("Enter") and ui_cancel Primary ("Escape"): swap.
    let swapped = apply_rebind_with_swap(
        &mut bindings,
        "ui_accept",
        BindingSlot::Primary,
        CapturedInput::Key("escape".to_owned()),
        ControllerGlyphs::Xbox,
    );
    assert_eq!(swapped.swapped_with.as_deref(), Some("ui_cancel"));
    assert!(matches!(swapped.toast, Some((ToastTone::Info, _, _))));
    assert_eq!(
        bindings["ui_accept"].key_in_slot(BindingSlot::Primary),
        Some("escape")
    );
    assert_eq!(
        bindings["ui_cancel"].key_in_slot(BindingSlot::Primary),
        Some("Enter")
    );

    // Move when target Secondary joy button is vacant and conflict exists on another action.
    let moved = apply_rebind_with_swap(
        &mut bindings,
        "ui_accept",
        BindingSlot::Secondary,
        CapturedInput::JoyButton(1),
        ControllerGlyphs::PlayStation,
    );
    assert_eq!(moved.swapped_with.as_deref(), Some("ui_cancel"));
    assert!(moved.status_text.contains("[Circle]"));
    assert!(bindings["ui_cancel"].joy_buttons.is_empty());

    // Joy axis conflict swap between ui_left and ui_right.
    let axis_swap = apply_rebind_with_swap(
        &mut bindings,
        "ui_left",
        BindingSlot::Primary,
        CapturedInput::JoyAxis(JoyAxisBinding {
            axis: 0,
            positive: true,
        }),
        ControllerGlyphs::Xbox,
    );
    assert_eq!(axis_swap.swapped_with.as_deref(), Some("ui_right"));
    assert_eq!(
        bindings["ui_right"].joy_axis_in_slot(BindingSlot::Primary),
        Some(&JoyAxisBinding {
            axis: 0,
            positive: false,
        })
    );

    // Clear Secondary slot keeps Primary intact.
    assert!(clear_secondary_slot(&mut bindings, "ui_accept"));
    assert_eq!(
        bindings["ui_accept"].key_in_slot(BindingSlot::Primary),
        Some("escape")
    );
    assert_eq!(
        bindings["ui_accept"].key_in_slot(BindingSlot::Secondary),
        None
    );
    assert_eq!(
        bindings["ui_accept"].joy_button_in_slot(BindingSlot::Primary),
        Some(0)
    );
    assert_eq!(
        bindings["ui_accept"].joy_button_in_slot(BindingSlot::Secondary),
        None
    );
    assert!(!clear_secondary_slot(
        &mut BTreeMap::<String, ActionBinding>::new(),
        "ui_accept"
    ));

    // Deadzone radial helpers.
    assert!((deadzone_threshold(20) - 0.20).abs() < 1e-6);
    assert!((stick_magnitude(0.6, 0.8) - 1.0).abs() < 1e-6);
    assert!(!stick_exceeds_deadzone(0.10, 0.10, 20));
    assert!(stick_exceeds_deadzone(0.20, 0.20, 25));
}

#[test]
fn rebind_timeout_and_guide_cancel_without_mutating_bindings() {
    let bindings = default_action_bindings();
    let snapshot = bindings.clone();

    let mut listen = RebindListenState::new("ui_accept".to_owned(), BindingSlot::Primary);
    assert_eq!(listen.remaining_s, REBIND_TIMEOUT_S);
    assert_eq!(listen.remaining_secs_ceil(), 5);
    assert!(listen.matches("ui_accept", BindingSlot::Primary));
    assert!(!listen.matches("ui_accept", BindingSlot::Secondary));

    // Tick 1.1s -> 3.9s remaining -> ceil 4s in prompts.
    assert!(!listen.tick(1.1));
    assert_eq!(listen.remaining_secs_ceil(), 4);
    let pad_prompt = listen.listening_prompt(ControllerGlyphs::Xbox);
    assert!(
        pad_prompt.contains("(Guide or 4s cancels)"),
        "unexpected controller prompt: {pad_prompt}"
    );
    let kb_prompt = listen.listening_prompt(ControllerGlyphs::Keyboard);
    assert!(
        kb_prompt.contains("(Esc or 4s cancels)"),
        "unexpected keyboard prompt: {kb_prompt}"
    );

    // Guide button and Escape immediately cancel without producing a binding.
    assert_eq!(
        classify_rebind_joy_button(JoyButton::GUIDE),
        RebindCaptureDecision::Cancel
    );
    assert_eq!(
        classify_rebind_key(Key::ESCAPE),
        RebindCaptureDecision::Cancel
    );
    assert_eq!(
        classify_rebind_joy_button(JoyButton::A),
        RebindCaptureDecision::Bind(CapturedInput::JoyButton(0))
    );
    assert_eq!(
        classify_rebind_key(Key::K),
        RebindCaptureDecision::Bind(CapturedInput::Key("K".to_owned()))
    );

    // Remaining time expires cleanly at 5.0s total.
    assert!(!listen.tick(3.8));
    assert_eq!(listen.remaining_secs_ceil(), 1);
    assert!(listen.tick(0.2));
    assert_eq!(listen.remaining_secs_ceil(), 0);
    assert_eq!(bindings, snapshot);
}

#[test]
fn joy_start_closes_options_instead_of_resetting_tab_and_close_label_tracks_glyphs() {
    for family in [
        ControllerGlyphs::Xbox,
        ControllerGlyphs::PlayStation,
        ControllerGlyphs::Nintendo,
        ControllerGlyphs::Keyboard,
    ] {
        assert_eq!(
            joy_button_nav_action(family, JoyButton::START),
            Some(JoyNavAction::Close),
            "Start must close Options (never ResetTab) under {family:?}"
        );
        assert_eq!(
            joy_button_nav_action(family, JoyButton::Y),
            Some(JoyNavAction::ResetRow)
        );
        assert_eq!(
            joy_button_nav_action(family, JoyButton::X),
            Some(JoyNavAction::ClearSecondary)
        );
        assert_eq!(
            joy_button_nav_action(family, JoyButton::LEFT_SHOULDER),
            Some(JoyNavAction::PrevTab)
        );
        assert_eq!(
            joy_button_nav_action(family, JoyButton::RIGHT_SHOULDER),
            Some(JoyNavAction::NextTab)
        );
    }

    assert_eq!(
        joy_button_nav_action(ControllerGlyphs::Xbox, JoyButton::A),
        Some(JoyNavAction::Confirm)
    );
    assert_eq!(
        joy_button_nav_action(ControllerGlyphs::Xbox, JoyButton::B),
        Some(JoyNavAction::Close)
    );
    assert_eq!(
        joy_button_nav_action(ControllerGlyphs::Nintendo, JoyButton::B),
        Some(JoyNavAction::Confirm)
    );
    assert_eq!(
        joy_button_nav_action(ControllerGlyphs::Nintendo, JoyButton::A),
        Some(JoyNavAction::Close)
    );

    assert_eq!(
        close_button_label(ControllerGlyphs::Keyboard),
        "Close [Esc / F1]"
    );
    assert_eq!(
        close_button_label(ControllerGlyphs::Auto),
        "Close [Esc / F1]"
    );
    assert_eq!(
        close_button_label(ControllerGlyphs::Xbox),
        "Close [B / Start]"
    );
    assert_eq!(
        close_button_label(ControllerGlyphs::PlayStation),
        "Close [Circle]"
    );
    assert_eq!(
        close_button_label(ControllerGlyphs::Nintendo),
        "Close [B / +]"
    );
}

#[test]
fn style_cache_key_and_binding_button_state_precedence_work_without_godot() {
    let k1 = StyleCacheKey::from_layout(1.0, true);
    let k2 = StyleCacheKey::from_layout(1.0001, true);
    let k_modal = StyleCacheKey::from_layout(1.0, false);
    let k_scaled = StyleCacheKey::from_layout(1.25, true);
    assert_eq!(k1, k2);
    assert_ne!(k1, k_modal);
    assert_ne!(k1, k_scaled);
    assert_eq!(k1.row_padding(), (9.0, 5.0));
    assert_eq!(k_modal.row_padding(), (12.0, 6.0));

    let mut cache = OptionsStyleCache::new();
    let gen0 = cache.generation();
    cache.clear();
    assert_ne!(cache.generation(), gen0);

    assert_eq!(
        BindingButtonState::resolve(true, true, true),
        BindingButtonState::Listening
    );
    assert_eq!(
        BindingButtonState::resolve(false, true, true),
        BindingButtonState::Focused
    );
    assert_eq!(
        BindingButtonState::resolve(false, false, true),
        BindingButtonState::Modified
    );
    assert_eq!(
        BindingButtonState::resolve(false, false, false),
        BindingButtonState::Normal
    );
}
