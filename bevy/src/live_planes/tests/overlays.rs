use super::*;

use psiv_frame::display::{PresentationStyle, poison_flash_color};

use crate::bevy_host::HostTelemetry;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Owner {
    Field,
    Stage,
}

#[derive(Clone, Copy)]
struct LayerBaseline {
    telemetry: HostTelemetry,
    planes: [Entity; 5],
    transitions: [Entity; WIPE_RECTS],
}

impl LayerBaseline {
    fn capture(app: &App) -> Self {
        let e = *app.world().resource::<LivePlaneEntities>();
        Self {
            telemetry: collect_telemetry(app),
            planes: [e.camera, e.picture, e.field, e.stage, e.window],
            transitions: e.transitions,
        }
    }

    fn check(self, app: &mut App, owner: Owner, expect_poison: bool, label: &str) {
        let clock = read_sim_clock(app.world());
        let mut options = session(app).render_options();
        for style in [
            PresentationStyle::Retail,
            PresentationStyle::ReduceFlashes,
            PresentationStyle::Retail,
        ] {
            options.style = style;
            session_mut(app).set_render_options(options);
            let passes = snapshot_live_planes(app.world()).counters.sync_passes;
            sync_live_planes_in_world(app.world_mut())
                .unwrap_or_else(|err| panic!("{label} ({style:?}): sync failed: {err}"));

            let state = session(app);
            assert_eq!(
                state.presenter().display_overlays(state.session(), style),
                DisplayOverlays {
                    poison_flash: expect_poison.then(|| poison_flash_color(style)),
                    display_off: None,
                },
                "{label} ({style:?}): display_overlays"
            );
            assert_eq!(state.latched_step_error(), None, "{label} ({style:?})");

            let snap = snapshot_live_planes(app.world());
            assert_eq!(snap.counters.sync_passes, passes + 1, "{label}");
            assert_eq!(snap.field_visible, owner == Owner::Field, "{label}");
            assert_eq!(snap.stage_visible, owner == Owner::Stage, "{label}");
            assert!(!snap.window_visible && !snap.picture_visible, "{label}");
            assert_eq!(snap.poison_flash_visible, expect_poison, "{label}");
            assert!(!snap.display_off_visible, "{label}");
            assert_eq!(read_sim_clock(app.world()), clock, "{label}: sim clock");

            let now = Self::capture(app);
            assert_eq!(now.telemetry, self.telemetry, "{label}: telemetry");
            assert_eq!(now.planes, self.planes, "{label}: plane entities");
            assert_eq!(now.transitions, self.transitions, "{label}: cover entities");
        }
    }
}

fn session(app: &App) -> &PsivSessionResource {
    app.world().resource::<PsivSessionResource>()
}

fn session_mut(app: &mut App) -> Mut<'_, PsivSessionResource> {
    app.world_mut().resource_mut::<PsivSessionResource>()
}

fn defeat_frame(app: &App) -> Option<u16> {
    session(app).session().battle_game_over().map(|(_, f)| f)
}

fn copy_dir_all(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let target = dst.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir_all(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn lethal_sandbox_pack(dst: &Path) {
    copy_dir_all(&crate::controls::default_sandbox_pack(), dst);
    let path = dst.join("battle/enemies.json");
    let mut enemies: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let slime = &mut enemies["enemies"][0];
    slime["hp"] = json!(999);
    let stats = &mut slime["stats"];
    stats["strength"] = json!(200);
    stats["agility"] = json!(255);
    stats["dexterity"] = json!(255);
    stats["attack"] = json!(500);
    stats["defense"] = json!(500);
    fs::write(&path, serde_json::to_vec_pretty(&enemies).unwrap()).unwrap();
}

fn step_neutral(app: &mut App, ticks: usize) {
    for _ in 0..ticks {
        session_mut(app).step_with_pad(Pad::NEUTRAL);
    }
}

fn inject_poison_flash(app: &mut App) {
    let mut state = session_mut(app);
    let mut frame = RuntimeFrame::default();
    frame.mode = FrameMode::Field;
    frame.events.push(RuntimeEvent::FieldPoisonFlash);
    state.observe_synthetic_frame_for_test(frame);
    let effects = state.last_effects().expect("synthetic flash effects");
    assert!(effects.errors.is_empty(), "errors: {:?}", effects.errors);
    assert!(effects.poison_flashed && state.presenter().display().poison_flash());
}

fn assert_defeat_tick(app: &mut App, base: LayerBaseline, tick: u16, mode: FrameMode) {
    assert_eq!(defeat_frame(app), Some(tick));
    assert_eq!(session(app).last_frame_mode(), Some(mode));
    assert!(session(app).presenter().stage().holding_game_over());
    assert!(!session(app).presenter().display().poison_flash());

    base.check(app, Owner::Stage, false, &format!("defeat {tick} base"));
    inject_poison_flash(app);
    assert_eq!(defeat_frame(app), Some(tick));
    base.check(app, Owner::Stage, false, &format!("defeat {tick} flash"));
}

#[test]
fn live_field_poison_flash_reaches_screen_and_hides_for_battle_defeat_and_title() {
    let root = unique_scratch("poison-overlays");
    let pack = root.join("pack");
    lethal_sandbox_pack(&pack);
    let scratch = root.join("run");
    let paths = IsolatedPaths::create(&pack, &scratch).unwrap();
    let cfg = BootConfig {
        pack_dir: pack,
        scratch_dir: scratch,
        start_at_title: false,
        enable_battles: true,
        mount_battle_stage: true,
        attach_save_store: false,
        seed_slot_0: None,
        display_path: DisplayPath::LivePlanes,
    };
    let mut app = build_non_gpu_live_app(&cfg, &paths);
    let base = LayerBaseline::capture(&app);
    let speak = Pad::new(Button::Speak);

    step_neutral(&mut app, 24);
    assert!(session(&app).presenter().display().transition().is_none());
    base.check(&mut app, Owner::Field, false, "field idle");

    // Positive control: a live field flash reaches the screen under both styles
    // and clears automatically on the next neutral field tick.
    inject_poison_flash(&mut app);
    base.check(&mut app, Owner::Field, true, "field flash");
    step_neutral(&mut app, 1);
    assert!(!session(&app).presenter().display().poison_flash());
    base.check(&mut app, Owner::Field, false, "field post-flash");

    // Re-arm on screen, then enter mounted active battle: reused layers clear
    // immediately and keep a fresh live poison flash hidden.
    inject_poison_flash(&mut app);
    base.check(&mut app, Owner::Field, true, "field before battle");
    session_mut(&mut app).start_mounted_debug_battle_for_test(0);
    assert!(session(&app).session().battle_active() && session(&app).presenter().battle_active());
    assert!(!session(&app).presenter().stage().holding_game_over());
    base.check(&mut app, Owner::Stage, false, "battle clears flash");
    inject_poison_flash(&mut app);
    base.check(&mut app, Owner::Stage, false, "battle hides flash");

    // Drive the lethal battle to defeat hold ticks 0 (`Battle`) and 1 (`GameOver`).
    let (mut press, mut defeated) = (false, false);
    for _ in 0..800 {
        let stage = session(&app).presenter().stage();
        press = stage.view().is_some_and(|v| v.ready) && !press;
        session_mut(&mut app).step_with_pad(if press { speak } else { Pad::NEUTRAL });
        let state = session(&app);
        let effects = state.last_effects().expect("battle step effects");
        assert!(effects.battle.fault.is_none() && effects.battle.error.is_none());
        if state.session().game_over_active() {
            defeated = true;
            break;
        }
    }
    assert!(defeated, "lethal slime must defeat the party");
    assert_defeat_tick(&mut app, base, 0, FrameMode::Battle);
    step_neutral(&mut app, 1);
    assert_defeat_tick(&mut app, base, 1, FrameMode::GameOver);

    // Finish the defeat fade (ticks 2..=14) to restore Title and verify Title
    // keeps a live poison flash hidden even after teardown settles.
    step_neutral(&mut app, 13);
    let state = session(&app);
    assert!(state.last_effects().is_some_and(|e| e.title_restored));
    assert!(state.session().title().is_some() && !state.presenter().battle_active());
    base.check(&mut app, Owner::Stage, false, "title baseline");
    assert!(snapshot_live_planes(app.world()).title_art_loaded);
    inject_poison_flash(&mut app);
    base.check(&mut app, Owner::Stage, false, "title hides flash");
    assert!(snapshot_live_planes(app.world()).title_art_loaded);

    // Re-enter Field from Title and prove the reused layer shows a live flash again.
    for step in 0..16 {
        if session(&app).session().title().is_none() {
            break;
        }
        session_mut(&mut app).step_with_pad(if step % 2 == 1 { speak } else { Pad::NEUTRAL });
    }
    assert!(session(&app).session().title().is_none());
    step_neutral(&mut app, 24);
    base.check(&mut app, Owner::Field, false, "field restarted");
    assert!(!snapshot_live_planes(app.world()).title_art_loaded);
    inject_poison_flash(&mut app);
    base.check(&mut app, Owner::Field, true, "field flash again");

    fs::remove_dir_all(&root).unwrap();
}
