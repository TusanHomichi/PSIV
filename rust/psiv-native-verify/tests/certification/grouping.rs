//! Grouping, timing, worker-count, launch environment, schedule, and CLI arg tests.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use psiv_native_verify::certification::recipes::TAPE_28;
use psiv_native_verify::certification::{
    COMPARE_RELATIVE_PATH, CaptureTask, CertifyFlags, LaunchGroup, PAIRS, QUIT_MARGIN, Region,
    SINGLE_SHOT_ENV_KEYS, build_launch_env, capture_timeout_s, compare_args, group_pairs,
    group_tasks, job_count, quit_after_ticks, resolve_held_workers, select_pairs, worker_count,
};
use serde_json::json;

use crate::{env_of, expected_names};

fn task(name: &str, entries: &[(&str, &str)], tick: u64) -> CaptureTask {
    CaptureTask {
        name: name.to_owned(),
        env: env_of(entries),
        tick,
    }
}

#[test]
fn long_pairs_get_longer_budgets_and_longest_outlasts_ten_fps() {
    assert!(capture_timeout_s(4550) > capture_timeout_s(60));
    assert_eq!(capture_timeout_s(60), 142);
    assert_eq!(capture_timeout_s(526), 259);
    assert_eq!(capture_timeout_s(4550), 1265);
    assert_eq!(quit_after_ticks(526).unwrap(), 556);
    assert!(quit_after_ticks(0).is_err());

    let longest = PAIRS.iter().map(|pair| pair.tick).max().unwrap();
    assert!(capture_timeout_s(longest) * 10 >= longest + QUIT_MARGIN);
}

#[test]
fn job_count_defaults_to_three_or_smaller_slot_cap_and_refuses_out_of_range() {
    assert_eq!(job_count(None, 5).unwrap(), 3);
    assert_eq!(job_count(None, 2).unwrap(), 2);
    assert_eq!(job_count(Some(3), 3).unwrap(), 3);
    assert_eq!(job_count(Some(1), 3).unwrap(), 1);
    for bad in [0, 4] {
        let error = job_count(Some(bad), 3).unwrap_err();
        assert!(error.contains("slot cap is 3"), "{bad}: {error}");
    }
    assert!(job_count(None, 0).is_err());
    assert!(job_count(Some(1), 0).is_err());
}

#[test]
fn worker_count_caps_by_launches_and_held_slots_and_checks_projects() {
    assert_eq!(worker_count(None, 5, 2).unwrap(), 2);
    assert_eq!(worker_count(Some(2), 3, 24).unwrap(), 2);
    assert_eq!(worker_count(None, 3, 0).unwrap(), 0);
    // Out-of-range --jobs is still refused even when launches is small.
    assert!(worker_count(Some(4), 3, 1).is_err());

    assert_eq!(resolve_held_workers(3, 2, 3, 2).unwrap(), 2);
    assert_eq!(resolve_held_workers(3, 5, 2, 2).unwrap(), 2);
    assert_eq!(resolve_held_workers(0, 0, 0, 0).unwrap(), 0);
    // Negative controls: fewer projects than workers, or zero held slots with launches.
    let error = resolve_held_workers(3, 5, 3, 1).unwrap_err();
    assert!(
        error.contains("3 workers need 3 projects, not 1"),
        "{error}"
    );
    assert!(resolve_held_workers(3, 5, 0, 3).is_err());
    assert!(resolve_held_workers(0, 5, 3, 3).is_err());
}

#[test]
fn the_table_is_24_launches_holding_every_pair_once() {
    let groups = group_pairs(PAIRS).unwrap();
    assert_eq!((PAIRS.len(), groups.len()), (62, 24));

    let mut launched: Vec<&str> = groups
        .iter()
        .flat_map(|group| group.items.iter().map(|item| item.pair.as_str()))
        .collect();
    launched.sort_unstable();
    let mut expected = expected_names();
    expected.sort_unstable();
    assert_eq!(launched, expected);

    let pair_envs: BTreeMap<&str, BTreeMap<String, String>> = PAIRS
        .iter()
        .map(|pair| (pair.name, pair.env_map().unwrap()))
        .collect();
    for group in &groups {
        assert!(
            group
                .items
                .iter()
                .all(|item| pair_envs[item.pair.as_str()] == group.env),
            "{}",
            group.name
        );
    }
    let distinct_envs: BTreeSet<&BTreeMap<String, String>> =
        groups.iter().map(|group| &group.env).collect();
    assert_eq!(distinct_envs.len(), 24);
}

#[test]
fn the_longest_launch_starts_first_its_captures_in_tick_order() {
    let groups = group_pairs(PAIRS).unwrap();
    let lasts: Vec<u64> = groups.iter().map(LaunchGroup::last_tick).collect();
    let mut descending = lasts.clone();
    descending.sort_unstable_by(|a, b| b.cmp(a));
    assert_eq!(lasts, descending);

    let first_three: Vec<&str> = groups.iter().take(3).map(|g| g.name.as_str()).collect();
    assert_eq!(
        first_three,
        ["opening-p1", "ending-elsydeon", "rykros-palette-cycle"]
    );
    let rykros = &groups[2];
    let rykros_ticks: Vec<u64> = rykros.items.iter().map(|item| item.tick).collect();
    assert_eq!(rykros_ticks, [929, 945, 970, 989, 1004, 1327]);

    for group in &groups {
        let ticks: Vec<u64> = group.items.iter().map(|item| item.tick).collect();
        let mut sorted = ticks.clone();
        sorted.sort_unstable();
        assert_eq!(ticks, sorted, "{}", group.name);
    }
}

#[test]
fn pairs_at_one_tick_share_their_launch() {
    let groups = group_pairs(PAIRS).unwrap();
    let shared = groups
        .iter()
        .find(|group| group.name == "retained-window-page")
        .expect("retained-window-page launch");
    let at_514: Vec<&str> = shared
        .items
        .iter()
        .filter(|item| item.tick == 514)
        .map(|item| item.pair.as_str())
        .collect();
    assert_eq!(at_514, ["retained-window-press", "retained-portrait-press"]);
    assert_eq!(shared.items.len(), 15);
    assert_eq!(shared.last_tick(), 605);
}

#[test]
fn key_order_never_splits_and_any_difference_never_shares() {
    let same = group_tasks(&[
        task("a", &[("X", "1"), ("Y", "2")], 5),
        task("b", &[("Y", "2"), ("X", "1")], 9),
    ])
    .unwrap();
    assert_eq!(same.len(), 1);
    assert_eq!(same[0].name, "a");
    let items: Vec<(&str, u64)> = same[0]
        .items
        .iter()
        .map(|item| (item.pair.as_str(), item.tick))
        .collect();
    assert_eq!(items, [("a", 5), ("b", 9)]);

    // Negative controls: one value difference, one extra key, one missing key.
    for other in [
        &[("X", "1"), ("Y", "3")][..],
        &[("X", "1"), ("Y", "2"), ("Z", "0")][..],
        &[("X", "1")][..],
    ] {
        let apart =
            group_tasks(&[task("a", &[("X", "1"), ("Y", "2")], 5), task("b", other, 9)]).unwrap();
        assert_eq!(apart.len(), 2);
        assert_eq!(apart[0].name, "b");
        assert_eq!(apart[1].name, "a");
    }
}

#[test]
fn selection_preserves_table_order_and_groups_shared_envs() {
    let selected = select_pairs(
        PAIRS,
        &[
            "teleport-close-towns",
            "retained-portrait-press",
            "retained-window-press",
            "teleport-close",
        ],
    )
    .unwrap();
    let names: Vec<&str> = selected.iter().map(|pair| pair.name).collect();
    assert_eq!(
        names,
        [
            "teleport-close",
            "teleport-close-towns",
            "retained-window-press",
            "retained-portrait-press",
        ]
    );
    let groups = group_pairs(&selected).unwrap();
    assert_eq!(
        groups.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(),
        ["retained-window-press", "teleport-close"]
    );
}

#[test]
fn launch_schedule_env_and_godot_args_match_capture_doctrine() {
    let flags = CertifyFlags::bundled().unwrap();
    let scene = &[("PSIV_DEBUG_EVENT", "0x7D")][..];
    let groups = group_tasks(&[
        task("page", scene, 511),
        task("window", scene, 514),
        task("portrait", scene, 514),
        task("covered", scene, 526),
    ])
    .unwrap();
    assert_eq!(groups.len(), 1);
    let group = &groups[0];
    let receipt = Path::new("/tmp/receipt");
    let paths = group.paths(receipt);
    assert_eq!(paths.schedule, receipt.join("page-schedule.json"));
    assert_eq!(paths.saves, receipt.join("page-saves"));
    assert_eq!(paths.run_log, receipt.join("page-run.log"));
    assert_eq!(paths.godot_log, receipt.join("page-godot.log"));

    assert_eq!(
        group.schedule_json(receipt).unwrap(),
        json!([
            {"tick": 511, "shot": "/tmp/receipt/page-t511.png", "state": "/tmp/receipt/page-state.json"},
            {"tick": 514, "shot": "/tmp/receipt/window-t514.png", "state": "/tmp/receipt/window-state.json"},
            {"tick": 514, "shot": "/tmp/receipt/portrait-t514.png", "state": "/tmp/receipt/portrait-state.json"},
            {"tick": 526, "shot": "/tmp/receipt/covered-t526.png", "state": "/tmp/receipt/covered-state.json"},
        ])
    );

    assert_eq!(group.timeout_prefix(), ["timeout", "259s"]);
    let args = group.godot_args(receipt, &flags).unwrap();
    assert_eq!(args[0], "--log-file");
    assert_eq!(args[1], "/tmp/receipt/page-godot.log");
    assert_eq!(&args[args.len() - 2..], ["--quit-after", "556"]);

    let mut caller = env_of(&[
        ("PSIV_RUNTIME_PACK", "/caller/pack"),
        ("XAUTHORITY", "/caller/xauth"),
        ("HOME", "/caller/home"),
    ]);
    for key in SINGLE_SHOT_ENV_KEYS {
        caller.insert(key.to_owned(), "/caller/x".to_owned());
    }
    let full_env = build_launch_env(
        &caller,
        &group.env,
        ":7",
        &paths.saves,
        &paths.schedule,
        Path::new("/tmp/receipt/run-root/runtime-pack"),
    )
    .unwrap();
    assert_eq!(
        full_env.get("PSIV_RUNTIME_PACK").map(String::as_str),
        Some("/tmp/receipt/run-root/runtime-pack")
    );
    assert_eq!(full_env.get("DISPLAY").map(String::as_str), Some(":7"));
    assert_eq!(
        full_env.get("LIBGL_ALWAYS_SOFTWARE").map(String::as_str),
        Some("1")
    );
    assert_eq!(
        full_env.get("PSIV_DEBUG_SCENE_TICKS").map(String::as_str),
        Some("1")
    );
    assert_eq!(
        full_env.get("PSIV_SAVE_DIR").map(String::as_str),
        Some("/tmp/receipt/page-saves")
    );
    assert_eq!(
        full_env.get("PSIV_DEBUG_SHOT_SCHEDULE").map(String::as_str),
        Some("/tmp/receipt/page-schedule.json")
    );
    assert_eq!(
        full_env.get("HOME").map(String::as_str),
        Some("/caller/home")
    );
    assert!(!full_env.contains_key("XAUTHORITY"));
    for key in SINGLE_SHOT_ENV_KEYS {
        assert!(!full_env.contains_key(key), "{key}");
    }
}

#[test]
fn compare_and_oracle_regenerate_args_preserve_exact_cli_contract() {
    assert_eq!(COMPARE_RELATIVE_PATH, "rust/target/debug/presentation-rmse");
    let with_region = compare_args(
        Path::new("shot.png"),
        Path::new("frame.png"),
        Some(Region::new(144, 104, 112, 96)),
    )
    .unwrap();
    assert_eq!(
        with_region,
        ["--region", "144,104,112,96", "shot.png", "frame.png"]
    );
    let whole_frame = compare_args(Path::new("shot.png"), Path::new("frame.png"), None).unwrap();
    assert_eq!(whole_frame, ["shot.png", "frame.png"]);

    let regen = TAPE_28
        .regenerate_args(Path::new("/tmp/oracle-out"))
        .unwrap();
    assert_eq!(
        &regen[..14],
        [
            "--core",
            "oracle/core/genesis_plus_gx_libretro.so",
            "--rom",
            "Phantasy Star IV (USA).md",
            "--map",
            "oracle/ram_map.tsv",
            "--tape",
            "oracle/tapes/28_meeting_rika_retail_probe.tape",
            "--out",
            "/dev/null",
            "--dump-frames",
            "7250",
            "--dump-frames-dir",
            "/tmp/oracle-out",
        ]
    );
    assert_eq!(regen.len(), 14 + 2 * TAPE_28.patches.len());
    assert_eq!(&regen[14..16], ["--ram-patch", "7000:FFFFEC28:00AC"]);
}
