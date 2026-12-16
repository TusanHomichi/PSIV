//! Synthetic negative tests and full serialized plan contract checks.

use std::collections::BTreeMap;
use std::path::Path;

use psiv_native_verify::certification::recipes::TAPE_28;
use psiv_native_verify::certification::{
    CaptureTask, CertificationPlan, CertifyFlags, PAIRS, Pair, Recipe, Region,
    SINGLE_SHOT_ENV_KEYS, STRIPPED_INHERITED_ENV_KEYS, build_launch_env, compare_args, exchange,
    group_tasks, parse_ram_patch, select_pairs, validate_display_name, validate_pairs,
};
use serde_json::json;

use crate::{env_of, pair_named};

#[test]
fn oracle_frames_require_a_portable_relative_path_even_with_a_valid_filename() {
    let mut pair = *pair_named("title");
    pair.oracle_frame = "frame_450.png";
    pair.validate().unwrap();
    for directory in [
        "..", ".", "", "a/..", "a/.", "a/", "a\0b", "a\\b", "C:", "c:frames",
    ] {
        let path = format!("{directory}/frame_450.png");
        let invalid = Pair {
            oracle_frame: &path,
            ..pair
        };
        assert!(invalid.validate().is_err(), "{path:?}");
    }
}

#[test]
fn synthetic_negative_tests_reject_corrupted_pairs() {
    // Empty table is refused.
    assert!(validate_pairs(&[]).is_err());

    // Duplicate pair name is refused.
    let mut dup = PAIRS.to_vec();
    dup[1].name = dup[0].name;
    assert!(validate_pairs(&dup).is_err());

    // Invalid pair names (empty, uppercase, path traversal, slash, spaces).
    let traversal = Path::new("..").join(PAIRS[0].name);
    for bad_name in [
        "",
        "-lead",
        "Title",
        traversal.to_str().unwrap(),
        "a/b",
        "a b",
    ] {
        let mut pairs = PAIRS.to_vec();
        pairs[0].name = bad_name;
        assert!(validate_pairs(&pairs).is_err(), "{bad_name:?}");
    }

    // Zero tick is refused.
    let mut zero_tick = PAIRS.to_vec();
    zero_tick[0].tick = 0;
    assert!(validate_pairs(&zero_tick).is_err());

    // Malformed oracle paths and digests.
    for bad_frame in [
        "frame_1.jpg",
        "no_prefix.png",
        "frame_0.png",
        "frame_01.png",
        "frame_abc.png",
    ] {
        let mut pairs = PAIRS.to_vec();
        pairs[9].oracle_frame = bad_frame;
        assert!(validate_pairs(&pairs).is_err(), "{bad_frame:?}");
    }
    let upper = "A".repeat(64);
    let short = "a".repeat(63);
    let non_hex = format!("{}g", "a".repeat(63));
    for bad_sha in [upper.as_str(), short.as_str(), non_hex.as_str(), ""] {
        let mut pairs: Vec<Pair<'_>> = PAIRS.to_vec();
        pairs[9].oracle_sha256 = bad_sha;
        assert!(validate_pairs(&pairs).is_err(), "{bad_sha:?}");
    }

    // Duplicate, empty, or reserved launch env keys in pair env.
    let dup_env = [("PSIV_DEBUG_CAMP", "1"), ("PSIV_DEBUG_CAMP", "2")];
    let empty_env = [("", "1")];
    let reserved_pack = [("PSIV_RUNTIME_PACK", "/override")];
    let reserved_shot = [("PSIV_DEBUG_SHOT", "/shot.png")];
    let reserved_xauth = [("XAUTHORITY", "/xauth")];
    let reserved_slot = [("PSIV_LOAD_SLOT", "1")];
    let reserved_source = [("PSIV_CAPTURE_SOURCE_SAVE", "/caller/slot")];
    let reserved_settings = [("PSIV_SETTINGS", "/caller/settings.json")];
    for bad_env in [
        &dup_env[..],
        &empty_env[..],
        &reserved_pack[..],
        &reserved_shot[..],
        &reserved_xauth[..],
        &reserved_settings[..],
        &reserved_slot[..],
        &reserved_source[..],
    ] {
        let mut pairs: Vec<Pair<'_>> = PAIRS.to_vec();
        pairs[9].env = bad_env;
        assert!(validate_pairs(&pairs).is_err(), "{bad_env:?}");
    }
}

#[test]
fn synthetic_negative_tests_reject_corrupted_recipes_patches_and_regions() {
    // Recipe missing the pair's frame number.
    let missing_frame = Recipe {
        frames: &[7251],
        ..TAPE_28
    };
    let mut pairs: Vec<Pair<'_>> = PAIRS.to_vec();
    pairs[2].recipe = Some(&missing_frame);
    assert!(validate_pairs(&pairs).is_err());

    // Tape outside oracle/tapes/ or without .tape suffix.
    let bad_suffix = format!("{}not_a_tape.txt", "oracle/tapes/");
    let outside = format!(
        "oracle/tapes/../{}",
        TAPE_28.tape.rsplit('/').next().unwrap()
    );
    let drive = format!("{}C:outside.tape", "oracle/tapes/");
    for bad_tape in [
        "synthetic/bad.tape",
        bad_suffix.as_str(),
        &outside,
        &drive,
        "",
    ] {
        let bad = Recipe {
            tape: bad_tape,
            ..TAPE_28
        };
        assert!(bad.validate().is_err(), "{bad_tape:?}");
    }

    // Empty, zero, duplicate, or descending frame lists.
    for bad_frames in [&[][..], &[0][..], &[10, 10][..], &[20, 10][..]] {
        let bad = Recipe {
            frames: bad_frames,
            ..TAPE_28
        };
        assert!(bad.validate().is_err(), "{bad_frames:?}");
    }

    // Malformed RAM patches.
    for bad_patch in [
        "",
        "7000:FFFFEC28",
        "7000:FFFFEC28:00AC:EXTRA",
        "0:FFFFEC28:00AC",
        "07000:FFFFEC28:00AC",
        "7000:ffffec28:00AC",
        "7000:FFFEC28:00AC",
        "7000:FFFFEC28:",
        "7000:FFFFEC28:00A",
        "7000:FFFFEC28:00ac",
    ] {
        assert!(parse_ram_patch(bad_patch).is_err(), "{bad_patch:?}");
        let bad_patches = [bad_patch];
        let bad = Recipe {
            patches: &bad_patches,
            ..TAPE_28
        };
        assert!(bad.validate().is_err(), "{bad_patch:?}");
    }

    // Zero-area, out-of-bounds, and overflowing regions.
    for bad_region in [
        Region::new(0, 0, 0, 10),
        Region::new(0, 0, 10, 0),
        Region::new(1, 0, 320, 224),
        Region::new(0, 1, 320, 224),
        Region::new(u32::MAX, 0, 1, 1),
        Region::new(0, u32::MAX, 1, 1),
    ] {
        assert!(bad_region.validate().is_err(), "{bad_region:?}");
        assert!(
            compare_args(
                Path::new("shot.png"),
                Path::new("frame_1.png"),
                Some(bad_region)
            )
            .is_err(),
            "{bad_region:?}"
        );
        let bad = Recipe {
            region: Some(bad_region),
            ..TAPE_28
        };
        assert!(bad.validate().is_err(), "{bad_region:?}");
    }
}

#[test]
fn synthetic_negative_tests_reject_bad_flags_selection_tasks_and_displays() {
    for bad_flags in [
        "not json",
        "[]",
        "{}",
        r#"{"xvfb_args": ["-a"]}"#,
        r#"{"xvfb_args": [], "godot_flags": ["--a"]}"#,
        r#"{"xvfb_args": [""], "godot_flags": ["--a"]}"#,
        r#"{"xvfb_args": [1], "godot_flags": ["--a"]}"#,
        r#"{"xvfb_args": ["-a"], "godot_flags": ["--b"], "extra": []}"#,
    ] {
        assert!(CertifyFlags::parse(bad_flags).is_err(), "{bad_flags}");
    }

    assert!(select_pairs(PAIRS, &["does-not-exist"]).is_err());
    assert!(select_pairs(PAIRS, &["title", "does-not-exist"]).is_err());

    let dup_tasks = [
        CaptureTask {
            name: "dup".into(),
            env: BTreeMap::new(),
            tick: 10,
        },
        CaptureTask {
            name: "dup".into(),
            env: BTreeMap::new(),
            tick: 20,
        },
    ];
    assert!(group_tasks(&dup_tasks).is_err());

    let zero_tick_task = [CaptureTask {
        name: "zero".into(),
        env: BTreeMap::new(),
        tick: 0,
    }];
    assert!(group_tasks(&zero_tick_task).is_err());

    let reserved_group = [CaptureTask {
        name: "bad".into(),
        env: env_of(&[("PSIV_SAVE_DIR", "/saves")]),
        tick: 10,
    }];
    assert!(group_tasks(&reserved_group).is_err());

    for bad_display in ["", "7", ":", ":7a", ":-1", "localhost:0"] {
        assert!(
            validate_display_name(bad_display).is_err(),
            "{bad_display:?}"
        );
        assert!(
            build_launch_env(
                &BTreeMap::new(),
                &BTreeMap::new(),
                bad_display,
                Path::new("/tmp/s"),
                Path::new("/tmp/sched.json"),
                Path::new("/tmp/pack"),
            )
            .is_err(),
            "{bad_display:?}"
        );
    }

    for bad_group_key in [
        "PSIV_DEBUG_SHOT",
        "PSIV_SETTINGS",
        "XAUTHORITY",
        "PSIV_LOAD_SLOT",
        "PSIV_CAPTURE_SOURCE_SAVE",
    ] {
        assert!(
            build_launch_env(
                &BTreeMap::new(),
                &env_of(&[(bad_group_key, "/blocked")]),
                ":1",
                Path::new("/tmp/s"),
                Path::new("/tmp/sched.json"),
                Path::new("/tmp/pack"),
            )
            .is_err(),
            "{bad_group_key}"
        );
    }

    assert!(STRIPPED_INHERITED_ENV_KEYS.contains(&"XAUTHORITY"));
    assert!(STRIPPED_INHERITED_ENV_KEYS.contains(&"PSIV_SETTINGS"));
    for key in SINGLE_SHOT_ENV_KEYS {
        assert!(STRIPPED_INHERITED_ENV_KEYS.contains(&key), "{key}");
    }
}

#[test]
fn full_serialized_plan_and_bridge_exchange_are_deterministic_and_checked() {
    let plan = CertificationPlan::full().unwrap();
    assert_eq!(plan.pairs.len(), 62);
    assert_eq!(plan.groups.len(), 24);
    assert_eq!(plan.worker_count(None, 4).unwrap(), 3);
    assert_eq!(plan.worker_count(Some(4), 4).unwrap(), 4);
    assert!(plan.worker_count(Some(5), 4).is_err());

    let serialized = plan.to_json().unwrap();
    assert_eq!(serialized["pairs"].as_array().unwrap().len(), 62);
    assert_eq!(serialized["groups"].as_array().unwrap().len(), 24);
    assert_eq!(serialized["quit_margin"], 30);
    assert_eq!(serialized["timeout_base_s"], 120);
    assert_eq!(serialized["timeout_tick_divisor"], 4);
    assert_eq!(serialized["default_jobs"], 3);

    // Bridge exchange matches full plan (both module-level and top-level lib dispatch)
    // and rejects malformed requests.
    assert_eq!(exchange("-plan", &json!({})).unwrap(), serialized);
    assert_eq!(
        psiv_native_verify::exchange(&json!({"operation": "certification-plan"})).unwrap(),
        serialized
    );
    let subset = exchange("-plan", &json!({"only": ["title", "camp-root"]})).unwrap();
    assert_eq!(subset["pairs"].as_array().unwrap().len(), 2);
    assert_eq!(subset["groups"].as_array().unwrap().len(), 2);
    assert!(exchange("-plan", &json!({"only": ["unknown-pair"]})).is_err());
    assert!(exchange("-plan", &json!({"only": "title"})).is_err());
    assert!(exchange("-plan", &json!({"only": [1]})).is_err());

    assert_eq!(
        exchange("-job-count", &json!({"slot_cap": 4, "launches": 2})).unwrap(),
        json!({"jobs": 3, "workers": 2})
    );
    assert_eq!(
        psiv_native_verify::exchange(&json!({
            "operation": "certification-job-count",
            "slot_cap": 4,
            "launches": 2
        }))
        .unwrap(),
        json!({"jobs": 3, "workers": 2})
    );
    assert!(exchange("-job-count", &json!({"requested": 5, "slot_cap": 4})).is_err());
    assert!(exchange("-job-count", &json!({})).is_err());
    assert!(exchange("-unknown", &json!({})).is_err());
    assert!(psiv_native_verify::exchange(&json!({"operation": "certification"})).is_err());
}
