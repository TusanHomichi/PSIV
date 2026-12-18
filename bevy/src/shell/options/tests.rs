use super::*;

mod regression;

use std::fs;
use std::time::Duration;

use bevy::input::ButtonState;
use bevy::input::gamepad::{
    GamepadConnection, GamepadConnectionEvent, RawGamepadAxisChangedEvent,
    RawGamepadButtonChangedEvent, RawGamepadEvent,
};
use bevy::input::mouse::MouseButtonInput;
use bevy::time::TimeUpdateStrategy;
use bevy::ui::RelativeCursorPosition;
use bevy::window::PrimaryWindow;
use kit_bevy_host::KeyboardEdgeFeeder;
use psiv_data::mods::MigrationScan;
use psiv_data::settings::{
    AspectMode, AudioSourceMode, BindingSlot, JoyAxisBinding, ScalingMode, TextSpeed,
};
use psiv_frame::display::PresentationStyle;
use psiv_shell::options_model::{OptionsTab, format_binding_slot, rows_for_tab};

use crate::keymap::InputBindings;
use crate::session_host::PsivSessionResource;
use crate::shell::nav::ShellOverlay;
use crate::shell::pause_drawer::ShellInitialOverlay;
use crate::shell::tests::{build_shell_test_app_with_settings, press_key_once, unique_temp};
use crate::shell::theme::{PILL_ON_BG, SCRIM_DRAWER, SCRIM_MODAL, TEXT_ERROR, TEXT_GOLD};
use crate::shell::{OverlayBounds, ShellState};
use crate::windowed::settings::SettingsModPolicy;
use crate::windowed::{
    SettingsState, WindowStepControl, WindowViewportPolicy, preview_default_settings,
};

fn build_options_app(
    label: &str,
    initial_overlay: ShellInitialOverlay,
    settings_state: SettingsState,
) -> (App, std::path::PathBuf) {
    let (app, root, _) =
        build_shell_test_app_with_settings(label, false, initial_overlay, settings_state, None);
    (app, root)
}

fn focus_row_by_label(
    feeder: &mut KeyboardEdgeFeeder,
    app: &mut App,
    tab: OptionsTab,
    label: &str,
) -> usize {
    let idx = rows_for_tab(app.world().resource::<ShellState>().settings(), tab, 1)
        .iter()
        .position(|r| r.label == label)
        .unwrap_or_else(|| panic!("missing row {label:?} on {tab:?}"));
    while app.world().resource::<OptionsState>().focused_row() != idx {
        let cur = app.world().resource::<OptionsState>().focused_row();
        let key = if cur < idx {
            KeyCode::ArrowDown
        } else {
            KeyCode::ArrowUp
        };
        press_key_once(feeder, app, key);
    }
    idx
}

fn attach_gamepad(app: &mut App) -> Entity {
    let entity = app.world_mut().spawn_empty().id();
    app.world_mut()
        .resource_mut::<Messages<GamepadConnectionEvent>>()
        .write(GamepadConnectionEvent::new(
            entity,
            GamepadConnection::Connected {
                name: "Test Gamepad".to_owned(),
                vendor_id: None,
                product_id: None,
            },
        ));
    app.update();
    entity
}

fn click_entity<M: Component>(app: &mut App) {
    let entity = app
        .world_mut()
        .query_filtered::<Entity, With<M>>()
        .single(app.world())
        .expect("single button entity");
    click_exact(app, entity);
}

fn click_exact(app: &mut App, entity: Entity) {
    let win = app
        .world_mut()
        .query_filtered::<Entity, With<PrimaryWindow>>()
        .single(app.world())
        .expect("primary window");
    app.world_mut()
        .entity_mut(entity)
        .get_mut::<RelativeCursorPosition>()
        .expect("cursor component")
        .cursor_over = true;
    app.world_mut().write_message(MouseButtonInput {
        button: MouseButton::Left,
        state: ButtonState::Pressed,
        window: win,
    });
    app.update();
    app.world_mut().write_message(MouseButtonInput {
        button: MouseButton::Left,
        state: ButtonState::Released,
        window: win,
    });
    app.update();
}

#[test]
fn direct_f1_and_rebound_options_hotkey_open_and_close_with_grace() {
    let mut settings = preview_default_settings();
    settings.input.bindings.insert(
        "psiv_options".to_owned(),
        psiv_data::settings::ActionBinding {
            keys: vec!["F2".to_owned()],
            joy_buttons: vec![4],
            joy_axes: vec![],
        },
    );
    let (mut app, root) = build_options_app(
        "direct-hotkey",
        ShellInitialOverlay::None,
        SettingsState::neutral(settings),
    );
    let mut feeder = KeyboardEdgeFeeder::new();
    app.update();
    app.update();

    // Simulation advances freely while closed; hardcoded F1 no longer opens when rebound to F2.
    let s0 = app.world().resource::<PsivSessionResource>().clock().steps;
    assert!(s0 > 0);
    press_key_once(&mut feeder, &mut app, KeyCode::F1);
    assert!(!app.world().resource::<ShellState>().options_open());

    press_key_once(&mut feeder, &mut app, KeyCode::F2);
    assert!(app.world().resource::<ShellState>().options_open());
    assert_eq!(
        app.world().resource::<ShellState>().nav().top(),
        Some(ShellOverlay::Options)
    );
    let paused_steps = app.world().resource::<PsivSessionResource>().clock().steps;
    app.update();
    app.update();
    assert_eq!(
        app.world().resource::<PsivSessionResource>().clock().steps,
        paused_steps
    );

    // Escape closes back to gameplay and preserves the 2-frame grace window.
    feeder.step(&mut app, &[KeyCode::Escape]).unwrap();
    assert!(!app.world().resource::<ShellState>().options_open());
    assert_eq!(
        app.world().resource::<PsivSessionResource>().clock().steps,
        paused_steps
    );
    feeder.step(&mut app, &[]).unwrap();
    assert_eq!(
        app.world().resource::<PsivSessionResource>().clock().steps,
        paused_steps
    );
    feeder.step(&mut app, &[]).unwrap();
    assert!(app.world().resource::<PsivSessionResource>().clock().steps > paused_steps);

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn tabs_geometry_remembered_focus_and_reduce_flashes_transition() {
    let (mut app, root) = build_options_app(
        "tabs-geometry",
        ShellInitialOverlay::Options,
        SettingsState::neutral(preview_default_settings()),
    );
    let mut feeder = KeyboardEdgeFeeder::new();
    app.update();

    // Graphics opens as a 38% live-preview drawer with LIVE PREVIEW badge and SCRIM_DRAWER.
    let opts = app.world().resource::<OptionsState>();
    assert_eq!(opts.tab(), OptionsTab::Graphics);
    assert!(
        (opts.rect_current.width
            - OverlayBounds::for_viewport(DEFAULT_VIEWPORT, true)
                .panel_rect
                .width)
            .abs()
            < 0.5
    );
    let badge_disp = app
        .world_mut()
        .query_filtered::<&Node, With<OptionsHeaderBadge>>()
        .single(app.world())
        .expect("badge")
        .display;
    let scrim_col = app
        .world_mut()
        .query_filtered::<&BackgroundColor, With<OptionsOverlayRoot>>()
        .single(app.world())
        .expect("scrim")
        .0;
    assert_eq!(badge_disp, Display::Flex);
    assert!((scrim_col.alpha() - SCRIM_DRAWER.alpha()).abs() < 1e-4);

    // Move focus to row 2 on Graphics, then switch via Tab to Audio -> animated lerp to modal.
    press_key_once(&mut feeder, &mut app, KeyCode::ArrowDown);
    press_key_once(&mut feeder, &mut app, KeyCode::ArrowDown);
    assert_eq!(app.world().resource::<OptionsState>().focused_row(), 2);

    press_key_once(&mut feeder, &mut app, KeyCode::Tab);
    assert_eq!(
        app.world().resource::<OptionsState>().tab(),
        OptionsTab::Audio
    );
    assert!(app.world().resource::<OptionsState>().rect_elapsed_s < RECT_LERP_DURATION_S);
    let badge_disp = app
        .world_mut()
        .query_filtered::<&Node, With<OptionsHeaderBadge>>()
        .single(app.world())
        .expect("badge")
        .display;
    let scrim_col = app
        .world_mut()
        .query_filtered::<&BackgroundColor, With<OptionsOverlayRoot>>()
        .single(app.world())
        .expect("scrim")
        .0;
    assert_eq!(badge_disp, Display::None);
    assert!((scrim_col.alpha() - SCRIM_MODAL.alpha()).abs() < 1e-4);

    press_key_once(&mut feeder, &mut app, KeyCode::ArrowDown);
    assert_eq!(app.world().resource::<OptionsState>().focused_row(), 1);

    // PageDown -> Gameplay -> Controls -> wrap back to Graphics; focus per tab is remembered.
    press_key_once(&mut feeder, &mut app, KeyCode::PageDown);
    assert_eq!(
        app.world().resource::<OptionsState>().tab(),
        OptionsTab::Gameplay
    );
    press_key_once(&mut feeder, &mut app, KeyCode::PageDown);
    assert_eq!(
        app.world().resource::<OptionsState>().tab(),
        OptionsTab::Controls
    );
    press_key_once(&mut feeder, &mut app, KeyCode::Tab);
    assert_eq!(
        app.world().resource::<OptionsState>().tab(),
        OptionsTab::Graphics
    );
    assert_eq!(app.world().resource::<OptionsState>().focused_row(), 2);

    // Shift+Tab -> wraps backwards to Controls; Tab to Audio restores row 1.
    feeder
        .step(&mut app, &[KeyCode::ShiftLeft, KeyCode::Tab])
        .unwrap();
    feeder.step(&mut app, &[]).unwrap();
    assert_eq!(
        app.world().resource::<OptionsState>().tab(),
        OptionsTab::Controls
    );
    press_key_once(&mut feeder, &mut app, KeyCode::PageUp);
    press_key_once(&mut feeder, &mut app, KeyCode::PageUp);
    assert_eq!(
        app.world().resource::<OptionsState>().tab(),
        OptionsTab::Audio
    );
    assert_eq!(app.world().resource::<OptionsState>().focused_row(), 1);

    // Enabling reduce_flashes snaps modal<->drawer transitions immediately.
    let mut rf_settings = preview_default_settings();
    rf_settings.graphics.reduce_flashes = true;
    app.world_mut()
        .resource_mut::<ShellState>()
        .set_settings(rf_settings);
    press_key_once(&mut feeder, &mut app, KeyCode::PageUp);
    let opts = app.world().resource::<OptionsState>();
    assert_eq!(opts.tab(), OptionsTab::Graphics);
    assert_eq!(opts.rect_current, opts.rect_target);

    // Clicking an OptionsTabButton switches tabs immediately as well.
    let audio_tab_btn = app
        .world_mut()
        .query::<(Entity, &OptionsTabButton)>()
        .iter(app.world())
        .find(|(_, b)| b.0 == OptionsTab::Audio)
        .expect("audio tab button")
        .0;
    click_exact(&mut app, audio_tab_btn);
    assert_eq!(
        app.world().resource::<OptionsState>().tab(),
        OptionsTab::Audio
    );

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn live_settings_persistence_and_same_frame_subsystem_propagation() {
    let settings_root = unique_temp("live-persist");
    fs::create_dir_all(&settings_root).unwrap();
    let settings_path = settings_root.join("settings.json");
    let store = SettingsState::open_for_window(
        Some(&settings_path),
        &MigrationScan::default(),
        SettingsModPolicy::RefuseEnabled,
    )
    .expect("open writable settings");
    assert!(!settings_path.exists());

    let (mut app, root) =
        build_options_app("live-persist-app", ShellInitialOverlay::Options, store);
    let mut feeder = KeyboardEdgeFeeder::new();
    app.update();

    // Step Aspect Mode (PlayerSettings default Retail4x3 -> SquarePixels) and verify immediate write + same-frame propagation.
    focus_row_by_label(&mut feeder, &mut app, OptionsTab::Graphics, "Aspect Mode");
    press_key_once(&mut feeder, &mut app, KeyCode::ArrowRight);
    assert!(settings_path.exists());
    assert_eq!(
        app.world().resource::<WindowViewportPolicy>().aspect,
        AspectMode::SquarePixels
    );

    // Step Pixel Scaling (PlayerSettings default Fit -> Integer).
    focus_row_by_label(&mut feeder, &mut app, OptionsTab::Graphics, "Pixel Scaling");
    press_key_once(&mut feeder, &mut app, KeyCode::ArrowRight);
    assert_eq!(
        app.world().resource::<WindowViewportPolicy>().scaling,
        ScalingMode::Integer
    );

    // Toggle Reduce Screen Flashes -> session PresentationStyle updates.
    focus_row_by_label(
        &mut feeder,
        &mut app,
        OptionsTab::Graphics,
        "Reduce Screen Flashes",
    );
    press_key_once(&mut feeder, &mut app, KeyCode::Enter);
    assert_eq!(
        app.world()
            .resource::<PsivSessionResource>()
            .render_options()
            .style,
        PresentationStyle::ReduceFlashes
    );

    // Switch to Audio -> Master Volume -> ArrowLeft steps down from 100 to 95.
    press_key_once(&mut feeder, &mut app, KeyCode::Tab);
    focus_row_by_label(&mut feeder, &mut app, OptionsTab::Audio, "Master Volume");
    press_key_once(&mut feeder, &mut app, KeyCode::ArrowLeft);
    assert_eq!(
        app.world()
            .resource::<ShellState>()
            .settings()
            .audio
            .master_pct,
        95
    );

    // Switch to Gameplay -> Text Speed (Normal -> Fast), Always Turbo -> on.
    press_key_once(&mut feeder, &mut app, KeyCode::Tab);
    focus_row_by_label(&mut feeder, &mut app, OptionsTab::Gameplay, "Text Speed");
    press_key_once(&mut feeder, &mut app, KeyCode::ArrowRight);
    assert_eq!(
        app.world()
            .resource::<ShellState>()
            .settings()
            .gameplay
            .text_speed,
        TextSpeed::Fast
    );
    focus_row_by_label(&mut feeder, &mut app, OptionsTab::Gameplay, "Always Turbo");
    press_key_once(&mut feeder, &mut app, KeyCode::Enter);
    assert!(app.world().resource::<WindowStepControl>().always_turbo);

    // Switch to Controls -> Analog Deadzone -> ArrowRight steps 20 -> 25 -> InputBindings syncs.
    press_key_once(&mut feeder, &mut app, KeyCode::Tab);
    focus_row_by_label(
        &mut feeder,
        &mut app,
        OptionsTab::Controls,
        "Analog Deadzone",
    );
    press_key_once(&mut feeder, &mut app, KeyCode::ArrowRight);
    assert!((app.world().resource::<InputBindings>().deadzone() - 0.25).abs() < 1e-4);

    // Re-open settings.json in a fresh store to prove disk persistence matches live state.
    let reloaded = SettingsState::open_for_window(
        Some(&settings_path),
        &MigrationScan::default(),
        SettingsModPolicy::RefuseEnabled,
    )
    .expect("reload saved settings");
    assert_eq!(
        reloaded.settings(),
        app.world().resource::<ShellState>().settings()
    );

    fs::remove_dir_all(&settings_root).unwrap();
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn locked_settings_preserves_file_shows_error_tone_and_applies_in_memory_presets() {
    let settings_root = unique_temp("locked-settings");
    fs::create_dir_all(&settings_root).unwrap();
    let settings_path = settings_root.join("settings.json");
    let locked_payload = b"{\n  \"format_version\": 999,\n  \"future_field\": true\n}\n";
    fs::write(&settings_path, locked_payload).unwrap();

    let store = SettingsState::open_for_window(
        Some(&settings_path),
        &MigrationScan::default(),
        SettingsModPolicy::RefuseEnabled,
    )
    .expect("open locked settings");
    assert!(!store.can_save());

    let (mut app, root) = build_options_app("locked-app", ShellInitialOverlay::Options, store);
    let mut feeder = KeyboardEdgeFeeder::new();
    app.update();

    let opts = app.world().resource::<OptionsState>();
    assert_eq!(opts.status_tone, StatusTone::Error);
    assert!(opts.status_notice().is_some());
    let status_color = app
        .world_mut()
        .query_filtered::<&TextColor, With<OptionsStatusText>>()
        .single(app.world())
        .expect("status text")
        .0;
    assert_eq!(status_color.with_alpha(1.0), TEXT_ERROR);

    // Row 0 on Graphics is "Retail Purist Preset": activate via Enter -> applies live in memory
    // (AspectMode::Retail4x3, AudioSourceMode::ChipOnly), rebuilds layout, keeps Error tone,
    // and leaves settings.json byte-identical.
    focus_row_by_label(
        &mut feeder,
        &mut app,
        OptionsTab::Graphics,
        "Retail Purist Preset",
    );
    press_key_once(&mut feeder, &mut app, KeyCode::Enter);
    let live = app.world().resource::<ShellState>().settings();
    assert_eq!(live.graphics.aspect_mode, AspectMode::Retail4x3);
    assert_eq!(live.audio.source_mode, AudioSourceMode::ChipOnly);
    assert_eq!(
        app.world().resource::<OptionsState>().status_tone,
        StatusTone::Error
    );
    assert_eq!(fs::read(&settings_path).unwrap(), locked_payload);

    fs::remove_dir_all(&settings_root).unwrap();
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn reset_one_and_reset_tab_restore_defaults() {
    let mut initial = preview_default_settings();
    initial.graphics.aspect_mode = AspectMode::WidescreenField;
    initial.graphics.ui_scale_pct = 125;
    initial.audio.master_pct = 40;

    let (mut app, root) = build_options_app(
        "reset-test",
        ShellInitialOverlay::Options,
        SettingsState::neutral(initial),
    );
    let mut feeder = KeyboardEdgeFeeder::new();
    app.update();

    // Focus Aspect Mode and press R -> restores PlayerSettings default Retail4x3 while keeping ui_scale_pct.
    focus_row_by_label(&mut feeder, &mut app, OptionsTab::Graphics, "Aspect Mode");
    press_key_once(&mut feeder, &mut app, KeyCode::KeyR);
    let s = app.world().resource::<ShellState>().settings();
    assert_eq!(s.graphics.aspect_mode, AspectMode::Retail4x3);
    assert_eq!(s.graphics.ui_scale_pct, 125);
    assert_eq!(s.audio.master_pct, 40);

    // Clicking OptionsResetTabButton resets remaining Graphics defaults without resetting Audio.
    click_entity::<OptionsResetTabButton>(&mut app);
    let s = app.world().resource::<ShellState>().settings();
    assert_eq!(s.graphics.ui_scale_pct, 100);
    assert_eq!(s.audio.master_pct, 40);

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn controls_rebind_capture_swap_cancel_timeout_clear_triggers_latch_and_deadzone() {
    let (mut app, root) = build_options_app(
        "controls-rebind",
        ShellInitialOverlay::Options,
        SettingsState::neutral(preview_default_settings()),
    );
    let pad = attach_gamepad(&mut app);
    let mut feeder = KeyboardEdgeFeeder::new();
    app.update();

    // Navigate to Controls tab (PageUp wraps from Graphics -> Controls).
    press_key_once(&mut feeder, &mut app, KeyCode::PageUp);
    assert_eq!(
        app.world().resource::<OptionsState>().tab(),
        OptionsTab::Controls
    );

    // Resting negative raw trigger (-1.0) + zero LeftTrigger2 must not falsely capture.
    app.world_mut()
        .resource_mut::<Messages<RawGamepadEvent>>()
        .write_batch([
            RawGamepadEvent::Button(RawGamepadButtonChangedEvent::new(
                pad,
                GamepadButton::LeftTrigger2,
                0.0,
            )),
            RawGamepadEvent::Axis(RawGamepadAxisChangedEvent::new(
                pad,
                GamepadAxis::RightZ,
                -1.0,
            )),
        ]);
    app.update();

    // Focus first Action binding row ("D-Pad Up").
    let up_row = focus_row_by_label(&mut feeder, &mut app, OptionsTab::Controls, "D-Pad Up");
    assert_eq!(
        app.world().resource::<OptionsState>().binding_slot(),
        BindingSlot::Primary
    );

    // Start rebind on Up/Primary, cancel via Escape without closing Options.
    press_key_once(&mut feeder, &mut app, KeyCode::Enter);
    assert!(app.world().resource::<OptionsState>().is_listening());
    assert_eq!(
        app.world().resource::<OptionsState>().status_tone,
        StatusTone::Prompt
    );
    press_key_once(&mut feeder, &mut app, KeyCode::Escape);
    assert!(!app.world().resource::<OptionsState>().is_listening());
    assert!(app.world().resource::<OptionsState>().is_open());

    // Step cooldown (0.15s = ~10 fixed steps of 1/60s), then start rebind and let 5s timeout expire.
    for _ in 0..12 {
        feeder.step(&mut app, &[]).unwrap();
    }
    press_key_once(&mut feeder, &mut app, KeyCode::Enter);
    assert!(app.world().resource::<OptionsState>().is_listening());
    // Bevy's virtual clock caps single-frame delta at 250ms, so step 25 frames of 250ms (> 5s).
    *app.world_mut().resource_mut::<TimeUpdateStrategy>() =
        TimeUpdateStrategy::ManualDuration(Duration::from_millis(250));
    for _ in 0..25 {
        app.update();
    }
    assert!(!app.world().resource::<OptionsState>().is_listening());
    assert_eq!(
        app.world().resource::<OptionsState>().status_tone,
        StatusTone::Error
    );
    assert_eq!(
        app.world().resource::<OptionsState>().status_notice(),
        Some("Rebind timed out.")
    );
    for _ in 0..12 {
        feeder.step(&mut app, &[]).unwrap();
    }

    // Rebind Up/Primary to "Down" key -> swaps so Down becomes Up's old key!
    press_key_once(&mut feeder, &mut app, KeyCode::Enter);
    press_key_once(&mut feeder, &mut app, KeyCode::ArrowDown);
    assert!(!app.world().resource::<OptionsState>().is_listening());
    let s = app.world().resource::<ShellState>().settings();
    assert_eq!(
        s.input.bindings["ui_up"].keys.first().map(String::as_str),
        Some("Down")
    );
    assert_eq!(
        s.input.bindings["ui_down"].keys.first().map(String::as_str),
        Some("Up")
    );
    assert!(format_binding_slot(s, "ui_up", BindingSlot::Primary).starts_with("Down "));
    for _ in 0..12 {
        feeder.step(&mut app, &[]).unwrap();
    }

    // Select Secondary slot via Right arrow, press Enter, capture LeftZ=0.85 even with LeftTrigger2=0.0.
    press_key_once(&mut feeder, &mut app, KeyCode::ArrowRight);
    assert_eq!(
        app.world().resource::<OptionsState>().binding_slot(),
        BindingSlot::Secondary
    );
    press_key_once(&mut feeder, &mut app, KeyCode::Enter);
    assert!(app.world().resource::<OptionsState>().is_listening());
    app.world_mut()
        .resource_mut::<Messages<RawGamepadEvent>>()
        .write_batch([
            RawGamepadEvent::Button(RawGamepadButtonChangedEvent::new(
                pad,
                GamepadButton::LeftTrigger2,
                0.0,
            )),
            RawGamepadEvent::Axis(RawGamepadAxisChangedEvent::new(
                pad,
                GamepadAxis::LeftZ,
                0.85,
            )),
        ]);
    app.update();
    assert!(!app.world().resource::<OptionsState>().is_listening());
    assert!(
        app.world()
            .resource::<ShellState>()
            .settings()
            .input
            .bindings
            .get("ui_up")
            .unwrap()
            .joy_axes
            .contains(&JoyAxisBinding {
                axis: 4,
                positive: true
            })
    );
    app.world_mut()
        .resource_mut::<Messages<RawGamepadEvent>>()
        .write(RawGamepadEvent::Axis(RawGamepadAxisChangedEvent::new(
            pad,
            GamepadAxis::LeftZ,
            0.0,
        )));
    for _ in 0..12 {
        feeder.step(&mut app, &[]).unwrap();
    }

    // Delete clears Secondary slot back to "—".
    press_key_once(&mut feeder, &mut app, KeyCode::Delete);
    assert_eq!(
        format_binding_slot(
            app.world().resource::<ShellState>().settings(),
            "ui_up",
            BindingSlot::Secondary
        ),
        "—"
    );

    // Pre-deflect LeftStickX=0.90 BEFORE pressing Confirm -> latched, then release -> deflect captures!
    app.world_mut()
        .resource_mut::<Messages<RawGamepadEvent>>()
        .write(RawGamepadEvent::Axis(RawGamepadAxisChangedEvent::new(
            pad,
            GamepadAxis::LeftStickX,
            0.90,
        )));
    app.update();
    press_key_once(&mut feeder, &mut app, KeyCode::Enter);
    assert!(
        app.world().resource::<OptionsState>().is_listening(),
        "already-held stick must stay latched instead of self-capturing"
    );
    // Release below 0.35 then deflect again -> captures JoyAxis(0+)!
    app.world_mut()
        .resource_mut::<Messages<RawGamepadEvent>>()
        .write(RawGamepadEvent::Axis(RawGamepadAxisChangedEvent::new(
            pad,
            GamepadAxis::LeftStickX,
            0.10,
        )));
    app.update();
    app.world_mut()
        .resource_mut::<Messages<RawGamepadEvent>>()
        .write(RawGamepadEvent::Axis(RawGamepadAxisChangedEvent::new(
            pad,
            GamepadAxis::LeftStickX,
            0.85,
        )));
    app.update();
    assert!(!app.world().resource::<OptionsState>().is_listening());
    app.world_mut()
        .resource_mut::<Messages<RawGamepadEvent>>()
        .write(RawGamepadEvent::Axis(RawGamepadAxisChangedEvent::new(
            pad,
            GamepadAxis::LeftStickX,
            0.0,
        )));
    for _ in 0..12 {
        feeder.step(&mut app, &[]).unwrap();
    }

    // Rebinding via a gamepad button press captures its canonical ordinal (North -> 3).
    let slot_btn = app
        .world_mut()
        .query::<(Entity, &OptionsBindingSlotButton)>()
        .iter(app.world())
        .find(|(_, b)| b.row == up_row && b.slot == BindingSlot::Secondary)
        .expect("secondary slot button")
        .0;
    click_exact(&mut app, slot_btn);
    assert!(app.world().resource::<OptionsState>().is_listening());
    app.world_mut()
        .resource_mut::<Messages<RawGamepadEvent>>()
        .write(RawGamepadEvent::Button(RawGamepadButtonChangedEvent::new(
            pad,
            GamepadButton::North,
            1.0,
        )));
    app.update();
    assert!(!app.world().resource::<OptionsState>().is_listening());
    assert!(
        app.world()
            .resource::<ShellState>()
            .settings()
            .input
            .bindings
            .get("ui_up")
            .unwrap()
            .joy_buttons
            .contains(&3)
    );
    app.world_mut()
        .resource_mut::<Messages<RawGamepadEvent>>()
        .write(RawGamepadEvent::Button(RawGamepadButtonChangedEvent::new(
            pad,
            GamepadButton::North,
            0.0,
        )));
    app.update();

    // Deadzone meter updates live with stick magnitude crossing 20% threshold.
    app.world_mut()
        .resource_mut::<Messages<RawGamepadEvent>>()
        .write(RawGamepadEvent::Axis(RawGamepadAxisChangedEvent::new(
            pad,
            GamepadAxis::LeftStickX,
            0.50,
        )));
    app.update();
    let dz_label = app
        .world_mut()
        .query_filtered::<&Text, With<OptionsDeadzoneLabel>>()
        .single(app.world())
        .expect("dz label")
        .0
        .clone();
    let dz_color = app
        .world_mut()
        .query_filtered::<&BackgroundColor, With<OptionsDeadzoneFill>>()
        .single(app.world())
        .expect("dz fill")
        .0;
    assert!(
        dz_label.contains(" 50%") && dz_label.contains("Threshold 20%"),
        "{dz_label}"
    );
    assert_eq!(dz_color.with_alpha(1.0), TEXT_GOLD);

    app.world_mut()
        .resource_mut::<Messages<RawGamepadEvent>>()
        .write(RawGamepadEvent::Axis(RawGamepadAxisChangedEvent::new(
            pad,
            GamepadAxis::LeftStickX,
            0.10,
        )));
    app.update();
    let dz_color_low = app
        .world_mut()
        .query_filtered::<&BackgroundColor, With<OptionsDeadzoneFill>>()
        .single(app.world())
        .expect("dz fill")
        .0;
    assert_eq!(dz_color_low.with_alpha(1.0), PILL_ON_BG);

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn stationary_cursor_step_buttons_and_close_button() {
    let (mut app, root) = build_options_app(
        "mouse-and-stationary",
        ShellInitialOverlay::Options,
        SettingsState::neutral(preview_default_settings()),
    );
    let mut feeder = KeyboardEdgeFeeder::new();
    app.update();

    // Mark row 3 as hovered WITHOUT CursorMoved -> ArrowDown still moves row 0 -> 1.
    let row3_entity = app
        .world_mut()
        .query::<(Entity, &OptionsRowButton)>()
        .iter(app.world())
        .find(|(_, b)| b.0 == 3)
        .expect("row 3")
        .0;
    app.world_mut()
        .entity_mut(row3_entity)
        .get_mut::<RelativeCursorPosition>()
        .unwrap()
        .cursor_over = true;
    press_key_once(&mut feeder, &mut app, KeyCode::ArrowDown);
    assert_eq!(app.world().resource::<OptionsState>().focused_row(), 1);

    // Click `>` step button on "Aspect Mode" -> updates value in place without respawning.
    let aspect_row = focus_row_by_label(&mut feeder, &mut app, OptionsTab::Graphics, "Aspect Mode");
    let step_right = app
        .world_mut()
        .query::<(Entity, &OptionsRowStepButton)>()
        .iter(app.world())
        .find(|(_, s)| s.row == aspect_row && s.delta == 1)
        .expect("step button")
        .0;
    click_exact(&mut app, step_right);
    assert!(
        app.world().entities().contains(step_right),
        "step button must update in place without respawning"
    );
    assert_eq!(
        app.world()
            .resource::<ShellState>()
            .settings()
            .graphics
            .aspect_mode,
        AspectMode::WidescreenField
    );

    // Click Close button -> closes Options cleanly.
    click_entity::<OptionsCloseButton>(&mut app);
    assert!(!app.world().resource::<ShellState>().options_open());
    assert!(!app.world().resource::<OptionsState>().is_open());

    fs::remove_dir_all(&root).unwrap();
}
