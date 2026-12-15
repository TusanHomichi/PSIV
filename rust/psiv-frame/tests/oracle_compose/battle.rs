//! Whole-frame composition proofs for all 17 certified battle fixture pairs
//! (`battle-0x88` plus the 16 `PSIV_DEBUG_BATTLE_WINDOW` pairs) through
//! [`PresentationState`], [`RenderCaches`] and [`Renderer::compose_frame`]
//! without Godot or a display (#886), alongside zero-ROM synthetic positive
//! and negative controls against `packs/sandbox/`.
//!
//! Uses the same [`PresentationState`] fixture entry points and
//! [`BattleDriver`] tick dispatch as live `psiv-godot` (`battle/fixtures.rs`,
//! `battle/mod.rs`, `lib.rs`). Local ROM-derived packs (`PSIV_RUNTIME_PACK`)
//! and pinned oracle frames (`PSIV_ORACLE_ROOT`) are optional: missing files
//! skip cleanly, while any present file with mismatched PNG/RGB24 SHA-256 or
//! non-zero RMSE fails.

#[path = "battle/synthetic.rs"]
mod synthetic;

use super::compose_verify::{FULL, PairPin, VerifyReport, load_retail_pack, verify_pair};
use psiv_data::{BattleFiles, GameData, PackOverlay};
use psiv_frame::Frame;
use psiv_frame::battle::setup::{BattleSetup, command_idle_fixture};
use psiv_frame::battle::stage::{BattleDriver, Stage};
use psiv_frame::presenter::PresentationState;
use psiv_frame::software::{RenderCaches, RenderOptions, Renderer, Unsupported};
use psiv_runtime::{Pad, Session};

fn compose(
    renderer: &Renderer,
    state: &PresentationState,
    caches: &mut RenderCaches,
    session: &Session,
    overlay: &PackOverlay,
) -> Result<Frame, Unsupported> {
    renderer.compose_frame(state, caches, session, overlay, RenderOptions::default())
}

pub(super) const BATTLE_0X88: PairPin = PairPin {
    name: "battle-0x88",
    tick: 200,
    frame: 25000,
    path: "oracle/frames/frame_25000.png",
    sha: "761fb241a2360d222fdf1538be1af89b7bfb9cd09376a6157733fd8f71e773c4",
    rgb_sha: Some("a4c865c217887c05be6b68ffbfbc67780338039bf3ba376444af0e72ac05643f"),
    rect: FULL,
};

pub(super) const STATUS: &[PairPin] = &[
    PairPin {
        name: "battle-status",
        tick: 200,
        frame: 25000,
        path: "build/certify/oracle/battle-status/frame_25000.png",
        sha: "f2037c2e7875ab85125a6ce20f392646bdfadd36ad3f0e7aaf35e24a74956da0",
        rgb_sha: Some("a183b157cf5b93a2294b9b01b06ef98d2c7c00896bbaebd8e5a06cf7acbf7897"),
        rect: FULL,
    },
    PairPin {
        name: "battle-status-2",
        tick: 200,
        frame: 25000,
        path: "build/certify/oracle/battle-status-2/frame_25000.png",
        sha: "3c0ac9db15083df8b18eb3b3458f91df6b9c76d19b7025782c80bd2a0392421c",
        rgb_sha: Some("8c8a14acc399e28a160cd55474187f41332332369d9be3c965ffd5c567a18002"),
        rect: FULL,
    },
];

pub(super) const COMMAND: &[PairPin] = &[
    PairPin {
        name: "battle-strip",
        tick: 334,
        frame: 25134,
        path: "build/certify/oracle/battle-windows/frame_25134.png",
        sha: "b148f45abf5b9e80c779d64b9a7e88fa8f545dd2fbb455aad2df41fd82f95bcb",
        rgb_sha: Some("a18462cf1c70a393abff3ce9646f9d42a0dd93d8af41e02cae177e83b33cfd13"),
        rect: FULL,
    },
    PairPin {
        name: "battle-tech",
        tick: 600,
        frame: 25400,
        path: "build/certify/oracle/battle-windows/frame_25400.png",
        sha: "7a6b67ab078e88db3ff9bbbe066a7e2e6070102ff352efc7fea039d16a66bcdc",
        rgb_sha: Some("6570fc94ec90687aa122eb422ad85b8c20bcba9eb2761a3f6bf09f9c5a16bb93"),
        rect: FULL,
    },
];

pub(super) const FUSION: &[PairPin] = &[PairPin {
    name: "battle-fusion",
    tick: 758,
    frame: 25560,
    path: "build/certify/oracle/battle-fusion/frame_25560.png",
    sha: "b10cb5aa7ce60c6c66eec714cab6de28d4ff85cad7f3a385aaa4cdc589ad8ef8",
    rgb_sha: Some("6f3b3ad875f0f2bcfb9582f181e403e191ce5aa866c0a01980823bbf9d99bab9"),
    rect: FULL,
}];

pub(super) const ATTACK: &[PairPin] = &[
    PairPin {
        name: "battle-attack-last-first-mapping",
        tick: 139,
        frame: 25370,
        path: "build/certify/oracle/battle-attack/frame_25370.png",
        sha: "1a0dc03cd07f2971e151ee0674191e242a00166a560a091bd1beb244121001bd",
        rgb_sha: Some("f9aff40c21b78482175b7ade2d0859916f7bf70cdccd980114a2fcc21ae86b2b"),
        rect: FULL,
    },
    PairPin {
        name: "battle-attack-next-mapping",
        tick: 140,
        frame: 25371,
        path: "build/certify/oracle/battle-attack/frame_25371.png",
        sha: "c63ec731c1283def9d3a31cdd345e312443c412b45f5c275807631f2ddca6a79",
        rgb_sha: Some("3117bbbf9651fdc0a6ba9fe9c9c4a4ed879a7d08d903827dba40ca20f957d3b9"),
        rect: FULL,
    },
    PairPin {
        name: "battle-attack-strike",
        tick: 147,
        frame: 25378,
        path: "build/certify/oracle/battle-attack/frame_25378.png",
        sha: "756579f187572b75b2c7167894ec20c5e3349b83216f713b58a6208e03a3e5b0",
        rgb_sha: Some("5a1a99379d47bca0a5e6c9c16bafbc7903346958470e3c8446b524ca6e161a39"),
        rect: FULL,
    },
];

pub(super) const PREEMPTIVE: &[PairPin] = &[
    PairPin {
        name: "preemptive-first",
        tick: 31,
        frame: 24842,
        path: "build/certify/oracle/preemptive/frame_24842.png",
        sha: "9ff2e6a28c1db6252ed427d092fb34ccc25252f637142f6410d6af2abb68c4ab",
        rgb_sha: Some("d19cd533b1f73a3dfd32f3bc4dcdd27997b69b69e55a50cea8157001141a6f8b"),
        rect: FULL,
    },
    PairPin {
        name: "preemptive-grown",
        tick: 38,
        frame: 24849,
        path: "build/certify/oracle/preemptive/frame_24849.png",
        sha: "927d56c45a81141f13035a5989e67715e4904d3babe126263436d659de2c16ca",
        rgb_sha: Some("4327e9311e85d6c1f681cff6e1474f210eb145e42c26eed89f6e6433e1e7f8c4"),
        rect: FULL,
    },
    PairPin {
        name: "preemptive-text",
        tick: 39,
        frame: 24850,
        path: "build/certify/oracle/preemptive/frame_24850.png",
        sha: "66814df00035fc5969176679b5948d25a5d7fda3268822c08f594a01a57c48bc",
        rgb_sha: Some("6a3a803b66bf07ee4d0c66b43b62b744b12cdfa4de9306684bd63b69d3469e46"),
        rect: FULL,
    },
    PairPin {
        name: "preemptive-text-last",
        tick: 75,
        frame: 24886,
        path: "build/certify/oracle/preemptive/frame_24886.png",
        sha: "ce4cc6806cc624604800cf62b498d9e20633aae5b49462b77beacba1683f2926",
        rgb_sha: Some("0bf24aaf8fee9b246a3a84238f660ee34e591be5765f0d2e61150f1ab7f76cd5"),
        rect: FULL,
    },
    PairPin {
        name: "preemptive-close",
        tick: 76,
        frame: 24887,
        path: "build/certify/oracle/preemptive/frame_24887.png",
        sha: "039cc9b0d05cc0f55bfde5da5e98e0216f2b0997f3414992deb16db1ab30c008",
        rgb_sha: Some("ff8807e08da2d1cca0d8a6f5942bbdbbe00b2b55f3bc12433a721180a90e323a"),
        rect: FULL,
    },
    PairPin {
        name: "preemptive-thin",
        tick: 83,
        frame: 24894,
        path: "build/certify/oracle/preemptive/frame_24894.png",
        sha: "e5c29d8cf7c0df1c4be9ad4a1a2e7ccd8402ab88fd035d35e10c719bb90ae065",
        rgb_sha: Some("0eacca2eab66a3bbc12fd48427e7f2ad1646a0be48cb9b1f37d4a89301c8e581"),
        rect: FULL,
    },
    PairPin {
        name: "preemptive-options-grow",
        tick: 86,
        frame: 24897,
        path: "build/certify/oracle/preemptive/frame_24897.png",
        sha: "aebd027d26a666dfb791379e326c72213d290ca0e06630385ea1156c9e7a1915",
        rgb_sha: Some("f93549c0a7b3eab93914aafefc8ff2b45a43065ac23c3cd4ea32930fa7912a8a"),
        rect: FULL,
    },
    PairPin {
        name: "preemptive-options",
        tick: 89,
        frame: 24900,
        path: "build/certify/oracle/preemptive/frame_24900.png",
        sha: "35f64c538781647f4fede4aeb15c23d253e43f4c14ad1173a065a999dd0f6eb5",
        rgb_sha: Some("320b2346e79cf7bad160b7ba4ba536389316e3b34c45d9b31eacf8e2dfc3146f"),
        rect: FULL,
    },
];

fn build_retail_host(
    data: &GameData,
    overlay: &PackOverlay,
    files: &BattleFiles,
) -> (Session, PresentationState, RenderCaches) {
    let mut session = Session::start(data.clone()).field().unwrap();
    session.enable_battles(files).unwrap();
    let dialogue = session.runtime().dialogue_pack();
    let stage = Stage::load(overlay, dialogue).unwrap();
    let mut state = PresentationState::default();
    state.set_stage(stage);
    assert!(state.configure_manifest(overlay).is_empty());
    let _ = state.enter_field(&session);
    let caches = RenderCaches::load(data, overlay).unwrap();
    (session, state, caches)
}

fn run_window_fixture_pairs(
    spec: &str,
    formation: u16,
    map: Option<u16>,
    phase: Option<usize>,
    pins: &[PairPin],
    attack_start: Option<u32>,
) {
    let suite = pins[0].name;
    let Some(pack) = load_retail_pack("manifest.json", suite) else {
        return;
    };
    let overlay = PackOverlay::base(&pack);
    let data = GameData::load(&pack).unwrap();
    let files = BattleFiles::load_overlay(&overlay).unwrap();
    let renderer = Renderer::load(&data, &overlay).unwrap();

    let (mut session, mut state, mut caches) = build_retail_host(&data, &overlay, &files);
    let (mut skip_session, mut skip_state, mut skip_caches) =
        build_retail_host(&data, &overlay, &files);

    // A window fixture seats its battle party without changing the last
    // observed field. Read that field's leader before the fixture starts.
    let mut field_leader = None;
    let max_tick = pins.iter().map(|pin| pin.tick).max().unwrap_or(0);
    let mut report = VerifyReport::new(suite);

    for step in 1..max_tick {
        let token = state.begin_tick(Some(session.activity()));
        let skip_token = skip_state.begin_tick(Some(skip_session.activity()));

        if step == 30 {
            field_leader = session.runtime().game().party_slot(0).map(|id| id.0);
            for (sess, pres) in [
                (&mut session, &mut state),
                (&mut skip_session, &mut skip_state),
            ] {
                let start = sess.debug_battle_window(formation, spec);
                assert_eq!(start.fault, None);
                let setup =
                    BattleSetup::window_fixture(&files, sess.runtime(), formation, map, phase)
                        .unwrap();
                let effects = pres
                    .begin_session_battle_fixture(&overlay, sess, &setup, start)
                    .expect("session battle fixture installs");
                assert!(effects.battle.updated);
                assert_eq!(pres.driver(Some(sess)), BattleDriver::Session);
            }
        }

        let frame = session.frame(Pad::NEUTRAL);
        let skip_frame = skip_session.frame(Pad::NEUTRAL);
        let _ = state.observe_frame(token, &session, frame, &overlay);
        let _ = skip_state.observe_frame(skip_token, &skip_session, skip_frame, &overlay);

        // The first preemptive shot is the render of tick 30. Give the
        // primary host a field draw before installing the fixture, then
        // exercise its stage again before the next two early shots.
        if matches!(step, 29 | 31) || step % 64 == 0 {
            let _ = compose(&renderer, &state, &mut caches, &session, &overlay)
                .expect("intermediate battle fixture tick composes");
        }

        let shot_tick = step + 1;
        for pin in pins.iter().filter(|pin| pin.tick == shot_tick) {
            assert!(step > 29, "expected an earlier primary draw");
            assert_eq!(state.tick(), u64::from(pin.tick - 1));
            assert_eq!(skip_state.tick(), state.tick());
            let prior = field_leader.expect("field leader before battle");
            for (host, world) in [(&state, &session), (&skip_state, &skip_session)] {
                let report =
                    psiv_frame::harness::format_debug_state(world, host, u64::from(shot_tick))
                        .unwrap();
                let observed: psiv_data::capture::DebugState =
                    serde_json::from_str(&report).unwrap();
                assert_ne!(
                    observed.party[0], prior,
                    "fixture should seat a different party"
                );
                assert_eq!(
                    observed.leader_sheet, prior,
                    "lost field leader for {}",
                    pin.name
                );
            }
            if let Some(start) = attack_start {
                assert_eq!(
                    u32::from(
                        state
                            .stage()
                            .view()
                            .unwrap()
                            .attacks
                            .first()
                            .unwrap()
                            .elapsed
                    ),
                    pin.tick - start
                );
            }
            let clocks_before = state.stage().overlay_clocks();
            let drawn = compose(&renderer, &state, &mut caches, &session, &overlay)
                .unwrap_or_else(|err| panic!("{} tick {shot_tick} failed: {err}", pin.name));
            let repeat = compose(&renderer, &state, &mut caches, &session, &overlay).unwrap();
            let skipped = compose(
                &renderer,
                &skip_state,
                &mut skip_caches,
                &skip_session,
                &overlay,
            )
            .unwrap();
            assert_eq!(state.stage().overlay_clocks(), clocks_before);
            assert_eq!(repeat, drawn, "{} repeat draw", pin.name);
            assert_eq!(skipped, drawn, "{} skipped-draw equivalence", pin.name);
            assert_eq!(pin.rect, FULL, "battle captures cover the full display");
            report.record(pin, verify_pair(pin, &drawn));
        }
    }
    report.finish(pins.len());

    // Negative control: advancing the battle session without observing refuses compose_frame.
    let _ = session.frame(Pad::NEUTRAL);
    assert!(matches!(
        compose(&renderer, &state, &mut caches, &session, &overlay),
        Err(Unsupported::Stage(_))
    ));
}

#[test]
fn battle_0x88_static_fixture_composes_through_presentation_state() {
    let Some(pack) = load_retail_pack("manifest.json", BATTLE_0X88.name) else {
        return;
    };
    let overlay = PackOverlay::base(&pack);
    let data = GameData::load(&pack).unwrap();
    let files = BattleFiles::load_overlay(&overlay).unwrap();
    let renderer = Renderer::load(&data, &overlay).unwrap();

    let (mut session, mut state, mut caches) = build_retail_host(&data, &overlay, &files);
    let (mut skip_session, mut skip_state, mut skip_caches) =
        build_retail_host(&data, &overlay, &files);

    let mut initial_fixture_frame = None;
    let mut composed_target = None;

    for step in 1..BATTLE_0X88.tick {
        let token = state.begin_tick(Some(session.activity()));
        let skip_token = skip_state.begin_tick(Some(skip_session.activity()));

        if step == 30 {
            for (sess, pres) in [(&session, &mut state), (&skip_session, &mut skip_state)] {
                let (setup, view) = command_idle_fixture(Some(sess.runtime()));
                let effects = pres
                    .begin_battle_fixture(&overlay, Some(sess), &setup, view)
                    .expect("static battle fixture installs");
                assert!(effects.battle.updated);
                assert_eq!(pres.driver(Some(sess)), BattleDriver::Fixture);
            }
            initial_fixture_frame = Some(
                compose(&renderer, &state, &mut caches, &session, &overlay)
                    .expect("tick-0 static battle fixture composes"),
            );
        }

        for (sess, pres, tok) in [
            (&mut session, &mut state, token),
            (&mut skip_session, &mut skip_state, skip_token),
        ] {
            match pres.driver(Some(sess)) {
                BattleDriver::Fixture => {
                    let effects = pres.advance_battle_fixture(tok, Some(sess), &overlay);
                    assert!(effects.battle.updated);
                }
                _ => {
                    let frame = sess.frame(Pad::NEUTRAL);
                    let _ = pres.observe_frame(tok, sess, frame, &overlay);
                }
            }
        }

        if step >= 30 && step % 64 == 0 {
            let _ = compose(&renderer, &state, &mut caches, &session, &overlay)
                .expect("intermediate static fixture tick composes");
        }

        if step + 1 == BATTLE_0X88.tick {
            assert_eq!(state.tick(), u64::from(BATTLE_0X88.tick - 1));
            assert_eq!(skip_state.tick(), state.tick());
            let clocks_before = state.stage().overlay_clocks();
            let drawn = compose(&renderer, &state, &mut caches, &session, &overlay)
                .expect("battle-0x88 tick 200 composes");
            let repeat = compose(&renderer, &state, &mut caches, &session, &overlay).unwrap();
            let skipped = compose(
                &renderer,
                &skip_state,
                &mut skip_caches,
                &skip_session,
                &overlay,
            )
            .unwrap();
            assert_eq!(state.stage().overlay_clocks(), clocks_before);
            assert_eq!(repeat, drawn, "battle-0x88 repeat draw");
            assert_eq!(skipped, drawn, "battle-0x88 skipped-draw equivalence");
            assert_ne!(
                initial_fixture_frame.as_ref().unwrap(),
                &drawn,
                "tick-0 static fixture must differ from tick-200 enemy overlay pose"
            );
            let mut report = VerifyReport::new(BATTLE_0X88.name);
            report.record(&BATTLE_0X88, verify_pair(&BATTLE_0X88, &drawn));
            report.finish(1);
            composed_target = Some(drawn);
        }
    }
    assert!(composed_target.is_some());

    // Negative controls: mid-tick and unobserved session advance both refuse compose_frame.
    let token = state.begin_tick(Some(session.activity()));
    assert!(matches!(
        compose(&renderer, &state, &mut caches, &session, &overlay),
        Err(Unsupported::Stage(_))
    ));
    let _ = state.advance_battle_fixture(token, Some(&session), &overlay);
    let _ = session.frame(Pad::NEUTRAL);
    assert!(matches!(
        compose(&renderer, &state, &mut caches, &session, &overlay),
        Err(Unsupported::Stage(_))
    ));
}

#[test]
fn battle_window_status_fixtures_compose_through_presentation_state() {
    for (spec, pin) in [
        (
            "top,blink=3/1,status=2/8,status=1/2,status=3/16",
            &STATUS[0],
        ),
        (
            "top,blink=3/1,status=2/1,status=1/4,status=3/24",
            &STATUS[1],
        ),
    ] {
        run_window_fixture_pairs(
            spec,
            0x8a,
            None,
            Some(5568),
            std::slice::from_ref(pin),
            None,
        );
    }
}

#[test]
fn battle_window_strip_and_tech_fixtures_compose_through_presentation_state() {
    run_window_fixture_pairs(
        "strip,cursor=1,age=7",
        0x8a,
        None,
        Some(5567),
        &COMMAND[..1],
        None,
    );
    run_window_fixture_pairs(
        "tech,cursor=0,blink=14/1",
        0x8a,
        None,
        Some(5567),
        &COMMAND[1..],
        None,
    );
}

#[test]
fn battle_window_fusion_fixture_composes_through_presentation_state() {
    run_window_fixture_pairs(
        "top,round=defend,blink=21/0",
        0xd2,
        Some(0x81),
        None,
        FUSION,
        None,
    );
}

#[test]
fn battle_window_attack_fixtures_compose_through_presentation_state() {
    run_window_fixture_pairs(
        "top,timeline=attack",
        0x8a,
        None,
        Some(419),
        ATTACK,
        Some(138),
    );
}

#[test]
fn battle_window_preemptive_fixtures_compose_through_presentation_state() {
    run_window_fixture_pairs("preemptive", 0x8a, None, Some(2), PREEMPTIVE, None);
}

#[test]
fn live_probe_requires_a_presentable_stage_before_battle_input() {
    use psiv_frame::harness::{
        BattleFixtureOutcome, HarnessStepper, LaunchSelectors, ShotSchedule,
    };

    let Some(pack) = load_retail_pack("manifest.json", "live probe admission") else {
        return;
    };
    let overlay = PackOverlay::base(&pack);
    let data = GameData::load(&pack).unwrap();
    let files = BattleFiles::load_overlay(&overlay).unwrap();
    for loaded in [false, true] {
        let selectors = LaunchSelectors::from_lookup(
            |name| (name == "PSIV_DEBUG_BATTLE").then(|| "0x89".into()),
            Vec::new(),
        );
        let (mut session, mut state, _caches) = build_retail_host(&data, &overlay, &files);
        if !loaded {
            state.set_stage(Stage::default());
        }
        let mut stepper = HarnessStepper::new(selectors, ShotSchedule::Unset);
        for _ in 1..30 {
            let _ = stepper.step(&mut session, &mut state, &overlay, Pad::NEUTRAL);
        }
        let mut active = None;
        let result = stepper.step_with(
            &mut session,
            &mut state,
            &overlay,
            Pad::NEUTRAL,
            |session, _| active = Some(session.battle_active()),
            |_, _| {},
        );
        assert_eq!(active, Some(loaded), "{:?}", result.hooks);
        assert!(matches!(
            (loaded, result.hooks.battle_fixture),
            (false, Some(BattleFixtureOutcome::Failed { .. }))
                | (true, Some(BattleFixtureOutcome::Entered { .. }))
        ));
        assert_eq!(session.battle_active(), loaded);
        assert_eq!(state.battle_active(), loaded);
        assert!(state.validate_capture(&session).is_ok());
    }
}
