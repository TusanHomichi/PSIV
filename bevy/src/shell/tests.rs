use super::*;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bevy::camera::visibility::RenderLayers;
use bevy::input::mouse::{MouseButtonInput, MouseScrollUnit, MouseWheel};
use bevy::input::touch::TouchPhase;
use bevy::input::{ButtonState, InputPlugin};
use bevy::prelude::*;
use bevy::time::{TimePlugin, TimeUpdateStrategy};
use bevy::ui::RelativeCursorPosition;
use bevy::window::{CursorMoved, PrimaryWindow, WindowResolution};
use kit_bevy_host::{AdapterPolicy, DEFAULT_FIXED_HZ, KeyboardEdgeFeeder};
use psiv_runtime::{Button, Pad, Session, TitlePhase};
use psiv_shell::pause_model::{PauseItem, PauseView};

use crate::controls::default_sandbox_pack;
use crate::isolation::IsolatedPaths;
use crate::session_host::{
    BootConfig, DisplayPath, PsivSessionResource, build_display_app, install_session_schedules,
};
use crate::windowed::{
    SettingsState, WindowedExitReason, WindowedOutcome, WindowedRuntimeState,
    apply_window_settings_to_session, install_window_policies, install_windowed_present_systems,
    preview_default_settings, validate_sandbox_pack,
};

pub(super) fn unique_temp(label: &str) -> PathBuf {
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

pub(super) fn build_shell_test_app_with_settings(
    scratch_label: &str,
    start_at_title: bool,
    initial_overlay: ShellInitialOverlay,
    settings_state: SettingsState,
    seed_slot_0: Option<&Path>,
) -> (App, PathBuf, Arc<Mutex<WindowedOutcome>>) {
    build_shell_test_app_with_mods(
        scratch_label,
        start_at_title,
        initial_overlay,
        settings_state,
        seed_slot_0,
        None,
    )
}

pub(super) fn build_shell_test_app_with_mods(
    scratch_label: &str,
    start_at_title: bool,
    initial_overlay: ShellInitialOverlay,
    settings_state: SettingsState,
    seed_slot_0: Option<&Path>,
    mod_title_state: Option<psiv_shell::mod_ui::ModTitleState>,
) -> (App, PathBuf, Arc<Mutex<WindowedOutcome>>) {
    let root = unique_temp(scratch_label);
    fs::create_dir_all(&root).unwrap();
    let scratch = root.join("scratch");
    let pack = default_sandbox_pack();
    validate_sandbox_pack(&pack).expect("sandbox pack");
    let paths =
        IsolatedPaths::create_seeded(&pack, &scratch, seed_slot_0).expect("isolated scratch");
    let settings = settings_state.settings().clone();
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
    install_window_policies(&mut app, settings_state, None);
    install_shell(&mut app, settings, initial_overlay, mod_title_state);

    let outcome = Arc::new(Mutex::new(WindowedOutcome::default()));
    let runtime = WindowedRuntimeState::new(AdapterPolicy::Auto, None, None, Arc::clone(&outcome));
    install_windowed_present_systems(&mut app, runtime);

    (app, root, outcome)
}

fn build_shell_test_app(
    scratch_label: &str,
    start_at_title: bool,
    initial_overlay: ShellInitialOverlay,
    seed_slot_0: Option<&Path>,
) -> (App, PathBuf, Arc<Mutex<WindowedOutcome>>) {
    build_shell_test_app_with_settings(
        scratch_label,
        start_at_title,
        initial_overlay,
        SettingsState::neutral(preview_default_settings()),
        seed_slot_0,
    )
}

pub(super) fn press_key_once(feeder: &mut KeyboardEdgeFeeder, app: &mut App, code: KeyCode) {
    feeder.step(app, &[code]).unwrap();
    feeder.step(app, &[]).unwrap();
}

#[test]
fn escape_pause_gating_respects_title_slots_and_field_camp() {
    let seed_root = unique_temp("seed");
    fs::create_dir_all(&seed_root).unwrap();
    let seed_path = seed_root.join("slot_0.sram");
    fs::write(&seed_path, sandbox_slot0_bytes(&default_sandbox_pack())).unwrap();

    let (mut app, root, _) =
        build_shell_test_app("gating", true, ShellInitialOverlay::None, Some(&seed_path));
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
    let (mut field_app, field_root, _) =
        build_shell_test_app("field-camp", false, ShellInitialOverlay::None, None);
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
    let (mut app, root, outcome) =
        build_shell_test_app("flow", false, ShellInitialOverlay::Pause, None);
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

    // Selecting Options (1) opens the Options overlay over Pause and hides PauseDrawerRoot,
    // then Escape pops back to Pause in one step.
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
    assert!(app.world().resource::<ShellState>().options_open());
    assert!(app.world().resource::<OptionsState>().is_open());
    assert!(!app.world().resource::<ShellState>().pause_drawer_visible());
    let pause_display = app
        .world_mut()
        .query_filtered::<&Node, With<PauseDrawerRoot>>()
        .single(app.world())
        .expect("pause root")
        .display;
    let options_display = app
        .world_mut()
        .query_filtered::<&Node, With<OptionsOverlayRoot>>()
        .single(app.world())
        .expect("options root")
        .display;
    assert_eq!(pause_display, Display::None);
    assert_eq!(options_display, Display::Flex);

    press_key_once(&mut feeder, &mut app, KeyCode::Escape);
    assert!(!app.world().resource::<ShellState>().options_open());
    assert!(app.world().resource::<ShellState>().pause_drawer_visible());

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
    assert_eq!(
        app.world()
            .resource::<PsivSessionResource>()
            .last_effects()
            .expect("return_to_title effects")
            .audio,
        vec![psiv_frame::presenter::HostAudio::Play(0xFB)]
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

fn sorted_menu_buttons(world: &mut World) -> Vec<(usize, Entity, BackgroundColor, BorderColor)> {
    let mut rows = world
        .query::<(Entity, &PauseMenuButton, &BackgroundColor, &BorderColor)>()
        .iter(world)
        .map(|(entity, btn, bg, border)| (btn.0, entity, *bg, *border))
        .collect::<Vec<_>>();
    rows.sort_by_key(|row| row.0);
    rows
}

#[test]
fn stationary_cursor_does_not_hijack_keyboard_nav_or_respawn_buttons() {
    let (mut app, root, _) =
        build_shell_test_app("hover-nav", false, ShellInitialOverlay::Pause, None);
    let mut feeder = KeyboardEdgeFeeder::new();
    app.update();

    let initial_rows = sorted_menu_buttons(app.world_mut());
    assert_eq!(initial_rows.len(), 7);
    let initial_entities: Vec<(usize, Entity)> =
        initial_rows.iter().map(|(i, e, _, _)| (*i, *e)).collect();

    // Simulate a mouse pointer sitting over row 0 (Resume) without emitting CursorMoved.
    let resume_entity = initial_rows[0].1;
    app.world_mut()
        .entity_mut(resume_entity)
        .get_mut::<RelativeCursorPosition>()
        .expect("cursor component")
        .cursor_over = true;

    // Keyboard ArrowDown moves to Options and preserves existing row entities (in-place focus).
    press_key_once(&mut feeder, &mut app, KeyCode::ArrowDown);
    feeder.step(&mut app, &[]).unwrap();
    assert_eq!(
        app.world()
            .resource::<ShellState>()
            .pause_state()
            .selected_item(),
        PauseItem::Options
    );
    let after_down = sorted_menu_buttons(app.world_mut());
    let after_down_entities: Vec<(usize, Entity)> =
        after_down.iter().map(|(i, e, _, _)| (*i, *e)).collect();
    assert_eq!(after_down_entities, initial_entities);
    assert_eq!(after_down[0].2.0, GLASS_SURFACE);
    assert_eq!(after_down[0].3, BorderColor::all(BORDER_GLASS));
    assert_eq!(after_down[1].2.0, GLASS_SURFACE_FOCUS);
    assert_eq!(after_down[1].3, BorderColor::all(BORDER_FOCUS));
    let desc_text = app
        .world_mut()
        .query_filtered::<&Text, With<PauseDescriptionText>>()
        .single(app.world())
        .expect("description text")
        .0
        .clone();
    assert_eq!(desc_text, PauseItem::Options.description());

    // Move down 3 more to Screenshot while stationary cursor leaves Pause open.
    press_key_once(&mut feeder, &mut app, KeyCode::ArrowDown);
    press_key_once(&mut feeder, &mut app, KeyCode::ArrowDown);
    press_key_once(&mut feeder, &mut app, KeyCode::ArrowDown);
    feeder.step(&mut app, &[]).unwrap();
    assert_eq!(
        app.world()
            .resource::<ShellState>()
            .pause_state()
            .selected_item(),
        PauseItem::Screenshot
    );
    let after_nav = sorted_menu_buttons(app.world_mut());
    assert_eq!(
        after_nav
            .iter()
            .map(|(i, e, _, _)| (*i, *e))
            .collect::<Vec<_>>(),
        initial_entities
    );

    // An actual pointer motion event selects the hovered row in place.
    let win = app
        .world_mut()
        .query_filtered::<Entity, With<PrimaryWindow>>()
        .single(app.world())
        .expect("primary window");
    app.world_mut().write_message(CursorMoved {
        window: win,
        position: Vec2::new(40.0, 40.0),
        delta: Some(Vec2::new(2.0, 0.0)),
    });
    feeder.step(&mut app, &[]).unwrap();
    assert_eq!(
        app.world()
            .resource::<ShellState>()
            .pause_state()
            .selected_item(),
        PauseItem::Resume
    );
    assert!(
        app.world()
            .resource::<ShellState>()
            .status_notice()
            .is_none()
    );
    let after_move = sorted_menu_buttons(app.world_mut());
    assert_eq!(
        after_move
            .iter()
            .map(|(i, e, _, _)| (*i, *e))
            .collect::<Vec<_>>(),
        initial_entities
    );

    // Selecting Screenshot closes the Pause drawer and queues the deferred screenshot capture.
    for _ in 0..4 {
        press_key_once(&mut feeder, &mut app, KeyCode::ArrowDown);
        feeder.step(&mut app, &[]).unwrap();
    }
    assert_eq!(
        app.world()
            .resource::<ShellState>()
            .pause_state()
            .selected_item(),
        PauseItem::Screenshot
    );
    press_key_once(&mut feeder, &mut app, KeyCode::NumpadEnter);
    feeder.step(&mut app, &[]).unwrap();
    let mut shell = app.world_mut().resource_mut::<ShellState>();
    assert!(!shell.pause_drawer_open());
    assert_eq!(shell.take_pending_screenshot(), Some(2));
    assert!(shell.status_notice().is_none());

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn controls_legend_scrolls_and_mouse_back_button_returns_to_menu() {
    let (mut app, root, _) =
        build_shell_test_app("legend-scroll", false, ShellInitialOverlay::Pause, None);
    let mut feeder = KeyboardEdgeFeeder::new();
    app.update();

    // Navigate to ControlsLegend (row 3) and enter it.
    for _ in 0..3 {
        press_key_once(&mut feeder, &mut app, KeyCode::ArrowDown);
    }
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
    assert_eq!(app.world().resource::<ShellState>().legend_scroll_y(), 0.0);

    // ArrowDown and MouseWheel down increase vertical ScrollPosition; ArrowUp scrolls back.
    press_key_once(&mut feeder, &mut app, KeyCode::ArrowDown);
    assert!(
        (app.world().resource::<ShellState>().legend_scroll_y() - LEGEND_SCROLL_STEP_PX).abs()
            < 1e-4
    );
    let win = app
        .world_mut()
        .query_filtered::<Entity, With<PrimaryWindow>>()
        .single(app.world())
        .expect("primary window");
    app.world_mut().write_message(MouseWheel {
        unit: MouseScrollUnit::Line,
        x: 0.0,
        y: -1.0,
        window: win,
        phase: TouchPhase::Moved,
    });
    feeder.step(&mut app, &[]).unwrap();
    let expected_two_steps = LEGEND_SCROLL_STEP_PX * 2.0;
    assert!(
        (app.world().resource::<ShellState>().legend_scroll_y() - expected_two_steps).abs() < 1e-4
    );
    let scroll_y = app
        .world_mut()
        .query_filtered::<&ScrollPosition, With<PauseLegendScroll>>()
        .single(app.world())
        .expect("legend scroll node")
        .y;
    assert!((scroll_y - expected_two_steps).abs() < 1e-4);

    press_key_once(&mut feeder, &mut app, KeyCode::ArrowUp);
    assert!(
        (app.world().resource::<ShellState>().legend_scroll_y() - LEGEND_SCROLL_STEP_PX).abs()
            < 1e-4
    );

    // Clicking PauseBackButton returns to the Pause menu even without keyboard input.
    let back_entity = app
        .world_mut()
        .query_filtered::<Entity, With<PauseBackButton>>()
        .single(app.world())
        .expect("back button");
    app.world_mut()
        .entity_mut(back_entity)
        .get_mut::<RelativeCursorPosition>()
        .expect("back cursor")
        .cursor_over = true;
    app.world_mut().write_message(MouseButtonInput {
        button: MouseButton::Left,
        state: ButtonState::Pressed,
        window: win,
    });
    feeder.step(&mut app, &[]).unwrap();
    assert_eq!(
        app.world().resource::<ShellState>().pause_state().view,
        PauseView::Menu
    );
    app.world_mut().write_message(MouseButtonInput {
        button: MouseButton::Left,
        state: ButtonState::Released,
        window: win,
    });
    feeder.step(&mut app, &[]).unwrap();

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn animated_close_preserves_entities_and_fades_descendants() {
    let (mut app, root, _) =
        build_shell_test_app("fade-close", false, ShellInitialOverlay::Pause, None);
    app.update();

    let before_entities: Vec<(usize, Entity)> = sorted_menu_buttons(app.world_mut())
        .into_iter()
        .map(|(i, e, _, _)| (i, e))
        .collect();
    assert_eq!(before_entities.len(), 7);

    app.world_mut()
        .resource_mut::<ShellState>()
        .close_pause(false);
    // Step ~68 ms out of CLOSE_DURATION_SECS (120 ms) so alpha sits well inside (0, 1).
    for _ in 0..4 {
        app.update();
    }

    let shell = app.world().resource::<ShellState>();
    assert!(shell.pause_drawer_visible());
    let alpha = shell.transition().eased_alpha();
    assert!(
        alpha > 0.05 && alpha < 0.95,
        "unexpected close alpha {alpha}"
    );

    let after_entities: Vec<(usize, Entity)> = sorted_menu_buttons(app.world_mut())
        .into_iter()
        .map(|(i, e, _, _)| (i, e))
        .collect();
    assert_eq!(after_entities, before_entities);

    let (panel_bg, panel_border) = app
        .world_mut()
        .query_filtered::<(&BackgroundColor, &BorderColor), With<PauseDrawerPanel>>()
        .single(app.world())
        .expect("panel");
    assert!(panel_bg.0.alpha() < GLASS_DRAWER_BG.alpha());
    assert!(panel_border.right.alpha() < BORDER_GLASS.alpha());

    let after_rows = sorted_menu_buttons(app.world_mut());
    assert!(after_rows[0].2.0.alpha() < GLASS_SURFACE_FOCUS.alpha());
    assert!(after_rows[0].3.top.alpha() < BORDER_FOCUS.alpha());

    let label_alpha = app
        .world_mut()
        .query_filtered::<&TextColor, With<PauseRowLabel>>()
        .iter(app.world())
        .next()
        .expect("row label")
        .0
        .alpha();
    assert!(label_alpha < 1.0);

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn pause_and_options_subtree_fades_stay_isolated() {
    let (mut app, root, _) =
        build_shell_test_app("fade-isolation", false, ShellInitialOverlay::Pause, None);
    let mut feeder = KeyboardEdgeFeeder::new();
    app.update();

    // Open Options over Pause via F1 (animated open while Pause hides beneath).
    press_key_once(&mut feeder, &mut app, KeyCode::F1);
    assert!(app.world().resource::<OptionsState>().is_visible());
    let opt_panel_alpha = app
        .world_mut()
        .query_filtered::<&BackgroundColor, With<OptionsPanel>>()
        .single(app.world())
        .expect("options panel")
        .0
        .alpha();
    assert!(opt_panel_alpha > 0.05 && opt_panel_alpha < GLASS_DRAWER_BG.alpha());

    // Let Options finish opening to full opacity, then press Escape to start its fade-out.
    for _ in 0..10 {
        feeder.step(&mut app, &[]).unwrap();
    }
    feeder.step(&mut app, &[KeyCode::Escape]).unwrap();
    assert!(!app.world().resource::<ShellState>().options_open());
    assert!(app.world().resource::<OptionsState>().is_visible());
    assert!(app.world().resource::<ShellState>().pause_drawer_visible());
    let pause_alpha_while_opt_fading = app
        .world_mut()
        .query_filtered::<&BackgroundColor, With<PauseDrawerPanel>>()
        .single(app.world())
        .expect("pause panel")
        .0
        .alpha();
    assert!((pause_alpha_while_opt_fading - GLASS_DRAWER_BG.alpha()).abs() < 1e-4);

    // Begin closing Pause while Options continues its own independent fade-out.
    app.world_mut()
        .resource_mut::<ShellState>()
        .close_pause(false);
    feeder.step(&mut app, &[]).unwrap();
    feeder.step(&mut app, &[]).unwrap();
    let pause_alpha = app
        .world()
        .resource::<ShellState>()
        .transition()
        .eased_alpha();
    let opt_alpha = app
        .world()
        .resource::<OptionsState>()
        .transition()
        .eased_alpha();
    assert!(
        (pause_alpha - opt_alpha).abs() > 0.05,
        "expected independent fade curves (pause={pause_alpha}, opt={opt_alpha})"
    );
    let actual_opt_bg_alpha = app
        .world_mut()
        .query_filtered::<&BackgroundColor, With<OptionsPanel>>()
        .single(app.world())
        .expect("options panel")
        .0
        .alpha();
    assert!((actual_opt_bg_alpha - GLASS_DRAWER_BG.alpha() * opt_alpha).abs() < 1e-3);

    fs::remove_dir_all(&root).unwrap();
}
