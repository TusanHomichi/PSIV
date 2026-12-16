mod academy;
mod replay;

use super::*;
use psiv_runtime::tape::{Tape, TapeStart, fnv1a64};

const BATTLE_ENV: &str = "PSIV_DEBUG_BATTLE";
const DEFAULT_MAX_TICK: u64 = 34;

fn source_hash(f: &Fixture) -> u64 {
    fnv1a64(&fs::read(&f.source).unwrap())
}

fn battle_pads(max_tick: u64) -> Vec<u8> {
    let len = usize::try_from(max_tick - 1).unwrap();
    assert!(len > 30);
    let mut pads = vec![0u8; len];
    pads[30] = 0x20;
    pads
}

fn render_tape(start: TapeStart, pads: Vec<u8>) -> Vec<u8> {
    Tape { start, pads }.render().into_bytes()
}

fn set_schedule(f: &mut Fixture, entries: Value) {
    f.schedule = serde_json::to_vec(&entries).unwrap();
    fs::write(f.output.join("schedule.json"), &f.schedule).unwrap();
}

struct BattleFixture {
    base: Fixture,
    tape: PathBuf,
    tape_bytes: Vec<u8>,
}

impl BattleFixture {
    fn new(visible: usize) -> Self {
        let mut base = Fixture::new(visible);
        base.env.insert(BATTLE_ENV.into(), "0".into());
        let schedule = json!([{
            "tick": DEFAULT_MAX_TICK,
            "shot": base.output.join("frame.png"),
            "state": base.output.join("state.json"),
        }]);
        set_schedule(&mut base, schedule);
        let tape = base.root.join("input.tape");
        let tape_bytes = render_tape(
            TapeStart::Save {
                hash: source_hash(&base),
            },
            battle_pads(DEFAULT_MAX_TICK),
        );
        fs::write(&tape, &tape_bytes).unwrap();
        Self {
            base,
            tape,
            tape_bytes,
        }
    }

    fn set_schedule(&mut self, entries: Value) {
        set_schedule(&mut self.base, entries);
    }

    fn set_tape_bytes(&mut self, bytes: Vec<u8>) {
        self.tape_bytes = bytes;
        fs::write(&self.tape, &self.tape_bytes).unwrap();
    }

    fn set_tape(&mut self, start: TapeStart, pads: Vec<u8>) {
        self.set_tape_bytes(render_tape(start, pads));
    }

    fn assert_untouched(&self) {
        self.base.assert_empty();
        assert_eq!(fs::read_dir(&self.base.output).unwrap().count(), 2);
        assert_eq!(fs::read(&self.tape).unwrap(), self.tape_bytes);
        self.base.assert_inputs();
    }

    fn accept(&self) {
        let _ = CapturePlan::prepare_battle(
            &self.base.receipt,
            &self.tape,
            env_lookup_from(&self.base.env),
        )
        .unwrap();
        self.assert_untouched();
    }

    fn refuse_with(&self, env: &Env, tape: &Path, label: &str) {
        let error = CapturePlan::prepare_battle(&self.base.receipt, tape, env_lookup_from(env))
            .err()
            .unwrap_or_else(|| panic!("battle preflight must refuse {label}"));
        assert!(!error.trim().is_empty(), "{label}");
        self.assert_untouched();
    }

    fn refuse_env(&self, key: &str, value: impl Into<OsString>) {
        let mut env = self.base.env.clone();
        let value = value.into();
        env.insert(key.into(), value.clone());
        self.refuse_with(&env, &self.tape, &format!("{key}={value:?}"));
    }
}

#[test]
fn battle_preflight_accepts_valid_inputs_without_side_effects() {
    for visible in 1..=3 {
        BattleFixture::new(visible).accept();
    }

    let mut f = BattleFixture::new(2);
    f.base.env.insert(BATTLE_ENV.into(), "0x0".into());
    f.accept();
    f.base.env.insert(BATTLE_ENV.into(), "0".into());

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
        {"tick": 34, "shot": &shot2, "state": &state2},
    ]));
    f.set_tape(
        TapeStart::Save {
            hash: source_hash(&f.base),
        },
        battle_pads(34),
    );
    f.accept();
}

#[test]
fn battle_preflight_requires_source_save_slot_formation_and_selector_isolation() {
    let f = BattleFixture::new(2);
    f.accept();

    for key in ["PSIV_LOAD_SLOT", SOURCE_ENV, BATTLE_ENV] {
        let mut env = f.base.env.clone();
        env.remove(key);
        f.refuse_with(&env, &f.tape, &format!("missing {key}"));
        f.refuse_env(key, "");
    }

    let mut no_save = f.base.env.clone();
    no_save.remove("PSIV_LOAD_SLOT");
    no_save.remove(SOURCE_ENV);
    f.refuse_with(&no_save, &f.tape, "missing source save and slot");

    for slot in ["0", "1", "3", "4", "abc"] {
        f.refuse_env("PSIV_LOAD_SLOT", slot);
    }

    for formation in ["xyz", "0x10000", "0x88", "88", "0x89", "89"] {
        f.refuse_env(BATTLE_ENV, formation);
    }

    f.refuse_env("PSIV_SETTINGS", f.base.root.join("settings.json"));
    for (key, value) in [
        ("PSIV_DEBUG_CAMP", "1"),
        ("PSIV_DEBUG_ENCOUNTER_ENTRY", "0"),
        ("PSIV_DEBUG_BATTLE_FORMATION", "0"),
        ("PSIV_DEBUG_BATTLE_WINDOW", "0"),
        ("PSIV_DEBUG_BATTLE_MAP", "10"),
        ("PSIV_DEBUG_BATTLE_PHASE", "0"),
        ("PSIV_DEBUG_EVENT", "0x0001"),
        ("PSIV_DEBUG_EVENT_FRAME", "30"),
        ("PSIV_DEBUG_VEHICLE", "1"),
        ("PSIV_DEBUG_VEHICLE_BATTLE", "0"),
        ("PSIV_DEBUG_SHOP", "0"),
        ("PSIV_DEBUG_SHOT", "extra.png"),
        ("PSIV_DEBUG_SHOT_FRAME", "180"),
        ("PSIV_DEBUG_STATE", "extra.json"),
        ("PSIV_DEBUG_TITLE_AUTOSTART", "1"),
        ("PSIV_DEBUG_AUTOCLOSE_SCENE", "1"),
        ("PSIV_DEBUG_RETAIL_PACE", "1"),
        ("PSIV_DEBUG_OPENING_INPUT", "1"),
        ("PSIV_NATIVE_TAPE", "1"),
    ] {
        f.refuse_env(key, value);
    }
}

#[test]
fn battle_preflight_requires_post_entry_schedule_ticks_with_states() {
    let mut f = BattleFixture::new(2);
    f.accept();

    let mut missing_schedule = f.base.env.clone();
    missing_schedule.remove("PSIV_DEBUG_SHOT_SCHEDULE");
    f.refuse_with(&missing_schedule, &f.tape, "missing schedule");

    let shot = f.base.output.join("frame.png");
    let state = f.base.output.join("state.json");
    let shot2 = f.base.output.join("frame-2.png");
    let state2 = f.base.output.join("state-2.json");

    for (label, schedule) in [
        (
            "tick 1",
            json!([{"tick": 1, "shot": &shot, "state": &state}]),
        ),
        (
            "tick 30 boundary",
            json!([{"tick": 30, "shot": &shot, "state": &state}]),
        ),
        (
            "mixed tick 30 and 34",
            json!([
                {"tick": 30, "shot": &shot, "state": &state},
                {"tick": 34, "shot": &shot2, "state": &state2},
            ]),
        ),
        ("missing state", json!([{"tick": 34, "shot": &shot}])),
        (
            "missing state on second entry",
            json!([
                {"tick": 31, "shot": &shot, "state": &state},
                {"tick": 34, "shot": &shot2},
            ]),
        ),
        (
            "missing state on first entry",
            json!([
                {"tick": 31, "shot": &shot},
                {"tick": 34, "shot": &shot2, "state": &state2},
            ]),
        ),
    ] {
        f.set_schedule(schedule);
        f.refuse_with(&f.base.env, &f.tape, label);
    }

    f.set_schedule(json!([{"tick": 31, "shot": &shot, "state": &state}]));
    f.set_tape(
        TapeStart::Save {
            hash: source_hash(&f.base),
        },
        vec![0u8; 30],
    );
    f.refuse_with(&f.base.env, &f.tape, "max_tick 31 has no post-30 input");

    f.set_schedule(json!([{"tick": DEFAULT_MAX_TICK, "shot": &shot, "state": &state}]));
    f.set_tape(
        TapeStart::Save {
            hash: source_hash(&f.base),
        },
        battle_pads(DEFAULT_MAX_TICK),
    );
    f.accept();
}

#[test]
fn battle_preflight_validates_tape_start_hash_length_and_input_window() {
    let mut f = BattleFixture::new(2);
    f.accept();

    let hash = source_hash(&f.base);
    let valid_bytes = f.tape_bytes.clone();

    f.set_tape_bytes(b"not a tape\n".to_vec());
    f.refuse_with(&f.base.env, &f.tape, "malformed tape");

    f.set_tape(TapeStart::NewGame, battle_pads(DEFAULT_MAX_TICK));
    f.refuse_with(&f.base.env, &f.tape, "new-game start");

    f.set_tape(
        TapeStart::Save { hash: hash ^ 1 },
        battle_pads(DEFAULT_MAX_TICK),
    );
    f.refuse_with(&f.base.env, &f.tape, "wrong save hash");

    for (label, pads) in [
        ("empty tape", Vec::new()),
        ("one frame short", battle_pads(DEFAULT_MAX_TICK - 1)),
        ("one frame long", battle_pads(DEFAULT_MAX_TICK + 1)),
    ] {
        f.set_tape(TapeStart::Save { hash }, pads);
        f.refuse_with(&f.base.env, &f.tape, label);
    }

    for (label, early_index) in [("press at tick 1", 0usize), ("press at tick 30", 29usize)] {
        let mut pads = battle_pads(DEFAULT_MAX_TICK);
        pads[early_index] = 0x20;
        f.set_tape(TapeStart::Save { hash }, pads);
        f.refuse_with(&f.base.env, &f.tape, label);
    }

    f.set_tape(
        TapeStart::Save { hash },
        vec![0u8; usize::try_from(DEFAULT_MAX_TICK - 1).unwrap()],
    );
    f.refuse_with(&f.base.env, &f.tape, "all-neutral tape");

    f.set_tape_bytes(valid_bytes);
    f.accept();
}

#[test]
fn battle_preflight_bounds_encoded_bytes_and_expanded_ticks_separately() {
    let mut f = BattleFixture::new(1);
    let start = TapeStart::Save {
        hash: source_hash(&f.base),
    };
    for frames in [30_000, 30_001] {
        f.set_schedule(json!([{
            "tick": frames + 1,
            "shot": f.base.output.join("frame.png"),
            "state": f.base.output.join("state.json"),
        }]));
        f.set_tape(start.clone(), battle_pads(frames + 1));
        if frames == 30_000 {
            f.accept();
        } else {
            f.refuse_with(&f.base.env, &f.tape, "oversized run");
        }
    }

    // The byte limit applies before the parser reads even the header.
    let mut bytes = f.tape_bytes.clone();
    bytes.resize(1024 * 1024 + 1, b' ');
    f.set_tape_bytes(bytes);
    let err = CapturePlan::prepare_battle(&f.base.receipt, &f.tape, env_lookup_from(&f.base.env))
        .unwrap_err();
    assert!(err.contains("exceeds 1048576 bytes"), "{err}");
    f.assert_untouched();
}

#[test]
fn battle_preflight_refuses_tape_path_violations_without_side_effects() {
    let f = BattleFixture::new(2);
    f.accept();

    let missing = f.base.root.join("missing.tape");
    let dir = f.base.root.join("tape-dir");
    let sub = f.base.root.join("sub");
    make_private_dir(&dir);
    make_private_dir(&sub);

    for (label, path) in [
        ("empty path", PathBuf::new()),
        ("relative path", PathBuf::from("input.tape")),
        ("dot-relative path", PathBuf::from("./input.tape")),
        ("missing tape", missing.clone()),
        ("directory", dir),
        (
            "inside pack",
            fs::canonicalize(default_sandbox_pack())
                .unwrap()
                .join("manifest.json"),
        ),
    ] {
        f.refuse_with(&f.base.env, &path, label);
    }
    assert!(!missing.exists());

    for alias in ["./input.tape", "/input.tape", "sub/../input.tape"] {
        let path = PathBuf::from(format!("{}/{alias}", f.base.root.display()));
        f.refuse_with(&f.base.env, &path, alias);
    }

    let inside_output = f.base.output.join("inside.tape");
    fs::write(&inside_output, &f.tape_bytes).unwrap();
    let error = CapturePlan::prepare_battle(
        &f.base.receipt,
        &inside_output,
        env_lookup_from(&f.base.env),
    )
    .expect_err("tape inside receipt directory must be refused");
    assert!(!error.trim().is_empty());
    assert_eq!(fs::read(&inside_output).unwrap(), f.tape_bytes);
    f.base.assert_empty();
    f.base.assert_inputs();
    fs::remove_file(&inside_output).unwrap();
    f.assert_untouched();

    let inside_saves = f.base.saves.join("inside.tape");
    fs::write(&inside_saves, &f.tape_bytes).unwrap();
    let error =
        CapturePlan::prepare_battle(&f.base.receipt, &inside_saves, env_lookup_from(&f.base.env))
            .expect_err("tape inside save directory must be refused");
    assert!(!error.trim().is_empty());
    assert_eq!(fs::read(&inside_saves).unwrap(), f.tape_bytes);
    assert!(!f.base.receipt.exists());
    f.base.assert_inputs();
    fs::remove_file(&inside_saves).unwrap();
    f.assert_untouched();

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;

        let link = f.base.root.join("link.tape");
        symlink(&f.tape, &link).unwrap();
        f.refuse_with(&f.base.env, &link, "symlink leaf");
        assert!(link.is_symlink());

        let dangling = f.base.root.join("dangling.tape");
        symlink(f.base.root.join("never.tape"), &dangling).unwrap();
        f.refuse_with(&f.base.env, &dangling, "dangling symlink");
        assert!(dangling.is_symlink());

        let nested_dir = f.base.root.join("tapes");
        make_private_dir(&nested_dir);
        let nested_tape = nested_dir.join("input.tape");
        fs::write(&nested_tape, &f.tape_bytes).unwrap();
        let _ = CapturePlan::prepare_battle(
            &f.base.receipt,
            &nested_tape,
            env_lookup_from(&f.base.env),
        )
        .unwrap();
        f.assert_untouched();

        let linked_parent = f.base.root.join("linked-tapes");
        symlink(&nested_dir, &linked_parent).unwrap();
        f.refuse_with(
            &f.base.env,
            &linked_parent.join("input.tape"),
            "symlink ancestor",
        );
    }
}
