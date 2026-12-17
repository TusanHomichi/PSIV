use super::*;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bevy::camera::visibility::RenderLayers;
use bevy::input::InputPlugin;
use bevy::prelude::*;
use bevy::time::{TimePlugin, TimeUpdateStrategy};
use bevy::window::{PrimaryWindow, WindowResolution};
use kit_bevy_host::{AdapterPolicy, DEFAULT_FIXED_HZ, KeyboardEdgeFeeder};
use psiv_runtime::{Button, Pad, Session, TitlePhase};
use psiv_shell::pause_model::{PauseItem, PauseView};

use crate::controls::default_sandbox_pack;
use crate::isolation::IsolatedPaths;
use crate::session_host::{
    BootConfig, DisplayPath, PsivSessionResource, build_display_app, install_session_schedules,
};
use crate::windowed::{
    WindowedExitReason, WindowedOutcome, WindowedRuntimeState, apply_window_settings_to_session,
    install_window_policies, install_windowed_present_systems, preview_default_settings,
    validate_sandbox_pack,
};

fn unique_temp(label: &str) -> PathBuf {
    fs::canonicalize(std::env::temp_dir())
        .unwrap()
        .join(format!(
            "psiv-bevy-shell-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system clock")
                .as_nanos()
        ))
}

fn sandbox_slot0_bytes(pack: &Path) -> Vec<u8> {
    let data = psiv_data::GameData::load(pack).unwrap();
    let battles = psiv_data::BattleFiles::load(pack).unwrap();
    Session::start(data)
        .with_battles(battles)
        .field()
        .unwrap()
        .snapshot_sram_bytes()
        .unwrap()
}

fn build_shell_test_app(
    scratch_label: &str,
    start_at_title: bool,
    open_pause_drawer: bool,
    seed_slot_0: Option<&Path>,
) -> (App, PathBuf, Arc<Mutex<WindowedOutcome>>) {
    let root = unique_temp(scratch_label);
    fs::create_dir_all(&root).unwrap();
    let scratch = root.join("scratch");
    let pack = default_sandbox_pack();
    validate_sandbox_pack(&pack).expect("sandbox pack");
    let paths =
        IsolatedPaths::create_seeded(&pack, &scratch, seed_slot_0).expect("isolated scratch");
    let settings = preview_default_settings();
    let boot = BootConfig {
        pack_dir: paths.pack_dir().to_path_buf(),
        scratch_dir: paths.scratch_dir().to_path_buf(),
        start_at_title,
        enable_battles: true,
        mount_battle_stage: true,
        attach_save_store: true,
        seed_slot_0: seed_slot_0.map(Path::to_path_buf),
        display_path: DisplayPath::LivePlanes,
    };
    let mut resource = PsivSessionResource::load(&boot, &paths).expect("load sandbox");
    apply_window_settings_to_session(&mut resource, &settings);

    let mut app = build_display_app(resource, DisplayPath::LivePlanes, |app, _, _| {
        app.add_plugins((TimePlugin, InputPlugin))
            .insert_resource(Time::<Fixed>::from_hz(DEFAULT_FIXED_HZ))
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
                17,
            )))
            .init_resource::<Assets<Image>>();
        app.world_mut().spawn((
            Window {
                resolution: WindowResolution::new(960, 672),
                focused: true,
                ..default()
            },
            PrimaryWindow,
        ));
        Ok(())
    })
    .expect("display app");
    install_session_schedules(&mut app, DisplayPath::LivePlanes);
    install_window_policies(&mut app, &settings, None);
    install_shell(&mut app, settings, open_pause_drawer);

    let outcome = Arc::new(Mutex::new(WindowedOutcome::default()));
    let runtime = WindowedRuntimeState::new(AdapterPolicy::Auto, None, None, Arc::clone(&outcome));
    install_windowed_present_systems(&mut app, runtime);

    (app, root, outcome)
}

fn press_key_once(feeder: &mut KeyboardEdgeFeeder, app: &mut App, code: KeyCode) {
    feeder.step(app, &[code]).unwrap();
    feeder.step(app, &[]).unwrap();
}

#[test]
fn escape_pause_gating_respects_title_slots_and_field_camp() {
    let seed_root = unique_temp("seed");
    fs::create_dir_all(&seed_root).unwrap();
    let seed_path = seed_root.join("slot_0.sram");
    fs::write(&seed_path, sandbox_slot0_bytes(&default_sandbox_pack())).unwrap();

    let (mut app, root, _) = build_shell_test_app("gating", true, false, Some(&seed_path));
    let mut feeder = KeyboardEdgeFeeder::new();
    app.update();

    assert_eq!(
        app.world()
            .resource::<PsivSessionResource>()
            .session()
            .title()
            .map(|t| t.phase),
        Some(TitlePhase::Sega)
    );
    assert!(!app.world().resource::<ShellState>().pause_drawer_open());

    // Escape opens Pause on early title phases (Sega / Reveal / PressStart / Menu).
    press_key_once(&mut feeder, &mut app, KeyCode::Escape);
    assert!(app.world().resource::<ShellState>().pause_drawer_open());

    // Closing via Escape preserves gameplay pause on the closing frame + grace frame,
    // then resumes stepping on the following frame.
    let steps_before_close = app.world().resource::<PsivSessionResource>().clock().steps;
    feeder.step(&mut app, &[KeyCode::Escape]).unwrap();
    assert!(!app.world().resource::<ShellState>().pause_drawer_open());
    assert_eq!(
        app.world().resource::<PsivSessionResource>().clock().steps,
        steps_before_close
    );
    feeder.step(&mut app, &[]).unwrap();
    assert_eq!(
        app.world().resource::<PsivSessionResource>().clock().steps,
        steps_before_close
    );
    feeder.step(&mut app, &[]).unwrap();
    assert!(app.world().resource::<PsivSessionResource>().clock().steps > steps_before_close);

    // Advance Title into SaveOptions menu and confirm CONTINUE into Slots.
    while app
        .world()
        .resource::<PsivSessionResource>()
        .session()
        .title()
        .is_some_and(|t| t.phase != TitlePhase::Menu)
    {
        let phase = app
            .world()
            .resource::<PsivSessionResource>()
            .session()
            .title()
            .map(|t| t.phase);
        let pad = if phase == Some(TitlePhase::PressStart) {
            Pad::new(Button::Speak)
        } else {
            Pad::NEUTRAL
        };
        app.world_mut()
            .resource_mut::<PsivSessionResource>()
            .step_with_pad(pad);
    }
    app.world_mut()
        .resource_mut::<PsivSessionResource>()
        .step_with_pad(Pad::NEUTRAL);
    app.world_mut()
        .resource_mut::<PsivSessionResource>()
        .step_with_pad(Pad::new(Button::Speak));
    assert_eq!(
        app.world()
            .resource::<PsivSessionResource>()
            .session()
            .title()
            .map(|t| t.phase),
        Some(TitlePhase::Slots)
    );
    press_key_once(&mut feeder, &mut app, KeyCode::Escape);
    assert!(
        !app.world().resource::<ShellState>().pause_drawer_open(),
        "Escape on Title Slots must pass through to retail cancel"
    );

    // Direct field boot allows Escape -> Pause on free field, and blocks it when Camp opens.
    let (mut field_app, field_root, _) = build_shell_test_app("field-camp", false, false, None);
    let mut field_feeder = KeyboardEdgeFeeder::new();
    field_app.update();
    field_app.update();
    assert!(can_open_pause_from_session(
        field_app.world().resource::<PsivSessionResource>()
    ));
    field_app
        .world_mut()
        .resource_mut::<PsivSessionResource>()
        .step_with_pad(Pad::new(Button::Camp));
    assert!(!can_open_pause_from_session(
        field_app.world().resource::<PsivSessionResource>()
    ));
    press_key_once(&mut field_feeder, &mut field_app, KeyCode::Escape);
    assert!(
        !field_app
            .world()
            .resource::<ShellState>()
            .pause_drawer_open()
    );

    fs::remove_dir_all(&seed_root).unwrap();
    fs::remove_dir_all(&root).unwrap();
    fs::remove_dir_all(&field_root).unwrap();
}

#[test]
fn pause_drawer_pauses_fixed_steps_navigates_returns_to_title_and_quits() {
    let (mut app, root, outcome) = build_shell_test_app("flow", false, true, None);
    let mut feeder = KeyboardEdgeFeeder::new();
    app.update();
    app.update();

    assert!(app.world().resource::<ShellState>().pause_drawer_visible());
    assert_eq!(
        app.world().resource::<PsivSessionResource>().clock().steps,
        0
    );
    assert_eq!(outcome.lock().unwrap().shell_drawer_frames, 2);

    // Root should be Display::Flex and ShellUiCamera must live on SHELL_UI_RENDER_LAYER.
    let root_display = app
        .world_mut()
        .query_filtered::<&Node, With<PauseDrawerRoot>>()
        .single(app.world())
        .expect("root node")
        .display;
    assert_eq!(root_display, Display::Flex);
    let ui_cam_layer = app
        .world_mut()
        .query_filtered::<&RenderLayers, With<ShellUiCamera>>()
        .single(app.world())
        .expect("shell ui camera");
    assert!(ui_cam_layer.intersects(&RenderLayers::layer(SHELL_UI_RENDER_LAYER)));

    // Wrap up from Resume (0) -> Quit (6) -> ReturnToTitle (5), then down 3 -> Options (1).
    press_key_once(&mut feeder, &mut app, KeyCode::ArrowUp);
    assert_eq!(
        app.world()
            .resource::<ShellState>()
            .pause_state()
            .selected_item(),
        PauseItem::Quit
    );
    press_key_once(&mut feeder, &mut app, KeyCode::ArrowUp);
    assert_eq!(
        app.world()
            .resource::<ShellState>()
            .pause_state()
            .selected_item(),
        PauseItem::ReturnToTitle
    );

    // Selecting Options (1) sets status_notice instead of closing silently.
    press_key_once(&mut feeder, &mut app, KeyCode::ArrowDown);
    press_key_once(&mut feeder, &mut app, KeyCode::ArrowDown);
    press_key_once(&mut feeder, &mut app, KeyCode::ArrowDown);
    assert_eq!(
        app.world()
            .resource::<ShellState>()
            .pause_state()
            .selected_item(),
        PauseItem::Options
    );
    press_key_once(&mut feeder, &mut app, KeyCode::Enter);
    assert!(
        app.world()
            .resource::<ShellState>()
            .status_notice()
            .is_some()
    );
    assert!(app.world().resource::<ShellState>().pause_drawer_open());

    // Move to ControlsLegend (3) and Enter, then exit back via Escape.
    press_key_once(&mut feeder, &mut app, KeyCode::ArrowDown);
    press_key_once(&mut feeder, &mut app, KeyCode::ArrowDown);
    assert_eq!(
        app.world()
            .resource::<ShellState>()
            .pause_state()
            .selected_item(),
        PauseItem::ControlsLegend
    );
    press_key_once(&mut feeder, &mut app, KeyCode::Enter);
    assert_eq!(
        app.world().resource::<ShellState>().pause_state().view,
        PauseView::ControlsLegend
    );
    press_key_once(&mut feeder, &mut app, KeyCode::Escape);
    assert_eq!(
        app.world().resource::<ShellState>().pause_state().view,
        PauseView::Menu
    );

    // Navigate to ReturnToTitle (5) -> confirm Return to Title -> session restores Title screen.
    press_key_once(&mut feeder, &mut app, KeyCode::ArrowDown);
    press_key_once(&mut feeder, &mut app, KeyCode::ArrowDown);
    assert_eq!(
        app.world()
            .resource::<ShellState>()
            .pause_state()
            .selected_item(),
        PauseItem::ReturnToTitle
    );
    press_key_once(&mut feeder, &mut app, KeyCode::Enter);
    assert_eq!(
        app.world().resource::<ShellState>().pause_state().view,
        PauseView::ConfirmReturnToTitle
    );
    press_key_once(&mut feeder, &mut app, KeyCode::ArrowRight);
    assert_eq!(
        app.world()
            .resource::<ShellState>()
            .pause_state()
            .confirm_selected,
        1
    );
    press_key_once(&mut feeder, &mut app, KeyCode::Enter);
    assert!(!app.world().resource::<ShellState>().pause_drawer_open());
    assert!(
        app.world()
            .resource::<PsivSessionResource>()
            .session()
            .title()
            .is_some()
    );

    // Wait out 2-frame grace, re-open with F10, move up to Quit, press Enter -> ShellQuit.
    app.update();
    app.update();
    press_key_once(&mut feeder, &mut app, KeyCode::F10);
    assert!(app.world().resource::<ShellState>().pause_drawer_open());
    press_key_once(&mut feeder, &mut app, KeyCode::ArrowUp);
    assert_eq!(
        app.world()
            .resource::<ShellState>()
            .pause_state()
            .selected_item(),
        PauseItem::Quit
    );
    press_key_once(&mut feeder, &mut app, KeyCode::Enter);
    assert_eq!(
        outcome.lock().unwrap().exit_reason,
        Some(WindowedExitReason::ShellQuit)
    );
    assert_eq!(app.should_exit(), Some(AppExit::Success));

    fs::remove_dir_all(&root).unwrap();
}
