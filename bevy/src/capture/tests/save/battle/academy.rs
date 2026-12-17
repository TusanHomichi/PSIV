use super::*;

const EVENT_ENV: &str = "PSIV_DEBUG_EVENT";
const AUTOCLOSE_ENV: &str = "PSIV_DEBUG_AUTOCLOSE_SCENE";
const ACADEMY_EVENT: &str = "0x6B";

fn academy_fixture(visible: usize) -> BattleFixture {
    let mut f = BattleFixture::new(visible);
    f.base.env.remove(BATTLE_ENV);
    f.base.env.insert(EVENT_ENV.into(), ACADEMY_EVENT.into());
    f.base.env.insert(AUTOCLOSE_ENV.into(), "1".into());
    f
}

#[test]
fn academy_event_preflight_accepts_hex_variants_slots_and_schedules_without_side_effects() {
    for visible in 1..=3 {
        academy_fixture(visible).accept();
    }

    let mut f = academy_fixture(2);
    for event in ["0x6B", "6B"] {
        f.base.env.insert(EVENT_ENV.into(), event.into());
        f.accept();
    }

    let shot = f.base.output.join("frame.png");
    let state = f.base.output.join("state.json");
    f.set_schedule(json!([{"tick": 32, "shot": &shot, "state": &state}]));
    f.set_tape(
        TapeStart::Save {
            hash: source_hash(&f.base),
        },
        battle_pads(32),
    );
    f.accept();

    let shot2 = f.base.output.join("frame-2.png");
    let state2 = f.base.output.join("state-2.json");
    f.set_schedule(json!([
        {"tick": 31, "shot": &shot, "state": &state},
        {"tick": DEFAULT_MAX_TICK, "shot": &shot2, "state": &state2},
    ]));
    f.set_tape(
        TapeStart::Save {
            hash: source_hash(&f.base),
        },
        battle_pads(DEFAULT_MAX_TICK),
    );
    f.accept();
}

#[test]
fn academy_event_preflight_requires_autoclose_and_rejects_mixed_or_standalone_selectors() {
    let f = academy_fixture(2);
    f.accept();

    for event in ["0x6B", "6B"] {
        let mut without_autoclose = f.base.env.clone();
        without_autoclose.insert(EVENT_ENV.into(), event.into());
        without_autoclose.remove(AUTOCLOSE_ENV);
        f.refuse_with(
            &without_autoclose,
            &f.tape,
            &format!("event {event} without autoclose"),
        );
    }

    for bad_autoclose in ["", "0", "2", "true", " 1 "] {
        f.refuse_env(AUTOCLOSE_ENV, bad_autoclose);
    }

    for battle in ["0", ""] {
        f.refuse_env(BATTLE_ENV, battle);
    }
    let mut mixed_no_autoclose = f.base.env.clone();
    mixed_no_autoclose.remove(AUTOCLOSE_ENV);
    mixed_no_autoclose.insert(BATTLE_ENV.into(), "0".into());
    f.refuse_with(
        &mixed_no_autoclose,
        &f.tape,
        "mixed battle and event without autoclose",
    );

    f.accept();

    let direct = BattleFixture::new(2);
    direct.accept();
    for value in ["1", "0", ""] {
        direct.refuse_env(AUTOCLOSE_ENV, value);
    }
    direct.refuse_env(EVENT_ENV, "");
    direct.accept();
}

#[test]
fn academy_event_preflight_rejects_unsupported_events_event_frame_selectors_and_missing_seed() {
    let f = academy_fixture(2);
    f.accept();

    let mut missing_event = f.base.env.clone();
    missing_event.remove(EVENT_ENV);
    f.refuse_with(&missing_event, &f.tape, "missing event with autoclose");

    for event in [
        "", "xyz", "0x", "0x10000", "0x0", "0x6A", "0x6C", "0x0001", "0x007D", "0x8007", "0x8021",
    ] {
        f.refuse_env(EVENT_ENV, event);
    }

    for frame in ["30", "31", "35", "29", "", "abc"] {
        f.refuse_env("PSIV_DEBUG_EVENT_FRAME", frame);
    }

    f.refuse_env("PSIV_SETTINGS", "");
    f.refuse_env("PSIV_SETTINGS", f.base.root.join("settings.json"));
    for (key, value) in [
        ("PSIV_DEBUG_CAMP", "1"),
        ("PSIV_DEBUG_ENCOUNTER_ENTRY", "0"),
        ("PSIV_DEBUG_BATTLE_FORMATION", "0"),
        ("PSIV_DEBUG_BATTLE_WINDOW", "0"),
        ("PSIV_DEBUG_BATTLE_MAP", "10"),
        ("PSIV_DEBUG_BATTLE_PHASE", "0"),
        ("PSIV_DEBUG_VEHICLE", "1"),
        ("PSIV_DEBUG_VEHICLE_BATTLE", "0"),
        ("PSIV_DEBUG_VEHICLE_INDEX", "1"),
        ("PSIV_DEBUG_SHOP", "0"),
        ("PSIV_DEBUG_SHOT", "extra.png"),
        ("PSIV_DEBUG_SHOT_FRAME", "180"),
        ("PSIV_DEBUG_STATE", "extra.json"),
        ("PSIV_DEBUG_TITLE_AUTOSTART", "1"),
        ("PSIV_DEBUG_TITLE_SHOT", "1"),
        ("PSIV_DEBUG_RETAIL_PACE", "1"),
        ("PSIV_DEBUG_OPENING_INPUT", "1"),
        ("PSIV_NATIVE_TAPE", "1"),
    ] {
        f.refuse_env(key, value);
    }

    let mut no_seed = f.base.env.clone();
    no_seed.remove("PSIV_LOAD_SLOT");
    no_seed.remove(SOURCE_ENV);
    f.refuse_with(&no_seed, &f.tape, "missing source save and slot");

    for key in ["PSIV_LOAD_SLOT", SOURCE_ENV] {
        let mut missing = f.base.env.clone();
        missing.remove(key);
        f.refuse_with(&missing, &f.tape, &format!("missing {key}"));
        f.refuse_env(key, "");
    }

    for slot in ["0", "1", "3", "4", "abc"] {
        f.refuse_env("PSIV_LOAD_SLOT", slot);
    }

    f.accept();
}

#[test]
fn academy_event_preflight_enforces_same_schedule_and_tape_conditions() {
    let mut f = academy_fixture(2);
    f.accept();

    let mut missing_schedule = f.base.env.clone();
    missing_schedule.remove("PSIV_DEBUG_SHOT_SCHEDULE");
    f.refuse_with(&missing_schedule, &f.tape, "missing schedule");

    let shot = f.base.output.join("frame.png");
    let state = f.base.output.join("state.json");
    for (label, schedule) in [
        (
            "tick 30 boundary",
            json!([{"tick": 30, "shot": &shot, "state": &state}]),
        ),
        (
            "missing state",
            json!([{"tick": DEFAULT_MAX_TICK, "shot": &shot}]),
        ),
    ] {
        f.set_schedule(schedule);
        f.refuse_with(&f.base.env, &f.tape, label);
    }
    f.set_schedule(json!([{
        "tick": DEFAULT_MAX_TICK,
        "shot": &shot,
        "state": &state,
    }]));

    let hash = source_hash(&f.base);
    let valid_tape = f.tape_bytes.clone();

    f.set_tape(TapeStart::NewGame, battle_pads(DEFAULT_MAX_TICK));
    f.refuse_with(&f.base.env, &f.tape, "new-game tape");

    f.set_tape(
        TapeStart::Save { hash: hash ^ 1 },
        battle_pads(DEFAULT_MAX_TICK),
    );
    f.refuse_with(&f.base.env, &f.tape, "wrong save hash");

    for (label, pads) in [
        ("one frame short", battle_pads(DEFAULT_MAX_TICK - 1)),
        ("one frame long", battle_pads(DEFAULT_MAX_TICK + 1)),
        (
            "all-neutral tape",
            vec![0u8; usize::try_from(DEFAULT_MAX_TICK - 1).unwrap()],
        ),
    ] {
        f.set_tape(TapeStart::Save { hash }, pads);
        f.refuse_with(&f.base.env, &f.tape, label);
    }

    let mut early_press = battle_pads(DEFAULT_MAX_TICK);
    early_press[29] = 0x20;
    f.set_tape(TapeStart::Save { hash }, early_press);
    f.refuse_with(&f.base.env, &f.tape, "press at tick 30");

    f.set_tape_bytes(valid_tape);
    f.accept();
}

// Give the sandbox encounter the event-table entry requested by $006B.
// The same save, event, loading period and readback are used for each case.
fn run_entry(shot: u64, press: usize, expect_pass: bool) {
    let mut f = academy_fixture(1);
    let pack = f.base.root.join("sandbox");
    crate::test_support::copy_dir_all(&default_sandbox_pack(), &pack);
    let path = pack.join("battle").join("formations.json");
    let mut table: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let mut boss = table["formations"][0].clone();
    boss.as_object_mut().unwrap().remove("id");
    boss["event_battle_index"] = json!(0);
    table["boss_formation_count"] = json!(1);
    table["boss_formations"] = json!([boss]);
    fs::write(&path, serde_json::to_vec(&table).unwrap()).unwrap();
    let pack_hash = hash_directory_tree(&pack).unwrap();
    f.base
        .env
        .insert("PSIV_RUNTIME_PACK".into(), pack.clone().into_os_string());

    let schedule: Vec<_> = [shot, 242]
        .into_iter()
        .map(|tick| {
            json!({
                "tick": tick,
                "shot": f.base.output.join(format!("{tick}.png")),
                "state": f.base.output.join(format!("{tick}.json")),
            })
        })
        .collect();
    f.set_schedule(json!(schedule));
    let mut pads = vec![0; 241];
    pads[press - 1] = 0x20;
    f.set_tape(
        TapeStart::Save {
            hash: source_hash(&f.base),
        },
        pads,
    );
    let mut readbacks = 0;
    let result = f.run(&f.plan(), |app| {
        readbacks += 1;
        non_gpu_live_plane_rgb24(app)
    });
    if expect_pass {
        result.unwrap();
        assert_eq!(readbacks, 2);
        let wire = fs::read(&f.base.receipt).unwrap();
        let receipt: Value = serde_json::from_slice(&wire).unwrap();
        assert!(serde_json::from_slice::<CaptureReceipt>(&wire).is_err());
        assert_eq!(receipt["event"], 0x6B);
        assert_eq!(receipt["event_battle"], 0);
        assert!(receipt.get("formation").is_none());
        let state: Value =
            serde_json::from_slice(&fs::read(f.base.output.join("242.json")).unwrap()).unwrap();
        assert_eq!(state["battle"]["menu"]["actor"], 1);
        assert_eq!(
            state["visible_enemies"],
            json!([state["battle"]["enemies"][0]["fighter"]])
        );
    } else {
        let error = result.unwrap_err();
        assert!(
            error.contains("expected live EventBattle(0) at completed tick 30"),
            "{error}"
        );
        assert_eq!(readbacks, 0);
        assert!(!f.base.receipt.exists());
        assert_eq!(fs::read_dir(&f.base.output).unwrap().count(), 2);
    }
    assert_eq!(hash_directory_tree(&pack).unwrap(), pack_hash);
    assert_eq!(fs::read(&f.tape).unwrap(), f.tape_bytes);
    f.base.assert_inputs();
}

#[test]
fn the_scene_must_reach_its_battle_before_a_shot_or_a_button() {
    run_entry(210, 220, true);
    run_entry(31, 220, false);
    run_entry(210, 31, false);
}
