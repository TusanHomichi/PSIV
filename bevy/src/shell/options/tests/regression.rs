use super::*;

use std::fs;

use bevy::input::gamepad::{
    RawGamepadAxisChangedEvent, RawGamepadButtonChangedEvent, RawGamepadEvent,
};
use bevy::ui::ComputedNode;
use bevy::window::PrimaryWindow;
use kit_bevy_host::KeyboardEdgeFeeder;
use psiv_data::settings::{ActionBinding, BindingSlot, ControllerGlyphs, JoyAxisBinding};
use psiv_shell::options_model::OptionsTab;

use crate::shell::pause_drawer::ShellInitialOverlay;
use crate::shell::tests::press_key_once;
use crate::shell::{OptionsCloseLabel, OptionsDescriptionText, OptionsRowsScroll, ShellState};
use crate::windowed::{SettingsState, preview_default_settings};

#[test]
fn scroll_to_focused_waits_past_rebuilt_frame_and_applies_on_layout() {
    let (mut app, root) = build_options_app(
        "scroll-post-layout",
        ShellInitialOverlay::Options,
        SettingsState::neutral(preview_default_settings()),
    );
    let mut feeder = KeyboardEdgeFeeder::new();
    app.update();

    // Even after open, empty `ComputedNode` must keep `scroll_to_focused` armed.
    assert!(app.world().resource::<OptionsState>().scroll_to_focused);

    // Switch to Controls (tall tab) and move focus near the bottom; seed stale
    // short-tab `ComputedNode` (`content_size == size`, `max_scroll == 0`).
    press_key_once(&mut feeder, &mut app, KeyCode::PageUp);
    assert_eq!(
        app.world().resource::<OptionsState>().tab(),
        OptionsTab::Controls
    );
    for _ in 0..12 {
        press_key_once(&mut feeder, &mut app, KeyCode::ArrowDown);
    }
    assert!(app.world().resource::<OptionsState>().focused_row() >= 10);

    let scroll_entity = app
        .world_mut()
        .query_filtered::<Entity, With<OptionsRowsScroll>>()
        .single(app.world())
        .expect("scroll node");
    {
        let mut entity_mut = app.world_mut().entity_mut(scroll_entity);
        let mut computed = entity_mut.get_mut::<ComputedNode>().expect("computed node");
        computed.size = Vec2::new(400.0, 300.0);
        computed.content_size = Vec2::new(400.0, 300.0);
        computed.inverse_scale_factor = 1.0;
    }

    // Switch away to Gameplay (short) then back to Controls with `scroll_to_focused` armed;
    // on the rebuild frame itself, stale `max_scroll == 0` must NOT consume `scroll_to_focused`.
    press_key_once(&mut feeder, &mut app, KeyCode::PageUp);
    assert_eq!(
        app.world().resource::<OptionsState>().tab(),
        OptionsTab::Gameplay
    );
    feeder.step(&mut app, &[KeyCode::PageDown]).unwrap();
    assert_eq!(
        app.world().resource::<OptionsState>().tab(),
        OptionsTab::Controls
    );
    assert!(app.world().resource::<OptionsState>().scroll_to_focused);

    // Simulate `PostUpdate` having computed taller Controls content (`900 > 300`):
    // next frame applies non-zero `scroll_y` and clears `scroll_to_focused`.
    {
        let mut entity_mut = app.world_mut().entity_mut(scroll_entity);
        let mut computed = entity_mut.get_mut::<ComputedNode>().expect("computed node");
        computed.content_size = Vec2::new(400.0, 900.0);
    }
    app.update();
    let opts = app.world().resource::<OptionsState>();
    assert!(!opts.scroll_to_focused);
    assert!(
        opts.scroll_y > 100.0,
        "expected scrolled offset, got {}",
        opts.scroll_y
    );

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn opposite_direction_overlap_resumes_held_repeater_direction() {
    let (mut app, root) = build_options_app(
        "opposite-repeat",
        ShellInitialOverlay::Options,
        SettingsState::neutral(preview_default_settings()),
    );
    let mut feeder = KeyboardEdgeFeeder::new();
    app.update();

    // Hold ArrowDown -> moves 0 -> 1.
    feeder.step(&mut app, &[KeyCode::ArrowDown]).unwrap();
    assert_eq!(app.world().resource::<OptionsState>().focused_row(), 1);

    // Press ArrowUp while ArrowDown stays held -> edge reverses 1 -> 0.
    feeder
        .step(&mut app, &[KeyCode::ArrowDown, KeyCode::ArrowUp])
        .unwrap();
    assert_eq!(app.world().resource::<OptionsState>().focused_row(), 0);

    // Release ArrowUp while keeping ArrowDown held -> repeater must resume +1 (Down)
    // rather than remaining latched on -1 (Up).
    feeder.step(&mut app, &[KeyCode::ArrowDown]).unwrap();
    for _ in 0..32 {
        feeder.step(&mut app, &[KeyCode::ArrowDown]).unwrap();
    }
    assert!(
        app.world().resource::<OptionsState>().focused_row() >= 2,
        "expected held ArrowDown to repeat downwards, got row {}",
        app.world().resource::<OptionsState>().focused_row()
    );
    feeder.step(&mut app, &[]).unwrap();

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn options_bound_to_trigger_axis_opens_without_hold_retrigger_and_closes_on_repull() {
    let mut settings = preview_default_settings();
    settings.input.bindings.insert(
        "psiv_options".to_owned(),
        ActionBinding {
            keys: vec![],
            joy_buttons: vec![],
            joy_axes: vec![JoyAxisBinding {
                axis: 4,
                positive: true,
            }],
        },
    );
    let (mut app, root) = build_options_app(
        "trigger-options-toggle",
        ShellInitialOverlay::None,
        SettingsState::neutral(settings),
    );
    let pad = attach_gamepad(&mut app);

    // Pulling LeftZ >= deadzone opens Options on the rising edge.
    app.world_mut()
        .resource_mut::<Messages<RawGamepadEvent>>()
        .write(RawGamepadEvent::Axis(RawGamepadAxisChangedEvent::new(
            pad,
            GamepadAxis::LeftZ,
            0.85,
        )));
    app.update();
    assert!(app.world().resource::<ShellState>().options_open());

    // Holding LeftZ across frames must NOT re-trigger close.
    app.update();
    app.update();
    assert!(app.world().resource::<ShellState>().options_open());

    // Release then pull again toggles Options closed cleanly.
    app.world_mut()
        .resource_mut::<Messages<RawGamepadEvent>>()
        .write(RawGamepadEvent::Axis(RawGamepadAxisChangedEvent::new(
            pad,
            GamepadAxis::LeftZ,
            0.0,
        )));
    app.update();
    assert!(app.world().resource::<ShellState>().options_open());

    app.world_mut()
        .resource_mut::<Messages<RawGamepadEvent>>()
        .write(RawGamepadEvent::Axis(RawGamepadAxisChangedEvent::new(
            pad,
            GamepadAxis::LeftZ,
            0.85,
        )));
    app.update();
    assert!(!app.world().resource::<ShellState>().options_open());

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn chrome_text_and_buttons_rescale_with_ui_scale_and_viewport() {
    let (mut app, root) = build_options_app(
        "chrome-rescale",
        ShellInitialOverlay::Options,
        SettingsState::neutral(preview_default_settings()),
    );
    let mut feeder = KeyboardEdgeFeeder::new();
    app.update();

    // Switch to Audio modal at 1920x1080 so scale increases cleanly across 100% -> 150%.
    press_key_once(&mut feeder, &mut app, KeyCode::Tab);
    {
        let mut win = app
            .world_mut()
            .query_filtered::<&mut Window, With<PrimaryWindow>>()
            .single_mut(app.world_mut())
            .expect("primary window");
        win.resolution.set(1920.0, 1080.0);
    }
    app.update();

    let font_px = |size: FontSize| match size {
        FontSize::Px(px) => px,
        other => panic!("expected FontSize::Px, got {other:?}"),
    };
    let desc_size_100 = font_px(
        app.world_mut()
            .query_filtered::<&TextFont, With<OptionsDescriptionText>>()
            .single(app.world())
            .expect("desc font")
            .font_size,
    );
    let close_size_100 = font_px(
        app.world_mut()
            .query_filtered::<&TextFont, With<OptionsCloseLabel>>()
            .single(app.world())
            .expect("close font")
            .font_size,
    );

    let mut scaled = preview_default_settings();
    scaled.graphics.ui_scale_pct = 150;
    app.world_mut()
        .resource_mut::<ShellState>()
        .set_settings(scaled);
    app.update();

    let desc_size_150 = font_px(
        app.world_mut()
            .query_filtered::<&TextFont, With<OptionsDescriptionText>>()
            .single(app.world())
            .expect("desc font 150")
            .font_size,
    );
    let close_size_150 = font_px(
        app.world_mut()
            .query_filtered::<&TextFont, With<OptionsCloseLabel>>()
            .single(app.world())
            .expect("close font 150")
            .font_size,
    );
    assert!(
        desc_size_150 > desc_size_100 && close_size_150 > close_size_100,
        "expected static chrome fonts to scale up: desc {desc_size_100}->{desc_size_150}, close {close_size_100}->{close_size_150}"
    );

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn held_newly_bound_stick_and_glyph_change_behave_cleanly() {
    let (mut app, root) = build_options_app(
        "stick-cooldown-and-glyph-hint",
        ShellInitialOverlay::Options,
        SettingsState::neutral(preview_default_settings()),
    );
    let pad = attach_gamepad(&mut app);
    let mut feeder = KeyboardEdgeFeeder::new();
    app.update();

    press_key_once(&mut feeder, &mut app, KeyCode::PageUp);
    assert_eq!(
        app.world().resource::<OptionsState>().tab(),
        OptionsTab::Controls
    );

    // Changing Button Glyphs on Controls immediately refreshes StatusTone::Info prompt hint.
    let glyphs_row =
        focus_row_by_label(&mut feeder, &mut app, OptionsTab::Controls, "Button Glyphs");
    let _ = glyphs_row;
    press_key_once(&mut feeder, &mut app, KeyCode::ArrowRight);
    let opts = app.world().resource::<OptionsState>();
    let live_glyphs = app
        .world()
        .resource::<ShellState>()
        .settings()
        .input
        .controller_glyphs;
    assert_ne!(live_glyphs, ControllerGlyphs::Auto);
    assert_eq!(opts.status_tone, StatusTone::Info);
    assert!(
        opts.status_notice()
            .is_some_and(|n| n.contains(&format!("{live_glyphs:?}"))),
        "expected updated glyph name in {:?}",
        opts.status_notice()
    );

    // Bind D-Pad Up Primary to LeftStickX +0.85 and hold LeftStickX past the 0.15s cooldown:
    // StickAxisState must track it during listening/cooldown so cooldown end does not fire a step.
    let up_row = focus_row_by_label(&mut feeder, &mut app, OptionsTab::Controls, "D-Pad Up");
    assert_eq!(
        app.world().resource::<OptionsState>().binding_slot(),
        BindingSlot::Primary
    );
    press_key_once(&mut feeder, &mut app, KeyCode::Enter);
    assert!(app.world().resource::<OptionsState>().is_listening());
    app.world_mut()
        .resource_mut::<Messages<RawGamepadEvent>>()
        .write(RawGamepadEvent::Axis(RawGamepadAxisChangedEvent::new(
            pad,
            GamepadAxis::LeftStickX,
            0.85,
        )));
    app.update();
    assert!(!app.world().resource::<OptionsState>().is_listening());

    // Keep LeftStickX held through cooldown expiry -> must stay on Primary slot without stepping.
    for _ in 0..14 {
        feeder.step(&mut app, &[]).unwrap();
    }
    assert_eq!(app.world().resource::<OptionsState>().focused_row(), up_row);
    assert_eq!(
        app.world().resource::<OptionsState>().binding_slot(),
        BindingSlot::Primary
    );

    app.world_mut()
        .resource_mut::<Messages<RawGamepadEvent>>()
        .write(RawGamepadEvent::Button(RawGamepadButtonChangedEvent::new(
            pad,
            GamepadButton::East,
            0.0,
        )));
    fs::remove_dir_all(&root).unwrap();
}
