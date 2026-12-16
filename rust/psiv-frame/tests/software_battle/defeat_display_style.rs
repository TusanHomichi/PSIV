use super::*;

use crate::display_overlays::*;
use psiv_frame::display::display_off_colour;
use psiv_frame::presenter::PresentationState;
use psiv_frame::software::{PresentationStyle, RenderCaches, RenderOptions};
use psiv_runtime::{DialogueAction, DialogueSignal, FrameMode};

fn options(style: PresentationStyle) -> RenderOptions {
    RenderOptions {
        style,
        ..RenderOptions::default()
    }
}

#[test]
fn compose_frame_defeat_hold_matches_render_battle_across_styles_and_ticks_immutably() {
    let scratch = psiv_testkit::scratch_dir("software-battle-compose-defeat-style");
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), scratch.path());
    let enemies_path = scratch.join("battle/enemies.json");
    let mut enemies: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&enemies_path).unwrap()).unwrap();
    let slime = &mut enemies["enemies"][0];
    slime["hp"] = serde_json::json!(999);
    slime["stats"]["strength"] = serde_json::json!(200);
    slime["stats"]["agility"] = serde_json::json!(255);
    slime["stats"]["dexterity"] = serde_json::json!(255);
    slime["stats"]["attack"] = serde_json::json!(500);
    slime["stats"]["defense"] = serde_json::json!(500);
    std::fs::write(&enemies_path, serde_json::to_vec_pretty(&enemies).unwrap()).unwrap();

    let overlay = PackOverlay::base(scratch.path());
    let data = GameData::load(scratch.path()).expect("scratch sandbox loads");
    let renderer = Renderer::load(&data, &overlay).expect("scratch renderer loads");
    let files = BattleFiles::load_overlay(&overlay).expect("scratch battle files load");

    let mut session = Session::start(data).field().expect("scratch field boots");
    session.enable_battles(&files).expect("battles enable");
    let assets = SandboxPictures::new(overlay.clone());
    let stage = Stage::load(&overlay, session.runtime().dialogue_pack()).expect("stage loads");

    let mut state = PresentationState::default();
    state.set_stage(stage);
    let _ = state.enter_field(&session);
    let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
    assert_overlays_suppressed(&state, &session, "field startup before battle");
    // Positive field control: FieldPoisonFlash is exposed on the field before
    // battle starts, then suppressed once battle presentation becomes active.
    trigger_poison_flash(&mut state, &session);
    assert_display_overlays(
        &state,
        &session,
        true,
        None,
        "field with active poison flash before battle",
    );
    let mut caches = RenderCaches::default();

    let start = session.debug_battle(0);
    let start_effects = state.observe_battle_frame(&assets, &session, start);
    assert!(start_effects.battle.updated);
    assert!(state.battle_active() && state.display().poison_flash());
    assert_overlays_suppressed(
        &state,
        &session,
        "active battle start with active poison flash",
    );

    // Advance until defeat hold begins at fade_frame == 0.
    let mut press_toggle = false;
    let mut held_tick0 = None;
    let mut clocks_at_defeat = Vec::new();
    for _ in 0..800 {
        let pad = if state.stage().view().is_some_and(|view| view.ready) {
            press_toggle = !press_toggle;
            if press_toggle {
                Pad::NEUTRAL.with(Button::Speak)
            } else {
                Pad::NEUTRAL
            }
        } else {
            Pad::NEUTRAL
        };
        let effects = state.step(&mut session, pad, &assets);
        assert_eq!(effects.battle.fault, None);
        assert_eq!(effects.battle.error, None);

        if session.game_over_active() {
            assert_eq!(session.battle_game_over().map(|(_, f)| f), Some(0));
            assert_eq!(state.last_observed_mode(), Some(FrameMode::Battle));
            assert!(state.stage().holding_game_over());
            assert_eq!(display_off_colour(session.runtime().cram()), None);
            assert_overlays_suppressed(&state, &session, "defeat hold tick 0");

            let tick_before = state.tick();
            clocks_at_defeat = state.stage().overlay_clocks();
            let snap_before = session_snapshot(&session);

            let retail = renderer
                .compose_frame(
                    &state,
                    &mut caches,
                    &session,
                    &overlay,
                    options(PresentationStyle::Retail),
                )
                .expect("compose_frame draws defeat tick 0 in Retail style");
            let reduced = renderer
                .compose_frame(
                    &state,
                    &mut caches,
                    &session,
                    &overlay,
                    options(PresentationStyle::ReduceFlashes),
                )
                .expect("compose_frame draws defeat tick 0 in ReduceFlashes style");
            let observed = state
                .observed_battle(&session)
                .expect("observed battle handle available on defeat tick 0");
            let direct = renderer
                .render_battle(&observed, state.display())
                .expect("render_battle draws defeat tick 0");

            retail.covered(FULL).unwrap();
            assert_eq!(retail, direct);
            assert_eq!(reduced, retail);
            assert!(retail.rgb().iter().any(|&b| b != 0));
            assert_eq!(state.tick(), tick_before);
            assert_eq!(state.stage().overlay_clocks(), clocks_at_defeat);
            assert_eq!(session_snapshot(&session), snap_before);
            // Suppression control on defeat hold tick 0 (FrameMode::Battle):
            // an active field poison flash stays hidden, and the next tick's
            // begin_tick clears it before fade_tick 1.
            trigger_poison_flash(&mut state, &session);
            assert_overlays_suppressed(
                &state,
                &session,
                "defeat hold tick 0 with active poison flash",
            );
            held_tick0 = Some(retail);
            break;
        }
        assert_overlays_suppressed(&state, &session, "active battle tick");
    }
    let held_tick0 = held_tick0.expect("lethal enemy must defeat the party");

    // Ticks 1..=13 step SceneFadeOut through compose_frame under both styles.
    for fade_tick in 1..=13u16 {
        let effects = state.step(&mut session, Pad::NEUTRAL, &assets);
        assert_eq!(effects.battle.error, None);
        assert!(!effects.battle.closed);
        assert_eq!(session.battle_game_over().map(|(_, f)| f), Some(fade_tick));
        assert_eq!(state.last_observed_mode(), Some(FrameMode::GameOver));
        assert_eq!(display_off_colour(session.runtime().cram()), None);
        assert_overlays_suppressed(&state, &session, "defeat hold fade tick");

        let tick_before = state.tick();
        let retail = renderer
            .compose_frame(
                &state,
                &mut caches,
                &session,
                &overlay,
                options(PresentationStyle::Retail),
            )
            .expect("compose_frame draws defeat hold fade tick in Retail");
        let reduced = renderer
            .compose_frame(
                &state,
                &mut caches,
                &session,
                &overlay,
                options(PresentationStyle::ReduceFlashes),
            )
            .expect("compose_frame draws defeat hold fade tick in ReduceFlashes");
        let observed = state.observed_battle(&session).unwrap();
        let direct = renderer.render_battle(&observed, state.display()).unwrap();

        retail.covered(FULL).unwrap();
        assert_eq!(retail, direct);
        assert_eq!(reduced, retail);
        let level = fade_tick.div_ceil(2).min(7);
        let expected: Vec<u8> = held_tick0
            .rgb()
            .iter()
            .map(|&byte| ((u16::from(byte) * (7 - level) + 3) / 7) as u8)
            .collect();
        assert_eq!(retail.rgb(), expected, "defeat fade tick {fade_tick}");
        assert_eq!(state.tick(), tick_before);
        assert_eq!(state.stage().overlay_clocks(), clocks_at_defeat);
        if fade_tick == 1 {
            // Suppression control on defeat hold tick 1 (FrameMode::GameOver):
            // poison flash stays suppressed while defeat_hold owns the frame.
            trigger_poison_flash(&mut state, &session);
            assert_overlays_suppressed(
                &state,
                &session,
                "defeat hold tick 1 with active poison flash",
            );
        }
        if fade_tick == 13 {
            assert!(retail.rgb().iter().all(|&b| b == 0));
            assert_ne!(retail.rgb(), held_tick0.rgb());
        }
    }

    // Tick 14 restores the title and closes the battle stage.
    let final_effects = state.step(&mut session, Pad::NEUTRAL, &assets);
    assert!(final_effects.title_restored);
    assert!(!state.battle_active());
    assert_overlays_suppressed(&state, &session, "restored title after defeat");
    let title = renderer
        .compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            options(PresentationStyle::ReduceFlashes),
        )
        .expect("restored title composes cleanly");
    title.covered(FULL).unwrap();
    assert!(title.rgb().iter().any(|&b| b != 0));
    trigger_poison_flash(&mut state, &session);
    assert_overlays_suppressed(&state, &session, "restored title with active poison flash");
}

#[test]
fn compose_frame_refuses_retained_red_flash_above_battle_under_both_styles_until_cleared() {
    let renderer = sandbox_renderer();
    let (overlay, mut session) = sandbox_session(true);
    let assets = SandboxPictures::new(overlay.clone());
    let stage = Stage::load(&overlay, session.runtime().dialogue_pack()).expect("stage loads");

    let mut state = PresentationState::default();
    state.set_stage(stage);
    let _ = state.enter_field(&session);
    for _ in 0..20 {
        let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
    }
    let mut caches = RenderCaches::default();

    // Activate CutsceneLayer's RedFlash (6 ticks) via an observed field frame.
    let token = state.begin_tick(Some(session.activity()));
    let mut flash_frame = session.frame(Pad::NEUTRAL);
    flash_frame
        .signals
        .push(DialogueSignal::Action(DialogueAction::ZioEyesRed));
    let _ = state.observe_frame(token, &session, flash_frame, &assets);
    assert!(state.red_flash().active());

    // Enter battle while RedFlash is still active: compose_frame must refuse
    // under both Retail and ReduceFlashes instead of silently dropping it.
    let start = session.debug_battle(0);
    let start_effects = state.observe_battle_frame(&assets, &session, start);
    assert!(start_effects.battle.updated);
    let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
    assert!(state.battle_active());
    assert!(state.red_flash().active());
    assert_overlays_suppressed(
        &state,
        &session,
        "active battle with retained cutscene red flash",
    );

    for style in [PresentationStyle::Retail, PresentationStyle::ReduceFlashes] {
        assert_eq!(
            renderer.compose_frame(&state, &mut caches, &session, &overlay, options(style)),
            Err(Unsupported::Overlay(
                "a retained scene above title or battle"
            )),
            "retained RedFlash above battle must be refused in {style:?}"
        );
    }

    // Positive control: once RedFlash expires, the same battle composes cleanly
    // in both Retail and ReduceFlashes without mutating clocks.
    for _ in 0..8 {
        let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
        if !state.red_flash().active() {
            break;
        }
    }
    assert!(!state.red_flash().active());
    assert_overlays_suppressed(
        &state,
        &session,
        "active battle after cutscene red flash clears",
    );
    let clocks_before = state.stage().overlay_clocks();
    let retail = renderer
        .compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            options(PresentationStyle::Retail),
        )
        .expect("battle composes once RedFlash expires (Retail)");
    let reduced = renderer
        .compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            options(PresentationStyle::ReduceFlashes),
        )
        .expect("battle composes once RedFlash expires (ReduceFlashes)");
    retail.covered(FULL).unwrap();
    assert_eq!(retail, reduced);
    assert_eq!(state.stage().overlay_clocks(), clocks_before);
}
