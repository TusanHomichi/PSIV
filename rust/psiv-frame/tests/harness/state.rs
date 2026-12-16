//! Focused zero-ROM integration tests for [`psiv_frame::harness::format_debug_state`],
//! [`psiv_frame::harness::observed_battle_menu`], and
//! [`psiv_frame::harness::visible_follower_count`] over the committed MIT
//! sandbox pack (`packs/sandbox/`).
//!
//! Covers the exact scheduled state-dump JSON schema and pretty formatting,
//! pre-`begin_tick(T)` timing (`tick == T`, `main_frame_count == T - 1`),
//! title-screen refusal (`None`), leader-sheet character-id tracking, follower
//! visibility across missing sheets / leader swaps / empty party / vehicle
//! mounts / scene visibility hides, `beam_draws` including hidden beams and age
//! progression, and session-backed vs static-fixture battle dumps.

use crate::{SandboxPictures, compile_scenes, sandbox_host_at, selectors_from, with_stage};
use std::collections::BTreeSet;
use std::path::Path;

use psiv_core::{CharId, Flag, GameState, PresentationOp, RetailLocation, RetailSave, SceneOp};
use psiv_data::capture::DebugState;
use psiv_data::{FIELD_OBJECT_SYMBOLS, GameData};
use psiv_frame::battle::setup::BattleSetup;
use psiv_frame::battle::stage::Effect;
use psiv_frame::harness::{
    HarnessStepper, ShotSchedule, format_debug_state, observed_battle_menu, visible_follower_count,
};
use psiv_frame::presenter::PresentationState;

use psiv_runtime::{
    BattleStart, BattleView, Button, EnemyStatus, MenuView, Pad, PartyStatus, RuntimeEvent, Session,
};
use serde_json::{Value, json};

const TOWN_JSON: &str = "maps/010_SandboxTown.json";

fn parse_state_report(report: &str) -> Value {
    assert!(
        report.ends_with('\n'),
        "scheduled state dump must end with trailing newline"
    );
    let parsed: Value = serde_json::from_str(report).expect("valid state dump JSON");
    let typed: DebugState = serde_json::from_str(report).expect("complete capture state");
    assert_eq!(serde_json::to_value(typed).unwrap(), parsed);
    assert_eq!(
        report,
        format!("{parsed:#}\n"),
        "scheduled state dump must match pretty serde_json formatting"
    );
    parsed
}

fn object_keys(value: &Value) -> BTreeSet<&str> {
    value
        .as_object()
        .expect("JSON object")
        .keys()
        .map(String::as_str)
        .collect()
}

fn expected_top_level_keys() -> BTreeSet<&'static str> {
    BTreeSet::from([
        "battle",
        "beam_draws",
        "cell",
        "characters",
        "cram",
        "event_flags",
        "inventory",
        "leader_sheet",
        "main_frame_count",
        "map",
        "money",
        "party",
        "scene_active",
        "tick",
        "town_flags",
        "visible_followers",
    ])
}

fn two_party_sheet_sandbox(label: &str) -> psiv_testkit::TempDir {
    let scratch = psiv_testkit::scratch_dir(label);
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), scratch.path());
    let party_path = scratch.join("sprites/party.json");
    let mut party_json: Value =
        serde_json::from_slice(&std::fs::read(&party_path).unwrap()).unwrap();
    let mut second = party_json["sheets"][0].clone();
    second["id"] = json!("Companion");
    party_json["sheets"].as_array_mut().unwrap().push(second);
    party_json["sheet_count"] = json!(2);
    std::fs::write(&party_path, serde_json::to_vec_pretty(&party_json).unwrap()).unwrap();
    scratch
}

fn save_session_on_town(
    pack: &Path,
    party: [Option<CharId>; 5],
) -> (SandboxPictures, Session, PresentationState) {
    let data = GameData::load(pack).expect("pack data loads");
    let mut game = GameState::new();
    game.set_party(party);
    let session = Session::start(data)
        .from_save(RetailSave {
            snapshot: game.snapshot(),
            location: RetailLocation {
                world_index: 0,
                map_index_2: 16,
                map_index: 16,
                char_x: 10 * 16,
                char_y: 7 * 16,
            },
        })
        .expect("town save boots");
    with_stage(pack, session)
}

#[test]
fn field_state_dump_schema_pre_step_timing_cram_flags_money_and_inventory() {
    let scratch = psiv_testkit::scratch_dir("harness-state-lit");
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), scratch.path());
    let map_path = scratch.join(TOWN_JSON);
    let mut record: Value = serde_json::from_slice(&std::fs::read(&map_path).unwrap()).unwrap();
    let cram_words: Vec<u16> = (0..64u16)
        .map(|slot| ((slot & 7) << 1) | (((slot >> 3) & 7) << 5))
        .collect();
    record["map_update_palette"] = json!(cram_words);
    std::fs::write(&map_path, serde_json::to_vec_pretty(&record).unwrap()).unwrap();

    let mod_scenes = compile_scenes(&["scene 0x7F20\n\
         set_flag event:0x05\n\
         set_flag town:3\n\
         add_money 75\n\
         give_item 125\n\
         wait 4\n\
         end\n"]);
    let selectors = selectors_from(
        &[
            ("PSIV_DEBUG_EVENT", "0x7F20"),
            ("PSIV_DEBUG_SHOT_SCHEDULE", "/virtual/schedule.json"),
        ],
        &[],
    );
    let schedule = ShotSchedule::from_selector(&selectors, |_| {
        Ok(r#"[
            {"tick": 1, "shot": "/virtual/t1.png", "state": "/virtual/t1.json"},
            {"tick": 31, "shot": "/virtual/t31.png", "state": "/virtual/t31.json"},
            {"tick": 32, "shot": "/virtual/t32-a.png", "state": "/virtual/t32-a.json"},
            {"tick": 32, "shot": "/virtual/t32-b.png", "state": "/virtual/t32-b.json"}
        ]"#
        .into())
    });
    let (assets, mut session, mut presenter) =
        sandbox_host_at(scratch.path(), &selectors, Some(&mod_scenes));
    let mut stepper = HarnessStepper::new(selectors, schedule);

    // Tick 1 capture before begin_tick(1) observes post-boot tick-0 state.
    let cap1 = stepper
        .take_pending_capture(&session, &presenter)
        .expect("tick 1 capture pending");
    assert_eq!(cap1.tick, 1);
    let mut t1_reports = Vec::new();
    let emitted1 = cap1
        .emit_states(
            |tick| format_debug_state(&session, &presenter, tick).ok_or(()),
            |path, report| {
                t1_reports.push((path.to_owned(), report.clone()));
                Ok(())
            },
        )
        .expect("emit tick 1 state");
    assert_eq!(emitted1, 1);
    assert_eq!(t1_reports[0].0, "/virtual/t1.json");

    let val1 = parse_state_report(&t1_reports[0].1);
    let mut damaged = val1.clone();
    damaged.as_object_mut().unwrap().remove("battle").unwrap();
    assert!(serde_json::from_value::<DebugState>(damaged).is_err());
    let mut damaged = val1.clone();
    damaged["inventory"].as_array_mut().unwrap().pop().unwrap();
    assert!(serde_json::from_value::<DebugState>(damaged).is_err());
    let mut damaged = val1.clone();
    damaged["town_flags"][0] = json!(256);
    assert!(serde_json::from_value::<DebugState>(damaged).is_err());
    assert_eq!(object_keys(&val1), expected_top_level_keys());
    assert_eq!(val1["tick"], json!(1));
    assert_eq!(val1["main_frame_count"], json!(0));
    assert_eq!(val1["map"], json!(16));
    assert_eq!(val1["cell"], json!([10, 7]));
    assert_eq!(val1["scene_active"], json!(false));
    assert_eq!(val1["leader_sheet"], json!(0));
    assert_eq!(val1["visible_followers"], json!(0));
    assert_eq!(val1["beam_draws"], json!([]));
    assert!(val1["battle"].is_null());
    assert_eq!(val1["money"], json!(200));
    assert_eq!(val1["party"], json!([0, 255, 255, 255, 255]));
    assert_eq!(val1["event_flags"].as_array().unwrap().len(), 64);
    assert_eq!(val1["town_flags"].as_array().unwrap().len(), 16);
    assert_eq!(
        val1["inventory"].as_array().unwrap().len(),
        psiv_core::INVENTORY_SLOTS
    );

    assert_eq!(
        object_keys(&val1["cram"]),
        BTreeSet::from(["live", "missing", "revision", "words"])
    );
    assert_eq!(val1["cram"]["live"], json!(true));
    assert_eq!(
        val1["cram"]["revision"],
        json!(session.runtime().cram().revision)
    );
    assert_eq!(
        val1["cram"]["words"],
        json!(session.runtime().cram().words.to_vec())
    );
    assert_eq!(
        val1["cram"]["missing"],
        json!(session.runtime().cram().missing)
    );

    let chars = val1["characters"].as_array().unwrap();
    assert_eq!(chars.len(), 1);
    assert_eq!(
        object_keys(&chars[0]),
        BTreeSet::from(["hp", "id", "skill_uses", "status", "tp"])
    );
    assert_eq!(chars[0]["id"], json!(0));
    assert_eq!(chars[0]["hp"], json!(45));
    assert_eq!(chars[0]["tp"], json!(12));
    assert_eq!(chars[0]["status"], json!(0));

    // The trigger installs the scene at tick 30. The observation labelled 31
    // sees that installation before the first script writes.
    for tick in 1..=30 {
        let outcome = stepper.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
        assert!(outcome.hooks.errors.is_empty());
        assert_eq!(outcome.tick, tick);
        assert_eq!(session.runtime().scene_active(), tick == 30);
    }
    let cap31 = stepper
        .take_pending_capture(&session, &presenter)
        .expect("capture before the script runs");
    assert_eq!(cap31.tick, 31);
    assert_eq!(
        cap31
            .emit_states(
                |tick| format_debug_state(&session, &presenter, tick).ok_or(()),
                |_, report| {
                    let at_start = parse_state_report(report);
                    assert_eq!(at_start["tick"], 31);
                    assert_eq!(at_start["main_frame_count"], 30);
                    assert_eq!(at_start["scene_active"], true);
                    for key in ["money", "inventory", "event_flags", "town_flags"] {
                        assert_eq!(at_start[key], val1[key], "early write to {key}");
                    }
                    Ok(())
                },
            )
            .unwrap(),
        1
    );
    let outcome = stepper.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
    assert_eq!(outcome.tick, 31);

    // Both paths at tick 32 must share one report of the completed writes.
    let cap32 = stepper
        .take_pending_capture(&session, &presenter)
        .expect("two coincident captures");
    assert_eq!(cap32.tick, 32);
    let mut builds = 0usize;
    let mut t32_reports = Vec::new();
    let emitted32 = cap32
        .emit_states(
            |tick| {
                builds += 1;
                format_debug_state(&session, &presenter, tick).ok_or(())
            },
            |path, report| {
                t32_reports.push((path.to_owned(), report.clone()));
                Ok(())
            },
        )
        .expect("emit tick 32 states");
    assert_eq!(emitted32, 2);
    assert_eq!(builds, 1);
    assert_eq!(t32_reports[0].1, t32_reports[1].1);

    let val32 = parse_state_report(&t32_reports[0].1);
    assert_eq!(val32["tick"], json!(32));
    assert_eq!(val32["main_frame_count"], json!(31));
    assert_eq!(val32["scene_active"], json!(true));
    assert_eq!(val32["money"], json!(275));
    assert_eq!(val32["inventory"][0], json!(125));
    // Flag::event(0x05) -> byte 0, MSB-first bit 7 - 5 = 2 (0x04).
    assert_eq!(val32["event_flags"][0].as_u64().unwrap() & 0x04, 0x04);
    // Flag::town(3) -> byte 0, MSB-first bit 7 - 3 = 4 (0x10).
    assert_eq!(val32["town_flags"][0].as_u64().unwrap() & 0x10, 0x10);
    assert!(session.runtime().game().is_set(Flag::event(0x05)));
    assert!(session.runtime().game().is_set(Flag::town(3)));

    // A four-frame wait at tick 31 releases the scene on tick 35.
    for tick in 32..=35 {
        let outcome = stepper.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
        assert_eq!(outcome.tick, tick);
        assert_eq!(session.runtime().scene_active(), tick < 35);
    }
    let after = parse_state_report(
        &format_debug_state(&session, &presenter, presenter.tick() + 1)
            .expect("field state report"),
    );
    assert_eq!(after["scene_active"], json!(false));
}

#[test]
fn title_screen_never_produces_state_dump_directly_or_via_pending_capture() {
    let selectors = selectors_from(
        &[
            ("PSIV_DEBUG_TITLE_SHOT", "1"),
            ("PSIV_DEBUG_SHOT_SCHEDULE", "/virtual/title-schedule.json"),
        ],
        &[],
    );
    let schedule = ShotSchedule::from_selector(&selectors, |_| {
        Ok(r#"[{"tick": 2, "shot": "/virtual/title.png", "state": "/virtual/title.json"}]"#.into())
    });
    let (assets, mut session, mut presenter) =
        sandbox_host_at(&psiv_testkit::sandbox_pack(), &selectors, None);
    assert!(session.title().is_some());
    let mut stepper = HarnessStepper::new(selectors, schedule);

    assert_eq!(
        format_debug_state(&session, &presenter, 1),
        None,
        "direct format_debug_state must return None on title"
    );

    let _ = stepper.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
    assert!(session.title().is_some());
    assert_eq!(format_debug_state(&session, &presenter, 2), None);

    let cap2 = stepper
        .take_pending_capture(&session, &presenter)
        .expect("title shot pending at tick 2");
    assert!(cap2.on_title);
    assert_eq!(cap2.shot_paths, vec!["/virtual/title.png"]);
    assert!(cap2.state_paths.is_empty());

    let mut called = false;
    let written = cap2
        .emit_states(
            |_| {
                called = true;
                Ok::<String, ()>(String::new())
            },
            |_, _| Ok(()),
        )
        .expect("empty state paths succeed");
    assert_eq!(written, 0);
    assert!(!called);
}

#[test]
fn leader_sheet_and_visible_followers_track_party_order_missing_sheets_vehicle_and_scene_hides() {
    let scratch = two_party_sheet_sandbox("harness-state-party");

    // 1. Three party slots: slot 0 = CharId(0) (has sheet 0), slot 1 = CharId(1)
    //    (has sheet 1), slot 2 = CharId(2) (no sheet 2). Only slot 1 counts.
    let (assets, mut session, mut presenter) = save_session_on_town(
        scratch.path(),
        [
            Some(CharId(0)),
            Some(CharId(1)),
            Some(CharId(2)),
            None,
            None,
        ],
    );
    let report = parse_state_report(
        &format_debug_state(&session, &presenter, 1).expect("field state report"),
    );
    assert_eq!(report["leader_sheet"], json!(0));
    assert_eq!(report["visible_followers"], json!(1));
    assert_eq!(visible_follower_count(session.runtime(), &presenter), 1);
    assert_eq!(report["party"], json!([0, 1, 2, 255, 255]));

    // 2. Per-character visibility hide on follower CharId(1) zeroes visible_followers
    //    without changing leader_sheet; restoring visibility brings it back to 1.
    let _ = presenter.observe_events(
        &session,
        &[RuntimeEvent::ScenePresentation {
            op: SceneOp::Presentation(PresentationOp::SetCharacterVisible {
                who: CharId(1),
                visible: false,
            }),
            panel_dialogue_mode: false,
        }],
    );
    assert!(format_debug_state(&session, &presenter, 1).is_none());
    let _ = presenter.step(&mut session, Pad::NEUTRAL, &assets);
    let hidden_follower = parse_state_report(
        &format_debug_state(&session, &presenter, 2).expect("field state report"),
    );
    assert_eq!(hidden_follower["leader_sheet"], json!(0));
    assert_eq!(hidden_follower["visible_followers"], json!(0));

    let _ = presenter.observe_events(
        &session,
        &[RuntimeEvent::ScenePresentation {
            op: SceneOp::Presentation(PresentationOp::SetCharacterVisible {
                who: CharId(1),
                visible: true,
            }),
            panel_dialogue_mode: false,
        }],
    );
    assert!(format_debug_state(&session, &presenter, 2).is_none());
    let _ = presenter.step(&mut session, Pad::NEUTRAL, &assets);
    assert_eq!(
        parse_state_report(
            &format_debug_state(&session, &presenter, 3).expect("field state report")
        )["visible_followers"],
        json!(1)
    );

    // 3. Mounting a vehicle hides all field followers while leader_sheet retains
    //    party slot 0's numeric character id.
    session
        .debug_mount_vehicle(1)
        .expect("mount Land Rover on town");
    let _ = presenter.step(&mut session, Pad::NEUTRAL, &assets);
    let mounted = parse_state_report(
        &format_debug_state(&session, &presenter, presenter.tick() + 1).expect("mounted report"),
    );
    assert_eq!(mounted["leader_sheet"], json!(0));
    assert_eq!(mounted["visible_followers"], json!(0));

    session.debug_mount_vehicle(0).expect("dismount Land Rover");
    let _ = presenter.step(&mut session, Pad::NEUTRAL, &assets);
    let dismounted = parse_state_report(
        &format_debug_state(&session, &presenter, presenter.tick() + 1).expect("dismounted report"),
    );
    assert_eq!(dismounted["leader_sheet"], json!(0));
    assert_eq!(dismounted["visible_followers"], json!(1));

    // 4. Reordered party with CharId(1) in slot 0: leader_sheet reports 1 (not 0),
    //    and CharId(0) in slot 1 (sheet 0 present) still counts as 1 visible follower.
    let (_assets2, session2, presenter2) = save_session_on_town(
        scratch.path(),
        [
            Some(CharId(1)),
            Some(CharId(0)),
            Some(CharId(2)),
            None,
            None,
        ],
    );
    let swapped = parse_state_report(
        &format_debug_state(&session2, &presenter2, 1).expect("swapped leader report"),
    );
    assert_eq!(swapped["leader_sheet"], json!(1));
    assert_eq!(swapped["visible_followers"], json!(1));
    assert_eq!(swapped["party"], json!([1, 0, 2, 255, 255]));

    // 5. Empty party defaults leader_sheet to 0 and visible_followers to 0.
    let (_assets3, session3, presenter3) = save_session_on_town(scratch.path(), [None; 5]);
    let empty = parse_state_report(
        &format_debug_state(&session3, &presenter3, 1).expect("empty party report"),
    );
    assert_eq!(empty["leader_sheet"], json!(0));
    assert_eq!(empty["visible_followers"], json!(0));
    assert_eq!(empty["party"], json!([255, 255, 255, 255, 255]));
}

#[test]
fn beam_draws_includes_visible_and_hidden_barrier_beams_and_advances_age() {
    let beam1_id = FIELD_OBJECT_SYMBOLS
        .iter()
        .position(|&s| s == "BarrierBeam1")
        .expect("BarrierBeam1 symbol") as u16
        * 4;
    let beam2_id = FIELD_OBJECT_SYMBOLS
        .iter()
        .position(|&s| s == "BarrierBeam2")
        .expect("BarrierBeam2 symbol") as u16
        * 4;
    let scratch = psiv_testkit::scratch_dir("harness-state-beams");
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), scratch.path());
    let map_path = scratch.join(TOWN_JSON);
    let mut record: Value = serde_json::from_slice(&std::fs::read(&map_path).unwrap()).unwrap();
    record["npcs"][0]["object_id"] = json!(beam1_id);
    record["npcs"][0]["symbol"] = json!("BarrierBeam1");
    record["npcs"][1]["object_id"] = json!(beam2_id);
    record["npcs"][1]["symbol"] = json!("BarrierBeam2");
    std::fs::write(&map_path, serde_json::to_vec_pretty(&record).unwrap()).unwrap();

    let selectors = selectors_from(&[("PSIV_DEBUG_SHOT", "/virtual/beams.png")], &[]);
    let (assets, mut session, mut presenter) = sandbox_host_at(scratch.path(), &selectors, None);
    assert!(session.title().is_none());

    let initial = parse_state_report(
        &format_debug_state(&session, &presenter, 1).expect("initial beam report"),
    );
    assert_eq!(
        initial["beam_draws"],
        json!([
            {"index": 0, "visible": true, "age": 0},
            {"index": 1, "visible": false, "age": 0},
        ]),
        "beam_draws must include both visible BarrierBeam1 and hidden BarrierBeam2"
    );

    // Stepping outside the retail $2D0..=$320 beam box hides BarrierBeam1 and
    // increments animation_age on both actors.
    let _ = presenter.step(&mut session, Pad::NEUTRAL, &assets);
    let after = parse_state_report(
        &format_debug_state(&session, &presenter, 2).expect("post-step beam report"),
    );
    assert_eq!(
        after["beam_draws"],
        json!([
            {"index": 0, "visible": false, "age": 1},
            {"index": 1, "visible": false, "age": 1},
        ])
    );
}

#[test]
fn battle_state_dump_zeroes_followers_and_emits_roster_only_for_session_battles() {
    // 1. Static battle fixture over a 2-member party: presenter.battle_active()
    //    zeroes visible_followers while runtime.battle_roster() stays null.
    let scratch = two_party_sheet_sandbox("harness-state-battle-fixture");
    let (assets, session, mut presenter) = save_session_on_town(
        scratch.path(),
        [Some(CharId(1)), Some(CharId(0)), None, None, None],
    );
    assert_eq!(visible_follower_count(session.runtime(), &presenter), 1);

    let solo_sel = selectors_from(&[("PSIV_DEBUG_SHOT", "/virtual/solo.png")], &[]);
    let (_solo_assets, solo_session, _solo_presenter) =
        sandbox_host_at(&psiv_testkit::sandbox_pack(), &solo_sel, None);
    assert!(solo_session.title().is_none());
    let setup = BattleSetup::from_start(
        solo_session.battle_files().expect("sandbox battle files"),
        solo_session.runtime(),
        BattleStart::Encounter(0),
    )
    .expect("sandbox formation 0 setup");
    let party = setup
        .party
        .iter()
        .map(|member| PartyStatus {
            fighter: member.fighter_id,
            name: member.name.as_str().into(),
            hp: member.hp,
            max_hp: member.hp,
            tp: member.tp,
            status: 0,
        })
        .collect();
    let enemies = setup
        .enemies
        .iter()
        .map(|enemy| EnemyStatus {
            fighter: enemy.fighter_id,
            name: enemy.name.as_str().into(),
            visible: true,
            enemy_id: enemy.enemy_id,
            position: None,
        })
        .collect();
    let _ = presenter
        .begin_battle_fixture(
            &assets,
            Some(&session),
            &setup,
            BattleView::command_idle(party, enemies),
        )
        .expect("static fixture installs");

    let stage = observed_battle_menu(&session, &presenter, Some(0)).expect("fixture stage");
    assert_eq!(stage["cursor"], json!(0));
    assert!(stage["menu"].is_null());
    let draws = stage["enemies"].as_array().expect("stage actors");
    assert!(!draws.is_empty());
    assert_eq!(draws.len(), setup.enemies.len());
    for (record, actor) in draws.iter().zip(&setup.enemies) {
        assert_eq!(record["fighter"], json!(actor.fighter_id));
        assert_eq!(record["enemy_id"], json!(actor.enemy_id));
        assert_eq!(record["children"], json!(0));
    }
    assert!(observed_battle_menu(&solo_session, &presenter, Some(0)).is_none());
    assert_eq!(
        observed_battle_menu(&session, &presenter, Some(0)).unwrap(),
        stage
    );

    let fixture_report = parse_state_report(
        &format_debug_state(&session, &presenter, 1).expect("fixture battle report"),
    );
    assert_eq!(fixture_report["leader_sheet"], json!(1));
    assert_eq!(fixture_report["visible_followers"], json!(0));
    assert!(
        fixture_report["battle"].is_null(),
        "sessionless static fixture has no runtime battle roster"
    );

    // 2. Session-backed battle (PSIV_DEBUG_BATTLE=0x0000 at tick 30 via
    //    HarnessStepper): populates the 12-field fighter roster array.
    let battle_sel = selectors_from(&[("PSIV_DEBUG_BATTLE", "0x0000")], &[]);
    let (battle_assets, mut battle_session, mut battle_presenter) =
        sandbox_host_at(&psiv_testkit::sandbox_pack(), &battle_sel, None);
    assert!(observed_battle_menu(&battle_session, &battle_presenter, None).is_none());
    let mut stepper = HarnessStepper::new(battle_sel, ShotSchedule::Unset);
    for _ in 1..=30 {
        let _ = stepper.step(
            &mut battle_session,
            &mut battle_presenter,
            &battle_assets,
            Pad::NEUTRAL,
        );
    }
    assert!(battle_presenter.battle_active());
    let battle_report = parse_state_report(
        &format_debug_state(&battle_session, &battle_presenter, 31).expect("session battle report"),
    );
    assert_eq!(battle_report["tick"], json!(31));
    assert_eq!(battle_report["visible_followers"], json!(0));
    let roster = battle_report["battle"]
        .as_array()
        .expect("session battle populates battle roster array");
    assert!(roster.len() >= 2, "expected party hero and formation enemy");

    let expected_fighter_keys = BTreeSet::from([
        "active",
        "agility",
        "attack",
        "dexterity",
        "hp",
        "id",
        "max_skill_uses",
        "name",
        "skill_uses",
        "skills",
        "status",
        "tp",
    ]);
    for fighter in roster {
        assert_eq!(object_keys(fighter), expected_fighter_keys);
    }
    let hero = roster
        .iter()
        .find(|f| f["name"] == json!("ROBIN"))
        .expect("hero ROBIN in battle roster");
    assert_eq!(hero["active"], json!(true));
    assert_eq!(hero["hp"], json!(45));
    assert_eq!(hero["tp"], json!(12));

    let live = observed_battle_menu(&battle_session, &battle_presenter, None).unwrap();
    let draws = live["enemies"].as_array().unwrap();
    assert!(!draws.is_empty());
    for draw in draws {
        assert_eq!(draw.get("children"), Some(&serde_json::Value::Null));
    }
    let token = battle_presenter.begin_tick(Some(battle_session.activity()));
    assert!(observed_battle_menu(&battle_session, &battle_presenter, None).is_none());
    let frame = battle_session.frame(Pad::NEUTRAL);
    assert!(observed_battle_menu(&battle_session, &battle_presenter, None).is_none());
    let report = battle_presenter.observe_frame(token, &battle_session, frame, &battle_assets);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert!(observed_battle_menu(&battle_session, &battle_presenter, None).is_some());
}

#[test]
fn state_dump_requires_the_next_capture_tick_of_this_observed_session() {
    let selectors = selectors_from(&[("PSIV_DEBUG_SHOT", "/virtual/view.png")], &[]);
    let pack = psiv_testkit::sandbox_pack();
    let (assets, mut session, mut presenter) = sandbox_host_at(&pack, &selectors, None);
    let (_other_assets, other, _) = sandbox_host_at(&pack, &selectors, None);
    assert!(format_debug_state(&session, &presenter, 1).is_some());
    assert!(format_debug_state(&session, &presenter, 2).is_none());
    assert!(format_debug_state(&other, &presenter, 1).is_none());

    let token = presenter.begin_tick(Some(session.activity()));
    assert!(format_debug_state(&session, &presenter, 2).is_none());
    let frame = session.frame(Pad::NEUTRAL);
    assert!(format_debug_state(&session, &presenter, 2).is_none());
    let effects = presenter.observe_frame(token, &session, frame, &assets);
    assert!(effects.errors.is_empty(), "{:?}", effects.errors);
    assert!(format_debug_state(&session, &presenter, 2).is_some());

    let _ = session.frame(Pad::NEUTRAL);
    assert!(format_debug_state(&session, &presenter, 2).is_none());
}

fn assert_battle_observation_matches_stage(
    session: &Session,
    presenter: &PresentationState,
    stage_children: Option<i32>,
) -> Value {
    let observed =
        observed_battle_menu(session, presenter, stage_children).expect("active battle menu");
    let view = presenter
        .stage()
        .view()
        .expect("live stage carries BattleView");
    assert_eq!(
        object_keys(&observed),
        BTreeSet::from(["cursor", "enemies", "finishing", "menu", "message", "ready"])
    );
    assert_eq!(observed["ready"], json!(view.ready));
    assert_eq!(observed["finishing"], json!(view.finishing));
    assert_eq!(observed["message"], json!(view.message));
    assert_eq!(observed["cursor"], json!(view.cursor));

    match view.menu.as_ref() {
        Some(MenuView::Commands(commands)) => {
            assert_eq!(
                object_keys(&observed["menu"]),
                BTreeSet::from([
                    "actor",
                    "character",
                    "cursor",
                    "enemies",
                    "page",
                    "party",
                    "rows",
                    "skills",
                    "targets",
                    "techniques",
                    "title",
                ])
            );
            assert_eq!(observed["menu"]["title"], json!(commands.title));
            assert_eq!(
                observed["menu"]["rows"],
                json!(
                    commands
                        .rows
                        .iter()
                        .map(|row| json!([row.label, row.enabled]))
                        .collect::<Vec<_>>()
                )
            );
            assert_eq!(observed["menu"]["cursor"], json!(commands.cursor));
            assert_eq!(
                observed["menu"]["page"],
                json!(format!("{:?}", commands.page))
            );
            assert_eq!(observed["menu"]["actor"], json!(commands.actor));
            assert_eq!(observed["menu"]["character"], json!(commands.character));
            assert_eq!(
                observed["menu"]["party"],
                json!(
                    commands
                        .party
                        .iter()
                        .map(|member| json!({
                            "id": member.fighter,
                            "name": member.name.as_ref(),
                            "hp": member.hp,
                            "max_hp": member.max_hp,
                            "tp": member.tp,
                            "status": member.status,
                        }))
                        .collect::<Vec<_>>()
                )
            );
            assert_eq!(observed["menu"]["enemies"], json!(commands.enemies));
            assert_eq!(
                observed["menu"]["techniques"],
                json!(
                    commands
                        .techniques
                        .iter()
                        .map(|tech| json!({
                            "id": tech.id,
                            "name": tech.name,
                            "cost": tech.cost,
                            "available": tech.available,
                        }))
                        .collect::<Vec<_>>()
                )
            );
            assert_eq!(
                observed["menu"]["skills"],
                json!(
                    commands
                        .skills
                        .iter()
                        .map(|skill| json!({
                            "id": skill.id,
                            "name": skill.name,
                            "remaining": skill.remaining,
                            "available": skill.available,
                        }))
                        .collect::<Vec<_>>()
                )
            );
            assert_eq!(observed["menu"]["targets"], json!(commands.targets));
        }
        None
        | Some(MenuView::Top { .. } | MenuView::Macros { .. } | MenuView::VehicleSkills { .. }) => {
            assert!(observed["menu"].is_null());
        }
    }

    let expected_enemies: Vec<Value> = presenter
        .stage()
        .enemies()
        .map(|enemy| {
            let (attack, tint) = match enemy.effect {
                Some(Effect::Sheet) => (Some("sheet"), [255u8; 4]),
                Some(Effect::Flash(tint)) => (Some("flash"), tint),
                None => (None, [255u8; 4]),
            };
            json!({
                "fighter": enemy.fighter.get(),
                "enemy_id": enemy.enemy_id,
                "attack": attack,
                "attack_elapsed": enemy.elapsed,
                "tint": tint,
                "children": stage_children,
            })
        })
        .collect();
    assert_eq!(observed["enemies"], json!(expected_enemies));

    observed
}

#[test]
fn observed_battle_menu_tracks_live_ready_cursor_command_menu_message_and_finishing() {
    let selectors = selectors_from(&[("PSIV_DEBUG_BATTLE", "0x0000")], &[]);
    let (assets, mut session, mut presenter) =
        sandbox_host_at(&psiv_testkit::sandbox_pack(), &selectors, None);
    let mut stepper = HarnessStepper::new(selectors, ShotSchedule::Unset);

    assert!(observed_battle_menu(&session, &presenter, None).is_none());

    for _ in 1..=30 {
        let outcome = stepper.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
        assert!(outcome.hooks.errors.is_empty() && outcome.effects.errors.is_empty());
    }
    assert!(presenter.battle_active());

    let mut step_and_verify =
        |session: &mut Session, presenter: &mut PresentationState, pad: Pad| -> Value {
            let outcome = stepper.step(session, presenter, &assets, pad);
            assert!(outcome.hooks.errors.is_empty() && outcome.effects.errors.is_empty());
            assert_battle_observation_matches_stage(session, presenter, None)
        };

    // Immediately after tick 30 the opening sequence is active: not ready, menu null.
    let opening = assert_battle_observation_matches_stage(&session, &presenter, None);
    assert_eq!(opening["ready"], json!(false));
    assert_eq!(opening["finishing"], json!(false));
    assert_eq!(opening["cursor"], json!(0));
    assert!(opening["menu"].is_null());

    // Step neutral until the top command surface opens whole (`ready == true`, `width == None`).
    let mut ready_top = None;
    for _ in 0..80 {
        let obs = step_and_verify(&mut session, &mut presenter, Pad::NEUTRAL);
        if matches!(
            presenter.stage().view().and_then(|v| v.menu.as_ref()),
            Some(MenuView::Top { width: None, .. })
        ) {
            ready_top = Some(obs);
            break;
        }
    }
    let ready_top = ready_top.expect("battle opening reaches ready top menu");
    assert_eq!(ready_top["ready"], json!(true));
    assert_eq!(ready_top["finishing"], json!(false));
    assert_eq!(ready_top["cursor"], json!(0));
    assert!(ready_top["menu"].is_null());

    // Ordinary Down/Up presses move the top-level cursor while menu stays null.
    let moved_down = step_and_verify(&mut session, &mut presenter, Pad::new(Button::Down));
    assert_eq!(moved_down["ready"], json!(true));
    assert_eq!(moved_down["cursor"], json!(1));
    assert!(moved_down["menu"].is_null());
    let _ = step_and_verify(&mut session, &mut presenter, Pad::NEUTRAL);

    let moved_up = step_and_verify(&mut session, &mut presenter, Pad::new(Button::Up));
    assert_eq!(moved_up["ready"], json!(true));
    assert_eq!(moved_up["cursor"], json!(0));
    assert!(moved_up["menu"].is_null());
    let _ = step_and_verify(&mut session, &mut presenter, Pad::NEUTRAL);

    // Open COMD and wait until the per-character Actions menu finishes growing.
    let _ = step_and_verify(&mut session, &mut presenter, Pad::new(Button::Speak));
    let mut actions_menu = None;
    for _ in 0..32 {
        let obs = step_and_verify(&mut session, &mut presenter, Pad::NEUTRAL);
        if matches!(
            presenter.stage().view().and_then(|v| v.menu.as_ref()),
            Some(MenuView::Commands(cmd)) if !cmd.settling
        ) {
            actions_menu = Some(obs);
            break;
        }
    }
    let actions_menu = actions_menu.expect("COMD opens settled per-character command menu");
    let _ = assert_battle_observation_matches_stage(&session, &presenter, Some(2));
    assert_eq!(actions_menu["ready"], json!(true));
    assert_eq!(actions_menu["finishing"], json!(false));
    assert_eq!(actions_menu["menu"]["page"], json!("Actions"));
    assert_eq!(actions_menu["menu"]["cursor"], json!(0));
    assert_eq!(actions_menu["menu"]["actor"], json!(1));
    assert_eq!(actions_menu["menu"]["character"], json!(0));
    for key in ["rows", "party", "enemies"] {
        assert!(
            !actions_menu["menu"][key].as_array().unwrap().is_empty(),
            "command menu must expose populated {key}"
        );
    }

    // Step the Actions strip cursor right/left, then open Targets(Attack).
    let strip_right = step_and_verify(&mut session, &mut presenter, Pad::new(Button::Right));
    assert_eq!(strip_right["menu"]["cursor"], json!(1));
    let _ = step_and_verify(&mut session, &mut presenter, Pad::NEUTRAL);

    let strip_left = step_and_verify(&mut session, &mut presenter, Pad::new(Button::Left));
    assert_eq!(strip_left["menu"]["cursor"], json!(0));
    let _ = step_and_verify(&mut session, &mut presenter, Pad::NEUTRAL);

    let targets_menu = step_and_verify(&mut session, &mut presenter, Pad::new(Button::Speak));
    assert_eq!(targets_menu["ready"], json!(true));
    assert_eq!(targets_menu["menu"]["page"], json!("Targets(Attack)"));
    assert!(
        !targets_menu["menu"]["targets"]
            .as_array()
            .unwrap()
            .is_empty(),
        "target picker must expose living enemy targets"
    );
    let _ = step_and_verify(&mut session, &mut presenter, Pad::NEUTRAL);

    // Confirm the target and run ordinary attack rounds until the finishing page.
    let mut saw_nonempty_message = false;
    let mut saw_finishing = false;
    let mut pad = Pad::new(Button::Speak);
    for _ in 0..2_000 {
        let obs = step_and_verify(&mut session, &mut presenter, pad);
        let prev_pressed = pad.any();
        if !obs["message"].as_str().expect("message string").is_empty() {
            saw_nonempty_message = true;
        }
        if obs["finishing"].as_bool() == Some(true) {
            assert_eq!(obs["ready"], json!(false));
            assert!(obs["menu"].is_null());
            saw_finishing = true;
            break;
        }
        let view = presenter.stage().view().expect("battle remains active");
        pad = if prev_pressed {
            Pad::NEUTRAL
        } else if view.current.is_some_and(|beat| beat.waits_for_confirm) {
            Pad::new(Button::Speak)
        } else {
            match view.menu.as_ref() {
                Some(MenuView::Top { width: None, .. }) => Pad::new(Button::Speak),
                Some(MenuView::Commands(cmd)) if !cmd.settling => Pad::new(Button::Speak),
                _ => Pad::NEUTRAL,
            }
        };
    }
    assert!(
        saw_nonempty_message,
        "expected nonempty battle narration message"
    );
    assert!(saw_finishing, "expected battle finishing state");

    // Negative control: an unobserved session step invalidates observed_battle_menu.
    assert!(observed_battle_menu(&session, &presenter, None).is_some());
    let _ = session.frame(Pad::NEUTRAL);
    assert!(observed_battle_menu(&session, &presenter, None).is_none());
}
