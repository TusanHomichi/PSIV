//! Independent Rust integration tests for [`psiv_frame::harness`] and
//! [`psiv_runtime::BootSessionConfig`] over the zero-ROM MIT sandbox pack.
//!
//! Exercises the shared selector snapshot, command-line arguments, capture
//! schedule parsing/non-fallback, and full launch/fixture boot precedence
//! without Godot, global environment variables, or writes to user saves,
//! settings, or screenshots.

use crate::selectors_from;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::Path;

use psiv_core::{BattleRngMode, EventIndex, Flag, StepFrames};
use psiv_data::GameData;
use psiv_frame::harness::{
    BootError, BootOptions, BootSource, CampFixture, DebugVar, LaunchSelectors,
    OpeningInputConflict, OpeningInputProbe, RequestedSaveSlot, ShotSchedule, ShotScheduleEntry,
    SlotBootIssue, boot_session,
};
use psiv_runtime::{BootSessionConfig, Pad, SaveStore, Session};

fn sandbox_data() -> GameData {
    GameData::load(&psiv_testkit::sandbox_pack()).expect("sandbox pack loads")
}

#[cfg(unix)]
fn non_unicode(bytes: &[u8]) -> OsString {
    use std::os::unix::ffi::OsStringExt;
    OsString::from_vec(bytes.to_vec())
}

#[test]
fn camp_selectors_and_disabled_values_match_retail_harness_rules() {
    for (raw, expected, telepipe, message, close) in [
        ("1", CampFixture::Root, false, false, false),
        ("telepipe", CampFixture::Telepipe, true, false, false),
        (
            "telepipe-message",
            CampFixture::TelepipeMessage,
            true,
            true,
            false,
        ),
        (
            "telepipe-close",
            CampFixture::TelepipeClose,
            true,
            true,
            true,
        ),
    ] {
        let selectors = selectors_from(&[("PSIV_DEBUG_CAMP", raw)], &[]);
        let fixture = selectors
            .camp_fixture()
            .unwrap_or_else(|| panic!("expected camp fixture for {raw:?}"));
        assert_eq!(fixture, expected);
        assert_eq!(fixture.is_telepipe(), telepipe);
        assert_eq!(fixture.opens_telepipe_message(), message);
        assert_eq!(fixture.acknowledges_telepipe_message(), close);
        assert!(selectors.title_bypassed(), "{raw:?} must bypass title");
    }

    for disabled in ["0", "", "true", "TELEPIPE", "camp"] {
        let selectors = selectors_from(&[("PSIV_DEBUG_CAMP", disabled)], &[]);
        assert_eq!(selectors.camp_fixture(), None, "{disabled:?}");
        assert!(
            !selectors.title_bypassed(),
            "disabled PSIV_DEBUG_CAMP={disabled:?} must not bypass title"
        );
    }
}

#[test]
fn autoclose_retail_pace_title_shot_and_battle_selectors_keep_exact_precedence() {
    let autoclose = selectors_from(&[("PSIV_DEBUG_AUTOCLOSE_SCENE", "1")], &[]);
    assert!(!autoclose.retail_pace_enabled());
    assert!(autoclose.scene_dialogue_autoclose());

    let retail_pace = selectors_from(
        &[
            ("PSIV_DEBUG_AUTOCLOSE_SCENE", "1"),
            ("PSIV_DEBUG_RETAIL_PACE", "1"),
        ],
        &[],
    );
    assert!(retail_pace.retail_pace_enabled());
    assert!(
        !retail_pace.scene_dialogue_autoclose(),
        "retail pace must disable unseen scene dialogue autoclose"
    );

    let pace_without_autoclose = selectors_from(&[("PSIV_DEBUG_RETAIL_PACE", "1")], &[]);
    assert!(!pace_without_autoclose.retail_pace_enabled());
    assert!(!pace_without_autoclose.scene_dialogue_autoclose());

    // Shot/schedule bypasses title unless PSIV_DEBUG_TITLE_SHOT=1.
    let shot_only = selectors_from(&[("PSIV_DEBUG_SHOT", "/r/shot.png")], &[]);
    assert!(shot_only.title_bypassed());
    let shot_with_zero_title = selectors_from(
        &[
            ("PSIV_DEBUG_SHOT", "/r/shot.png"),
            ("PSIV_DEBUG_TITLE_SHOT", "0"),
        ],
        &[],
    );
    assert!(shot_with_zero_title.title_bypassed());
    let title_shot = selectors_from(
        &[
            ("PSIV_DEBUG_SHOT_SCHEDULE", "/r/schedule.json"),
            ("PSIV_DEBUG_TITLE_SHOT", "1"),
        ],
        &[],
    );
    assert!(
        !title_shot.title_bypassed(),
        "PSIV_DEBUG_TITLE_SHOT=1 must keep title screen active"
    );
    let title_shot_plus_event = selectors_from(
        &[
            ("PSIV_DEBUG_SHOT_SCHEDULE", "/r/schedule.json"),
            ("PSIV_DEBUG_TITLE_SHOT", "1"),
            ("PSIV_DEBUG_EVENT", "0x7D"),
        ],
        &[],
    );
    assert!(title_shot_plus_event.title_bypassed());

    // Hex formation/map vs decimal phase.
    let battle = selectors_from(
        &[
            ("PSIV_DEBUG_BATTLE_FORMATION", "D2"),
            ("PSIV_DEBUG_BATTLE_MAP", "0x81"),
            ("PSIV_DEBUG_BATTLE_PHASE", " 5568 "),
        ],
        &[],
    );
    assert_eq!(battle.battle_formation(), 0x00D2);
    assert_eq!(battle.battle_map(), Some(0x0081));
    assert_eq!(battle.battle_phase(), Some(5568));

    let bad_battle = selectors_from(
        &[
            ("PSIV_DEBUG_BATTLE_FORMATION", "not_hex"),
            ("PSIV_DEBUG_BATTLE_MAP", "10000"),
            ("PSIV_DEBUG_BATTLE_PHASE", "0x10"),
        ],
        &[],
    );
    assert!(bad_battle.present(DebugVar::BattleFormation));
    assert_eq!(bad_battle.battle_formation(), 0x008A);
    assert_eq!(bad_battle.battle_map(), None);
    assert_eq!(bad_battle.battle_phase(), None);
}

#[test]
fn save_slot_and_vehicle_precedence_never_add_silent_fallbacks() {
    // Env beats CLI arg even when the env value is invalid.
    let invalid_env = selectors_from(&[("PSIV_LOAD_SLOT", "9")], &["host", "--psiv-load-slot=2"]);
    assert_eq!(
        invalid_env.requested_save_slot(),
        RequestedSaveSlot::Invalid("9")
    );
    assert!(!invalid_env.title_bypassed());

    for bad in ["", "0", "4", " 1 ", "one"] {
        let selectors = selectors_from(&[("PSIV_LOAD_SLOT", bad)], &[]);
        assert_eq!(
            selectors.requested_save_slot(),
            RequestedSaveSlot::Invalid(bad)
        );
        assert!(!selectors.title_bypassed());
    }

    let from_arg = selectors_from(&[], &["host", "--psiv-load-slot=3", "--psiv-load-slot=1"]);
    assert_eq!(from_arg.requested_save_slot(), RequestedSaveSlot::Slot(2));
    assert!(from_arg.title_bypassed());

    // VehicleIndex does not fall back to Vehicle when invalid, and does not bypass title.
    let index_only = selectors_from(&[("PSIV_DEBUG_VEHICLE_INDEX", "2")], &[]);
    assert_eq!(index_only.debug_vehicle_index(), Some(2));
    assert!(!index_only.title_bypassed());

    let invalid_index = selectors_from(
        &[
            ("PSIV_DEBUG_VEHICLE_INDEX", "99"),
            ("PSIV_DEBUG_VEHICLE", "2"),
        ],
        &[],
    );
    assert_eq!(invalid_index.debug_vehicle_index(), None);
    assert!(invalid_index.title_bypassed());

    let vehicle_battle_fallback = selectors_from(
        &[
            ("PSIV_DEBUG_VEHICLE_INDEX", "99"),
            ("PSIV_DEBUG_VEHICLE_BATTLE", "0x88"),
        ],
        &[],
    );
    assert_eq!(vehicle_battle_fallback.debug_vehicle_index(), Some(1));
    assert!(vehicle_battle_fallback.title_bypassed());
}

#[cfg(unix)]
#[test]
fn non_unicode_env_values_and_arguments_preserve_exact_semantics() {
    let bad = non_unicode(&[0x66, 0xff]);
    let selectors = LaunchSelectors::from_lookup(
        |name| match name {
            "PSIV_DEBUG_EVENT" => Some(bad.clone()),
            "PSIV_DEBUG_CAMP" => Some(bad.clone()),
            "PSIV_LOAD_SLOT" => Some(bad.clone()),
            "PSIV_DEBUG_SHOT_SCHEDULE" => Some(bad.clone()),
            _ => None,
        },
        vec![
            bad.clone(),
            OsString::from("--psiv-debug-battle=0x8A"),
            OsString::from("--psiv-load-slot=2"),
        ],
    );

    assert!(selectors.present(DebugVar::Event));
    assert_eq!(selectors.value(DebugVar::Event), None);
    assert_eq!(selectors.hex_u16(DebugVar::Event), None);

    assert!(selectors.present(DebugVar::Camp));
    assert_eq!(selectors.camp_fixture(), None);

    // Non-Unicode PSIV_LOAD_SLOT yields value()==None, so --psiv-load-slot=2 applies.
    assert_eq!(selectors.requested_save_slot(), RequestedSaveSlot::Slot(1));
    assert_eq!(selectors.battle_argument(), Some("0x8A"));

    // Raw schedule path preserves non-Unicode bytes for OS file reads.
    assert_eq!(selectors.shot_schedule_path(), Some(Path::new(&bad)));
    let schedule = ShotSchedule::from_selector(&selectors, |path| {
        assert_eq!(path, Path::new(&bad));
        Err("not found".into())
    });
    assert!(schedule.error().is_some());
    assert_eq!(schedule.as_slice(), Some(&[][..]));

    // Non-Unicode camp alone does not bypass title, while non-Unicode event does.
    let camp_only = LaunchSelectors::from_lookup(
        |name| (name == "PSIV_DEBUG_CAMP").then(|| bad.clone()),
        Vec::new(),
    );
    assert!(!camp_only.title_bypassed());

    let event_only = LaunchSelectors::from_lookup(
        |name| (name == "PSIV_DEBUG_EVENT").then(|| bad.clone()),
        Vec::new(),
    );
    assert!(event_only.title_bypassed());
    let booted = boot_session(sandbox_data(), &event_only, &BootOptions::default())
        .expect("non-unicode event falls through to field");
    assert_eq!(booted.source, BootSource::Field);
    assert!(booted.session.title().is_none());
}

#[test]
fn schedule_preserves_order_and_invalid_schedule_never_falls_back_to_single_shot() {
    let selectors = selectors_from(
        &[
            ("PSIV_DEBUG_SHOT_SCHEDULE", "/virtual/schedule.json"),
            ("PSIV_DEBUG_SHOT", "/virtual/fallback.png"),
            ("PSIV_DEBUG_SHOT_FRAME", "514"),
            ("PSIV_DEBUG_STATE", "/virtual/fallback-state.json"),
            ("PSIV_DEBUG_TITLE_SHOT", "1"),
        ],
        &[],
    );

    let valid = ShotSchedule::from_selector(&selectors, |path| {
        assert_eq!(path, Path::new("/virtual/schedule.json"));
        Ok(r#"[
            {"tick": 514, "shot": "/virtual/first.png", "state": "/virtual/first.json"},
            {"tick": 514, "shot": "/virtual/second.png"},
            {"tick": 514, "shot": "/virtual/third.png", "state": "/virtual/third.json"}
        ]"#
        .to_owned())
    });
    assert!(valid.is_configured());
    assert!(valid.error().is_none());
    assert_eq!(
        valid.scheduled_at(514).cloned().collect::<Vec<_>>(),
        vec![
            ShotScheduleEntry {
                tick: 514,
                shot: "/virtual/first.png".into(),
                state: Some("/virtual/first.json".into()),
            },
            ShotScheduleEntry {
                tick: 514,
                shot: "/virtual/second.png".into(),
                state: None,
            },
            ShotScheduleEntry {
                tick: 514,
                shot: "/virtual/third.png".into(),
                state: Some("/virtual/third.json".into()),
            },
        ]
    );
    assert_eq!(
        selectors.shot_paths_at(&valid, 514),
        vec![
            "/virtual/first.png",
            "/virtual/second.png",
            "/virtual/third.png"
        ]
    );
    assert_eq!(
        selectors.title_shot_paths_at(&valid, 514),
        vec![
            "/virtual/first.png",
            "/virtual/second.png",
            "/virtual/third.png"
        ]
    );
    assert_eq!(
        selectors.state_paths_at(&valid, 514),
        vec!["/virtual/first.json", "/virtual/third.json"]
    );

    // Invalid schedule (either I/O error or malformed JSON) MUST capture nothing
    // and MUST NOT fall back to PSIV_DEBUG_SHOT or PSIV_DEBUG_STATE.
    for invalid in [
        ShotSchedule::from_selector(&selectors, |_| Err("permission denied".into())),
        ShotSchedule::from_selector(&selectors, |_| Ok("[]".into())),
        ShotSchedule::from_selector(&selectors, |_| {
            Ok(r#"[{"tick": 514, "shot": "/virtual/a.png", "extra": 1}]"#.into())
        }),
    ] {
        assert!(invalid.is_configured());
        assert!(invalid.error().is_some());
        assert_eq!(invalid.as_slice(), Some(&[][..]));
        assert!(selectors.shot_paths_at(&invalid, 514).is_empty());
        assert!(selectors.title_shot_paths_at(&invalid, 514).is_empty());
        assert!(selectors.state_paths_at(&invalid, 514).is_empty());
    }

    // Only an unset schedule allows single-shot selectors to apply.
    let single = selectors_from(
        &[
            ("PSIV_DEBUG_SHOT", "/virtual/sweep.png"),
            ("PSIV_DEBUG_SHOT_FRAME", "30"),
            ("PSIV_DEBUG_SHOT_LAST", "31"),
            ("PSIV_DEBUG_STATE", "/virtual/state.json"),
            ("PSIV_DEBUG_TITLE_SHOT", "1"),
        ],
        &[],
    );
    let unset =
        ShotSchedule::from_selector(&single, |_| unreachable!("unset schedule never reads"));
    assert_eq!(unset, ShotSchedule::Unset);
    assert_eq!(
        single.shot_paths_at(&unset, 30),
        vec!["/virtual/sweep-t30.png"]
    );
    assert_eq!(
        single.shot_paths_at(&unset, 31),
        vec!["/virtual/sweep-t31.png"]
    );
    assert_eq!(
        single.title_shot_paths_at(&unset, 30),
        vec!["/virtual/sweep.png"]
    );
    assert!(single.title_shot_paths_at(&unset, 31).is_empty());
    assert_eq!(
        single.state_paths_at(&unset, 30),
        vec!["/virtual/state.json"]
    );
    assert!(single.state_paths_at(&unset, 31).is_empty());
}

#[test]
fn synthetic_boot_precedence_and_failure_paths_never_silently_fallback() {
    let data = sandbox_data();
    let scratch = psiv_testkit::scratch_dir("harness-launch-boot");
    let store = SaveStore::new(scratch.join("saves"));

    // Prepare a real saved slot 0 inside the isolated scratch store.
    let seed = Session::start(data.clone())
        .with_saves(store.clone())
        .new_game()
        .expect("sandbox new game starts");
    seed.save_slot(0).expect("save slot 0");

    // 1. Default empty selectors start at the title screen with no store or vehicle.
    let title = boot_session(
        data.clone(),
        &LaunchSelectors::default(),
        &BootOptions::default(),
    )
    .expect("default boots title");
    assert_eq!(title.source, BootSource::Title);
    assert!(title.session.title().is_some());
    assert_eq!(title.slot_issue, None);
    assert_eq!(title.mounted_vehicle, None);
    assert!(title.session.save_store().is_none());

    // 2. Shot selector bypasses title unless TitleShot=1, and never creates shot files.
    let unused_shot = scratch.join("never-written.png");
    let shot_str = unused_shot.to_string_lossy().into_owned();
    let field_shot = selectors_from(&[("PSIV_DEBUG_SHOT", &shot_str)], &[]);
    let booted_field = boot_session(data.clone(), &field_shot, &BootOptions::default())
        .expect("shot bypasses title");
    assert_eq!(booted_field.source, BootSource::Field);
    assert!(booted_field.session.title().is_none());
    assert!(!unused_shot.exists(), "boot must never write shot files");

    let title_shot = selectors_from(
        &[
            ("PSIV_DEBUG_SHOT", &shot_str),
            ("PSIV_DEBUG_TITLE_SHOT", "1"),
        ],
        &[],
    );
    let booted_title = boot_session(data.clone(), &title_shot, &BootOptions::default())
        .expect("title shot stays at title");
    assert_eq!(booted_title.source, BootSource::Title);
    assert!(booted_title.session.title().is_some());

    // 3. Tier 1 (Camp) and Tier 2 (EncounterEntry) fail closed on sandbox pack
    //    even when a valid saved slot exists — no silent fallback.
    let with_store = BootOptions {
        store: Some(&store),
        ..BootOptions::default()
    };
    for raw in ["1", "telepipe"] {
        let camp = selectors_from(
            &[
                ("PSIV_DEBUG_CAMP", raw),
                ("PSIV_DEBUG_ENCOUNTER_ENTRY", "0x8A"),
                ("PSIV_LOAD_SLOT", "1"),
            ],
            &[],
        );
        match boot_session(data.clone(), &camp, &with_store) {
            Err(BootError::CampFixture(_)) => {}
            Err(other) => panic!("expected CampFixture error for {raw:?}, got {other:?}"),
            Ok(outcome) => {
                panic!(
                    "expected CampFixture error for {raw:?}, got {:?}",
                    outcome.source
                )
            }
        }
    }

    let encounter = selectors_from(
        &[
            ("PSIV_DEBUG_CAMP", "0"),
            ("PSIV_DEBUG_ENCOUNTER_ENTRY", "0x8A"),
            ("PSIV_LOAD_SLOT", "1"),
        ],
        &[],
    );
    match boot_session(data.clone(), &encounter, &with_store) {
        Err(BootError::EncounterEntryFixture(_)) => {}
        Err(other) => panic!("expected EncounterEntryFixture error, got {other:?}"),
        Ok(outcome) => panic!(
            "expected EncounterEntryFixture error, got {:?}",
            outcome.source
        ),
    }

    // 4. Tier 3 (Event) falls through when scene_fixture returns None or Some(Err)
    //    to Tier 4 (saved slot) or Tier 5 (Field).
    let event_to_slot = selectors_from(
        &[("PSIV_DEBUG_EVENT", "0x8007"), ("PSIV_LOAD_SLOT", "1")],
        &[],
    );
    let loaded = boot_session(data.clone(), &event_to_slot, &with_store)
        .expect("scene fixture error falls through to saved slot");
    assert_eq!(loaded.source, BootSource::LoadedSlot(0));
    assert_eq!(loaded.slot_issue, None);

    let event_to_field = selectors_from(&[("PSIV_DEBUG_EVENT", "0x1234")], &[]);
    let field = boot_session(data.clone(), &event_to_field, &with_store)
        .expect("unknown event fixture falls through to field");
    assert_eq!(field.source, BootSource::Field);
    assert_eq!(field.slot_issue, None);

    // 5. Tier 4 slot continuation propagates mod_scenes and battle_rng, and
    //    reports every refusal/failure explicitly without touching missing dirs.
    let script = r#"
        scene 0x7F01
        name "Harness Integration Mod Scene"
        set_flag event:0x05
        end
    "#;
    let compiled = psiv_data::parse_scene_script(script).expect("compile script");
    let mut mod_scenes = BTreeMap::new();
    mod_scenes.insert(compiled.event_id, compiled);

    let slot_via_arg = selectors_from(&[], &["host", "--psiv-load-slot=1"]);
    let mod_options = BootOptions {
        store: Some(&store),
        mod_scenes: Some(&mod_scenes),
        entry_override: None,
        battle_rng: BattleRngMode::Fair,
        step_frames: StepFrames::default(),
    };
    let mut loaded_mod = boot_session(data.clone(), &slot_via_arg, &mod_options)
        .expect("slot loads with mod scenes");
    assert_eq!(loaded_mod.source, BootSource::LoadedSlot(0));
    assert_eq!(loaded_mod.slot_issue, None);
    assert_eq!(loaded_mod.session.battle_rng_mode(), BattleRngMode::Fair);
    assert!(loaded_mod.session.debug_start_event(0x7F01));
    assert_eq!(
        loaded_mod.session.runtime().scene_event(),
        Some(EventIndex(0x7F01))
    );
    for _ in 0..4 {
        let _ = loaded_mod.session.frame(Pad::default());
    }
    assert!(
        loaded_mod
            .session
            .runtime()
            .game()
            .is_set(Flag::event(0x05))
    );

    let slot_without_store = boot_session(
        data.clone(),
        &selectors_from(&[("PSIV_LOAD_SLOT", "1")], &[]),
        &BootOptions::default(),
    )
    .expect("missing store refuses slot and boots field");
    assert_eq!(slot_without_store.source, BootSource::Field);
    assert_eq!(
        slot_without_store.slot_issue,
        Some(SlotBootIssue::NoSaveDirectory { slot: 0 })
    );

    let empty_slot = boot_session(
        data.clone(),
        &selectors_from(&[("PSIV_LOAD_SLOT", "2")], &[]),
        &with_store,
    )
    .expect("empty slot falls back to field");
    assert_eq!(empty_slot.source, BootSource::Field);
    assert!(matches!(
        empty_slot.slot_issue,
        Some(SlotBootIssue::LoadFailed { slot: 1, .. })
    ));

    let invalid_slot = boot_session(
        data.clone(),
        &selectors_from(&[("PSIV_LOAD_SLOT", "9")], &[]),
        &with_store,
    )
    .expect("invalid slot does not bypass title");
    assert_eq!(invalid_slot.source, BootSource::Title);
    assert_eq!(
        invalid_slot.slot_issue,
        Some(SlotBootIssue::InvalidSelector("9".into()))
    );

    // 6. Tier 6 vehicle mount applies post-boot with exact title-bypass semantics.
    let vehicle = boot_session(
        data.clone(),
        &selectors_from(&[("PSIV_DEBUG_VEHICLE", "2")], &[]),
        &BootOptions::default(),
    )
    .expect("vehicle selector boots field and mounts");
    assert_eq!(vehicle.source, BootSource::Field);
    assert_eq!(vehicle.mounted_vehicle, Some(2));
    assert_eq!(vehicle.session.runtime().game().vehicle_index(), 2);

    let vehicle_index = boot_session(
        data.clone(),
        &selectors_from(&[("PSIV_DEBUG_VEHICLE_INDEX", "3")], &[]),
        &BootOptions::default(),
    )
    .expect("vehicle index keeps title and mounts");
    assert_eq!(vehicle_index.source, BootSource::Title);
    assert_eq!(vehicle_index.mounted_vehicle, Some(3));
    assert_eq!(vehicle_index.session.runtime().game().vehicle_index(), 3);

    let vehicle_battle = boot_session(
        data,
        &selectors_from(&[("PSIV_DEBUG_VEHICLE_BATTLE", "0x88")], &[]),
        &BootOptions::default(),
    )
    .expect("vehicle battle mounts default Land Rover");
    assert_eq!(vehicle_battle.source, BootSource::Field);
    assert_eq!(vehicle_battle.mounted_vehicle, Some(1));
    assert_eq!(vehicle_battle.session.runtime().game().vehicle_index(), 1);
}

#[test]
fn opening_input_probe_requires_retail_startup_and_reports_conflicts() {
    let data = sandbox_data();
    let valid = selectors_from(
        &[
            ("PSIV_DEBUG_OPENING_INPUT", "up"),
            ("PSIV_DEBUG_TITLE_AUTOSTART", "1"),
            ("PSIV_DEBUG_AUTOCLOSE_SCENE", "1"),
            ("PSIV_DEBUG_TITLE_SHOT", "1"),
            ("PSIV_DEBUG_SHOT", "/virtual/opening.png"),
            ("PSIV_DEBUG_STATE", "/virtual/opening.json"),
            ("PSIV_DEBUG_INPUT", "1"),
            ("PSIV_DEBUG_SCENE_TICKS", "1"),
        ],
        &[],
    );
    assert_eq!(valid.opening_input_probe(), Ok(Some(OpeningInputProbe::Up)));
    let booted = boot_session(data.clone(), &valid, &BootOptions::default())
        .expect("valid opening probe boots the retail title");
    assert_eq!(booted.source, BootSource::Title);
    assert!(booted.session.title().is_some());

    let cases = [
        (
            vec![
                ("PSIV_DEBUG_OPENING_INPUT", "1"),
                ("PSIV_DEBUG_AUTOCLOSE_SCENE", "1"),
            ],
            OpeningInputConflict::TitleAutostartRequired,
        ),
        (
            vec![
                ("PSIV_DEBUG_OPENING_INPUT", "1"),
                ("PSIV_DEBUG_TITLE_AUTOSTART", "1"),
            ],
            OpeningInputConflict::DialogueAutocloseRequired,
        ),
        (
            vec![
                ("PSIV_DEBUG_OPENING_INPUT", "1"),
                ("PSIV_DEBUG_TITLE_AUTOSTART", "1"),
                ("PSIV_DEBUG_AUTOCLOSE_SCENE", "1"),
                ("PSIV_DEBUG_RETAIL_PACE", "1"),
            ],
            OpeningInputConflict::RetailPace,
        ),
        (
            vec![
                ("PSIV_DEBUG_OPENING_INPUT", "1"),
                ("PSIV_DEBUG_TITLE_AUTOSTART", "1"),
                ("PSIV_DEBUG_AUTOCLOSE_SCENE", "1"),
                ("PSIV_DEBUG_SHOT", "/virtual/opening.png"),
            ],
            OpeningInputConflict::Startup,
        ),
        (
            vec![
                ("PSIV_DEBUG_OPENING_INPUT", "1"),
                ("PSIV_DEBUG_TITLE_AUTOSTART", "1"),
                ("PSIV_DEBUG_AUTOCLOSE_SCENE", "1"),
                ("PSIV_LOAD_SLOT", "1"),
            ],
            OpeningInputConflict::Startup,
        ),
        (
            vec![("PSIV_DEBUG_OPENING_INPUT", "sideways")],
            OpeningInputConflict::InvalidValue("sideways".into()),
        ),
    ];
    for (env, expected) in cases {
        let selectors = selectors_from(&env, &[]);
        match boot_session(data.clone(), &selectors, &BootOptions::default()) {
            Err(BootError::OpeningInput(conflict)) => {
                assert_eq!(conflict, expected, "{env:?}");
            }
            Err(other) => panic!("expected opening input conflict {expected:?}, got {other:?}"),
            Ok(outcome) => panic!(
                "expected opening input conflict {expected:?}, got {:?}",
                outcome.source
            ),
        }
    }

    // The native tape owns input and clears the probe before validation.
    let tape = selectors_from(
        &[
            ("PSIV_NATIVE_TAPE", "1"),
            ("PSIV_DEBUG_OPENING_INPUT", "1"),
            ("PSIV_DEBUG_TITLE_AUTOSTART", "1"),
            ("PSIV_DEBUG_AUTOCLOSE_SCENE", "1"),
        ],
        &[],
    );
    assert_eq!(tape.opening_input_probe(), Ok(None));
    let booted = boot_session(data, &tape, &BootOptions::default())
        .expect("native tape clears the opening probe");
    assert_eq!(booted.source, BootSource::Title);
}

#[test]
fn start_failure_and_boot_session_config_wire_switches_cleanly() {
    let selectors = selectors_from(
        &[
            ("PSIV_DEBUG_TITLE_AUTOSTART", "1"),
            ("PSIV_DEBUG_AUTOCLOSE_SCENE", "1"),
        ],
        &[],
    );
    let config: BootSessionConfig<'_> = BootOptions {
        battle_rng: BattleRngMode::Seeded(0x1234),
        ..BootOptions::default()
    }
    .session_config(&selectors);
    assert!(config.title_autostart);
    assert!(config.scene_dialogue_autoclose);
    assert_eq!(config.battle_rng, BattleRngMode::Seeded(0x1234));

    // Corrupting game_start.map.id in an isolated scratch copy exercises BootError::Start.
    let scratch = psiv_testkit::scratch_dir("harness-launch-bad-start");
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), scratch.path());
    let manifest_path = scratch.join("manifest.json");
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&manifest_path).expect("read manifest"))
            .expect("parse manifest");
    manifest["game_start"]["map"]["id"] = serde_json::json!(999);
    std::fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).expect("encode manifest"),
    )
    .expect("write manifest");

    let broken = GameData::load(scratch.path()).expect("manifest loads");
    match boot_session(broken, &LaunchSelectors::default(), &BootOptions::default()) {
        Err(BootError::Start(_)) => {}
        Err(other) => panic!("expected BootError::Start, got {other:?}"),
        Ok(outcome) => panic!("expected BootError::Start, got {:?}", outcome.source),
    }
}
