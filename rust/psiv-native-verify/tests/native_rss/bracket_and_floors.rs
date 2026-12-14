use psiv_native_verify::native_rss::{
    DEFAULT_OBJECT_BOUND, FLOOR_FRAMES, GAP_LIMIT_FRAMES, PROBE_SAMPLES, cadence_error, rss_verdict,
};
use serde_json::{Value, json};

use crate::helpers::{
    EVERY, ProbeOpts, WARM, WARMUP, bracket, bracket_with, cache, caches_map, chapter14_path,
    default_probe, judge, judge_cadence, judge_with_probes, probe, row, row_act, samples,
    samples_with, step, step_act, swing, visits, visits_with, warm_swing,
};

// --- Bracket (16 tests) ---

#[test]
fn bracket_a_run_that_leaves_nothing_behind_passes() {
    let verdict = judge(&visits(&warm_swing()));
    assert_eq!(verdict["pass"], true, "{verdict}");
    assert_eq!(verdict["bracket"]["static_growth_mb"], 0.0);
    assert_eq!(verdict["bracket"]["end_floor"]["rust_live_mb"], 150.0);
}

fn gap_run(where_: &str, leak_mb: f64) -> Value {
    let brief: Vec<_> = (0..6).map(|m| step(40 + m, 100.0, 2800, 1)).collect();
    let before = [step(1, 210.0, 2800, 4), step(2, 100.0, 2800, 4)];
    let after = [step(3, 210.0, 2800, 4), step(4, 100.0, 2800, 4)];
    let mut plan = vec![WARM];
    let step_at = match where_ {
        "head" => {
            plan.extend_from_slice(&brief);
            for _ in 0..3 {
                plan.extend_from_slice(&after);
            }
            3
        }
        "middle" => {
            for _ in 0..2 {
                plan.extend_from_slice(&before);
            }
            plan.extend_from_slice(&brief);
            for _ in 0..2 {
                plan.extend_from_slice(&after);
            }
            19
        }
        "tail" => {
            for _ in 0..3 {
                plan.extend_from_slice(&before);
            }
            plan.extend_from_slice(&brief);
            28
        }
        _ => unreachable!(),
    };
    let rows = visits_with(
        &plan,
        150.0,
        |i| if i >= step_at { leak_mb } else { 0.0 },
        |_| 0,
    );
    judge_with_probes(
        &rows,
        &bracket_with(100.0, 100.0 + leak_mb, 2800, 2800, 150.0, 150.0),
    )
}

#[test]
fn bracket_a_leak_in_each_gap_window_fails_the_bracket() {
    for where_ in ["head", "middle", "tail"] {
        let verdict = gap_run(where_, 200.0);
        assert_eq!(verdict["pass"], false, "{where_}");
        assert_eq!(verdict["bracket"]["pass"], false, "{where_}");
        assert_eq!(verdict["bracket"]["static_growth_mb"], 200.0, "{where_}");
        assert_eq!(verdict["godot_static"]["pass"], true, "{where_}");
        assert_eq!(verdict["coverage"]["within_limit"], false, "{where_}");
    }
    assert_eq!(gap_run("middle", 17.0)["bracket"]["pass"], false);
    assert_eq!(gap_run("middle", 15.0)["bracket"]["pass"], true);
}

#[test]
fn bracket_a_transient_released_before_the_end_passes() {
    let rows = visits_with(
        &warm_swing(),
        150.0,
        |i| if (10..14).contains(&i) { 20.0 } else { 0.0 },
        |_| 0,
    );
    let verdict = judge(&rows);
    assert_eq!(verdict["bracket"]["pass"], true, "{}", verdict["bracket"]);
    assert_eq!(verdict["bracket"]["static_growth_mb"], 0.0);
}

#[test]
fn bracket_live_rust_bytes_and_objects_are_bracketed_too() {
    let rows = visits(&warm_swing());
    let heap = judge_with_probes(&rows, &bracket_with(100.0, 100.0, 2800, 2800, 150.0, 170.0));
    assert_eq!(heap["bracket"]["pass"], false);
    assert_eq!(heap["bracket"]["rust_live_growth_mb"], 20.0);

    let objects = judge_with_probes(&rows, &bracket_with(100.0, 100.0, 2800, 3100, 150.0, 150.0));
    assert_eq!(objects["bracket"]["pass"], false);
    assert_eq!(objects["bracket"]["object_growth"], 300);
}

#[test]
fn bracket_a_probe_that_never_settles_fails() {
    let rows = visits(&warm_swing());
    let mut unsettled = bracket();
    unsettled["end"] = json!({
        "settled": false,
        "frames_waited": 20000,
        "reason": "no 2500 field frames plus 8 samples within 20000 frames",
    });
    let verdict = judge_with_probes(&rows, &unsettled);
    assert_eq!(verdict["pass"], false);
    assert_eq!(verdict["bracket"]["pass"], false);
    assert!(
        verdict["bracket"]["reason"]
            .as_str()
            .unwrap()
            .contains("end probe never settled")
    );

    let mut off_field = default_probe();
    let mut battle_sample = off_field["samples"][0].clone();
    battle_sample["activity"] = json!("battle");
    off_field["samples"] = Value::Array(vec![battle_sample; PROBE_SAMPLES]);

    for (broken, why) in [
        (Value::Null, "start probe missing"),
        (
            probe(ProbeOpts {
                count: PROBE_SAMPLES - 1,
                ..ProbeOpts::default()
            }),
            "fewer than",
        ),
        (off_field, "off the open field"),
    ] {
        let mut probes = bracket();
        probes["start"] = broken;
        let verdict = judge_with_probes(&rows, &probes);
        assert_eq!(verdict["pass"], false, "{why}");
        assert!(
            verdict["bracket"]["reason"].as_str().unwrap().contains(why),
            "{why}: {verdict}"
        );
    }

    let none_verdict = judge_with_probes(&rows, &Value::Null);
    assert!(
        none_verdict["bracket"]["reason"]
            .as_str()
            .unwrap()
            .contains("missing")
    );
}

#[test]
fn bracket_cache_growth_within_its_ceiling_passes() {
    let start = probe(ProbeOpts {
        caches: Some(caches_map(&[
            ("battle_command_tiles", cache(0, None, 0, 0, 0.0, 152)),
            ("field_sprite_sheets", cache(8, None, 0, 0, 0.2, 245)),
        ])),
        ..ProbeOpts::default()
    });
    let end = probe(ProbeOpts {
        static_mb: 100.3,
        objects: 2800 + 72 + 28,
        caches: Some(caches_map(&[
            ("battle_command_tiles", cache(36, None, 0, 0, 0.0, 152)),
            ("field_sprite_sheets", cache(22, None, 0, 0, 0.5, 245)),
        ])),
        ..ProbeOpts::default()
    });
    let verdict = judge_with_probes(&visits(&warm_swing()), &json!({"start": start, "end": end}));
    let bracket_part = &verdict["bracket"];
    assert_eq!(bracket_part["pass"], true, "{bracket_part}");
    assert_eq!(bracket_part["object_growth"], 0);
    assert_eq!(bracket_part["total_object_growth"], 100);
    assert_eq!(bracket_part["static_growth_mb"], 0.0);
    assert_eq!(
        bracket_part["caches"]["battle_command_tiles"]["entries"],
        json!([0, 36])
    );
    assert_eq!(
        bracket_part["caches"]["battle_command_tiles"]["objects"],
        json!([0, 72])
    );
}

#[test]
fn bracket_an_object_leak_outside_the_caches_fails() {
    let start = probe(ProbeOpts {
        caches: Some(caches_map(&[(
            "battle_command_tiles",
            cache(0, None, 0, 0, 0.0, 152),
        )])),
        ..ProbeOpts::default()
    });
    let end = probe(ProbeOpts {
        objects: 2800 + 72 + 300,
        caches: Some(caches_map(&[(
            "battle_command_tiles",
            cache(36, None, 0, 0, 0.0, 152),
        )])),
        ..ProbeOpts::default()
    });
    let verdict = judge_with_probes(&visits(&warm_swing()), &json!({"start": start, "end": end}));
    assert_eq!(verdict["bracket"]["pass"], false);
    assert_eq!(verdict["bracket"]["object_growth"], 300);
    assert_eq!(
        verdict["bracket"]["caches"]["battle_command_tiles"]["pass"],
        true
    );
}

#[test]
fn bracket_a_cache_past_its_ceiling_fails() {
    let start = probe(ProbeOpts {
        caches: Some(caches_map(&[(
            "dialogue_portraits",
            cache(0, None, 0, 0, 0.0, 39),
        )])),
        ..ProbeOpts::default()
    });
    let end = probe(ProbeOpts {
        objects: 2800 + 80,
        caches: Some(caches_map(&[(
            "dialogue_portraits",
            cache(40, None, 0, 0, 0.0, 39),
        )])),
        ..ProbeOpts::default()
    });
    let verdict = judge_with_probes(&visits(&warm_swing()), &json!({"start": start, "end": end}));
    assert_eq!(verdict["bracket"]["pass"], false);
    assert_eq!(
        verdict["bracket"]["caches"]["dialogue_portraits"]["pass"],
        false
    );
    assert_eq!(verdict["bracket"]["object_growth"], 0);
}

#[test]
fn bracket_an_orphan_node_fails() {
    let verdict = judge_with_probes(
        &visits(&warm_swing()),
        &json!({
            "start": default_probe(),
            "end": probe(ProbeOpts { objects: 2801, orphans: 1, ..ProbeOpts::default() }),
        }),
    );
    assert_eq!(verdict["bracket"]["pass"], false);
    assert_eq!(verdict["bracket"]["orphan_nodes"], 1);
}

#[test]
fn bracket_static_memory_is_judged_outside_the_cache_bytes() {
    let rows = visits(&warm_swing());
    let start = probe(ProbeOpts {
        caches: Some(caches_map(&[(
            "field_sprite_sheets",
            cache(8, None, 0, 0, 0.2, 100),
        )])),
        ..ProbeOpts::default()
    });
    let within = probe(ProbeOpts {
        static_mb: 100.3,
        objects: 2828,
        caches: Some(caches_map(&[(
            "field_sprite_sheets",
            cache(22, None, 0, 0, 0.5, 100),
        )])),
        ..ProbeOpts::default()
    });
    let leak = probe(ProbeOpts {
        static_mb: 120.3,
        objects: 2828,
        caches: Some(caches_map(&[(
            "field_sprite_sheets",
            cache(22, None, 0, 0, 0.5, 100),
        )])),
        ..ProbeOpts::default()
    });
    assert_eq!(
        judge_with_probes(&rows, &json!({"start": start.clone(), "end": within}))["bracket"]["pass"],
        true
    );
    let failed = &judge_with_probes(&rows, &json!({"start": start, "end": leak}))["bracket"];
    assert_eq!(failed["pass"], false);
    assert_eq!(failed["static_growth_mb"], 20.0);
}

#[test]
fn bracket_a_probe_without_its_caches_or_texture_ratio_fails() {
    let rows = visits(&warm_swing());
    let mut no_caches = default_probe();
    for sample in no_caches["samples"].as_array_mut().unwrap() {
        sample.as_object_mut().unwrap().remove("caches");
    }
    let mut no_ratio = default_probe();
    no_ratio
        .as_object_mut()
        .unwrap()
        .remove("objects_per_texture");
    for (broken, why) in [
        (no_caches, "named caches"),
        (no_ratio, "objects per texture"),
    ] {
        let verdict = judge_with_probes(&rows, &json!({"start": default_probe(), "end": broken}));
        assert_eq!(verdict["pass"], false, "{why}");
        assert!(
            verdict["bracket"]["reason"].as_str().unwrap().contains(why),
            "{why}: {verdict}"
        );
    }
}

#[test]
fn bracket_the_rss_residual_is_reported_never_judged() {
    let verdict = judge_with_probes(
        &visits(&warm_swing()),
        &json!({
            "start": default_probe(),
            "end": probe(ProbeOpts { residual: 40.0, ..ProbeOpts::default() }),
        }),
    );
    assert_eq!(verdict["pass"], true, "{}", verdict["bracket"]);
    assert_eq!(verdict["bracket"]["residual_growth_mb"], 40.0);
    assert_eq!(verdict["bracket"]["rust_live_growth_mb"], 0.0);

    let mut rows = samples(&visits(&warm_swing()));
    for (index, item) in rows.as_array_mut().unwrap().iter_mut().enumerate() {
        let cur = item["rss_kb"].as_i64().unwrap();
        item["rss_kb"] = json!(cur + 1024 * 3 * index as i64);
    }
    let whole = rss_verdict(
        &rows,
        WARMUP,
        16.0,
        DEFAULT_OBJECT_BOUND,
        FLOOR_FRAMES,
        GAP_LIMIT_FRAMES,
        &bracket(),
    );
    assert_eq!(whole["pass"], true, "{}", whole["rust_heap"]);
    let growth = whole["residual"]["last_mb"].as_f64().unwrap()
        - whole["residual"]["baseline_mb"].as_f64().unwrap();
    assert!(growth > 16.0, "residual growth {growth}");
}

#[test]
fn bracket_a_dead_orphan_monitor_fails_the_probe() {
    let verdict = judge_with_probes(
        &visits(&warm_swing()),
        &json!({
            "start": default_probe(),
            "end": probe(ProbeOpts { monitor: false, ..ProbeOpts::default() }),
        }),
    );
    assert_eq!(verdict["pass"], false);
    assert!(
        verdict["bracket"]["reason"]
            .as_str()
            .unwrap()
            .contains("orphan-node monitor")
    );
}

#[test]
fn bracket_recorded_runs_without_the_heap_counter_are_refused() {
    let runs: Value =
        serde_json::from_str(&std::fs::read_to_string(chapter14_path()).unwrap()).unwrap();
    for arm in ["shipped", "fixed"] {
        let verdict = rss_verdict(
            &runs[arm],
            20000,
            16.0,
            DEFAULT_OBJECT_BOUND,
            FLOOR_FRAMES,
            GAP_LIMIT_FRAMES,
            &bracket(),
        );
        assert_eq!(verdict["pass"], false, "{arm}");
        assert!(
            verdict["reason"].as_str().unwrap().contains("unreadable"),
            "{arm}: {verdict}"
        );
    }
    let mut rows = samples(&visits(&warm_swing()));
    for (index, item) in rows.as_array_mut().unwrap().iter_mut().enumerate() {
        let cur = item["rust_live_bytes"].as_i64().unwrap();
        item["rust_live_bytes"] = json!(cur + ((3.8 * 1024.0 * 1024.0) as i64) * index as i64);
    }
    let leaking = rss_verdict(
        &rows,
        WARMUP,
        16.0,
        DEFAULT_OBJECT_BOUND,
        FLOOR_FRAMES,
        GAP_LIMIT_FRAMES,
        &bracket(),
    );
    assert_eq!(leaking["pass"], false);
    assert_eq!(leaking["rust_heap"]["pass"], false);
}

#[test]
fn bracket_samples_that_do_not_advance_or_read_a_bool_are_unreadable() {
    type Mutator = fn(&mut Vec<Value>);
    let cases: [(&str, Mutator); 3] = [
        ("repeated frame", |rows| {
            rows[3]["frame"] = rows[2]["frame"].clone();
        }),
        ("earlier frame", |rows| {
            rows[3]["frame"] = json!(rows[2]["frame"].as_i64().unwrap() - 1);
        }),
        ("bool objects", |rows| {
            rows[3]["objects"] = json!(true);
        }),
    ];
    for (name, change) in cases {
        let mut rows = samples(&visits(&warm_swing()));
        change(rows.as_array_mut().unwrap());
        let verdict = rss_verdict(
            &rows,
            WARMUP,
            16.0,
            DEFAULT_OBJECT_BOUND,
            FLOOR_FRAMES,
            GAP_LIMIT_FRAMES,
            &bracket(),
        );
        assert_eq!(verdict["pass"], false, "{name}");
        assert!(
            verdict["reason"].as_str().unwrap().contains("unreadable"),
            "{name}: {verdict}"
        );
    }
}

#[test]
fn bracket_a_zero_cadence_is_refused() {
    assert!(
        cadence_error(0, FLOOR_FRAMES)
            .unwrap()
            .contains("at least one frame")
    );
}

// --- Floors (7 tests) ---

#[test]
fn floors_battles_and_scenes_are_never_compared() {
    let rows = visits(&[
        WARM,
        step(1, 210.0, 2800, 4),
        step_act(1, 250.0, 3100, 3, "battle"),
        step(2, 100.0, 2800, 4),
        step(1, 210.0, 2800, 4),
        step_act(1, 260.0, 3200, 2, "scene"),
        step(2, 100.0, 2800, 4),
        step(1, 210.0, 2800, 4),
        step(2, 100.0, 2800, 4),
    ]);
    let verdict = judge(&rows);
    assert_eq!(verdict["pass"], true, "{verdict}");
    assert_eq!(
        verdict["activities"],
        json!({"battle": 3, "field": 24, "scene": 2})
    );
    assert_eq!(verdict["maps"]["1"]["field_samples"], 12);
}

#[test]
fn floors_a_growing_floor_at_re_entry_fails() {
    let rows = visits(&[
        WARM,
        step(1, 100.0, 2800, 4),
        step(2, 100.0, 2800, 4),
        step(1, 110.0, 2800, 4),
        step(2, 100.0, 2800, 4),
        step(1, 120.0, 2800, 4),
        step(2, 100.0, 2800, 4),
    ]);
    let verdict = judge(&rows);
    assert_eq!(verdict["pass"], false);
    assert_eq!(verdict["godot_static"]["pass"], false);
    assert_eq!(verdict["godot_static"]["worst_map"], "1");
    assert_eq!(verdict["godot_static"]["growth_mb"], 20.0);
}

#[test]
fn floors_a_step_in_a_long_tail_visit_fails() {
    let sw = swing();
    let mut head_plan = vec![WARM];
    head_plan.extend_from_slice(&sw[..3]);
    let head = visits(&head_plan);

    let mut static_rows = head.clone();
    static_rows.extend(vec![row(250.0, 100.0, 2800, 374); 6]);
    static_rows.extend(vec![row(450.0, 300.0, 2800, 374); 8]);
    let verdict = judge(&static_rows);
    assert_eq!(verdict["godot_static"]["pass"], false);
    assert_eq!(verdict["godot_static"]["worst_map"], "374");
    assert_eq!(verdict["godot_static"]["growth_mb"], 200.0);

    let mut obj_rows = head;
    obj_rows.extend(vec![row(250.0, 100.0, 2800, 374); 6]);
    obj_rows.extend(vec![row(250.0, 100.0, 4800, 374); 8]);
    assert_eq!(judge(&obj_rows)["objects"]["pass"], false);
}

#[test]
fn floors_map_208s_straddle_does_not_fail() {
    let sw = swing();
    let mut p1 = vec![WARM];
    p1.extend_from_slice(&sw[..4]);
    let mut rows = visits(&p1);
    rows.extend([
        row(269.0, 119.0, 3146, 208),
        row_act(300.0, 150.0, 3300, 208, "battle"),
        row_act(290.0, 160.0, 3300, 208, "scene"),
        row(290.0, 140.0, 3286, 208),
    ]);
    rows.extend(visits(&sw[..2]));
    let verdict = judge(&rows);
    assert_eq!(verdict["pass"], true, "{verdict}");
    assert_eq!(
        verdict["maps_unjudged"],
        json!({"208": "2 field sample(s) past warm-up, fewer than 4"})
    );
}

#[test]
fn floors_map_208s_straddle_at_a_500_frame_cadence_does_not_fail() {
    let mut rows = vec![row(250.0, 100.0, 3000, 9); 10];
    rows.extend(vec![row(250.0, 100.0, 3000, 1); 24]);
    rows.extend(vec![row(250.0, 100.0, 3000, 2); 24]);
    rows.extend(vec![row(269.0, 119.0, 3146, 208); 20]);
    rows.extend(vec![row_act(300.0, 150.0, 3300, 208, "battle"); 10]);
    rows.extend(vec![row_act(290.0, 160.0, 3300, 208, "scene"); 10]);
    rows.extend(vec![row(290.0, 140.0, 3286, 208); 5]);
    rows.extend(vec![row(269.0, 119.0, 3146, 208); 20]);
    rows.extend(vec![row(250.0, 100.0, 3000, 1); 24]);
    rows.extend(vec![row(250.0, 100.0, 3000, 2); 24]);
    let verdict = judge_cadence(&rows, 500, 5000);
    assert_eq!(verdict["floor_samples"], FLOOR_FRAMES / 500);
    assert_eq!(verdict["pass"], true, "{verdict}");
    assert_eq!(verdict["maps"]["208"]["static_growth_mb"], 0.0);
}

#[test]
fn floors_a_transient_on_a_re_entry_sample_does_not_fail() {
    let sw = swing();
    let mut p1 = vec![WARM];
    p1.extend_from_slice(&sw[..2]);
    let mut rows = visits(&p1);
    rows.push(row(380.3, 230.3, 2940, 1));
    let mut p2 = vec![step(1, 210.0, 2800, 3)];
    p2.extend_from_slice(&sw[1..]);
    rows.extend(visits(&p2));
    let verdict = judge(&rows);
    assert_eq!(verdict["pass"], true, "{verdict}");
    assert_eq!(verdict["godot_static"]["growth_mb"], 0.0);
}

#[test]
fn floors_no_floored_map_cannot_breach() {
    let mut plan = vec![WARM];
    plan.extend((1..6).map(|m| step(m, 100.0, 2800, 3)));
    let rows = visits(&plan);
    let verdict = judge(&rows);
    assert_eq!(verdict["godot_static"]["maps_judged"], 0);
    assert_eq!(verdict["pass"], true, "{verdict}");
    assert_eq!(
        judge_with_probes(&rows, &bracket_with(100.0, 140.0, 2800, 2800, 150.0, 150.0))["pass"],
        false
    );
}

// --- Reported (4 tests) ---

#[test]
fn reported_a_thin_static_leak_shows_in_the_drift() {
    let mut plan = vec![WARM];
    for _ in 0..2 {
        plan.extend((1..6).map(|m| step(m, 100.0, 2800, 4)));
    }
    let rows = visits_with(&plan, 150.0, |i| 0.5 * i as f64, |_| 0);
    let verdict = judge_with_probes(&rows, &bracket_with(100.0, 120.0, 2800, 2800, 150.0, 150.0));
    assert_eq!(verdict["godot_static"]["pass"], true);
    assert_eq!(verdict["static_drift"]["rate_kb_per_kframe"], 204.8);
    assert_eq!(verdict["static_drift"]["within_bound"], false);
    assert_eq!(verdict["bracket"]["pass"], false);
}

#[test]
fn reported_the_drift_reads_a_uniform_leak_exactly() {
    let sw = swing();
    let mut core_plan = Vec::with_capacity(sw.len() * 3);
    for _ in 0..3 {
        core_plan.extend_from_slice(&sw);
    }
    let span = (core_plan.len() * 4 - 4) as f64;
    let mut plan = vec![WARM];
    plan.extend_from_slice(&core_plan);
    let rows = visits_with(
        &plan,
        150.0,
        |i| 15.0 * i.saturating_sub(1) as f64 / span,
        |_| 0,
    );
    assert_eq!(judge(&rows)["static_drift"]["drift_mb"], 15.0);
}

#[test]
fn reported_an_objects_leak_over_once_entered_maps_shows_in_the_object_drift() {
    let mut plan = vec![WARM];
    plan.extend((1..11).map(|m| step(m, 100.0, 2800, 8)));
    let rows = visits_with(&plan, 150.0, |_| 0.0, |i| 4 * i as i64);
    let verdict = judge_with_probes(
        &rows,
        &bracket_with(100.0, 100.0, 2800, 2800 + 320, 150.0, 150.0),
    );
    assert_eq!(verdict["objects"]["pass"], true);
    assert_eq!(verdict["object_drift"]["within_bound"], false);
    assert_eq!(verdict["bracket"]["pass"], false);
    assert_eq!(verdict["bracket"]["object_growth"], 320);
}

#[test]
fn reported_coverage_gaps_are_reported_not_judged() {
    let mut rows = visits(&warm_swing());
    let tail_plan: Vec<_> = (0..6).map(|m| step(30 + m, 100.0, 2800, 1)).collect();
    rows.extend(visits(&tail_plan));
    let verdict = judge(&rows);
    assert_eq!(verdict["coverage"]["within_limit"], false);
    assert!(verdict["coverage"]["widest_gap_frames"].as_i64().unwrap() > GAP_LIMIT_FRAMES);
    assert_eq!(verdict["pass"], true, "{verdict}");
}

// --- Cadence (2 tests) ---

#[test]
fn cadence_too_coarse_for_the_floor_window_is_refused() {
    assert_eq!(cadence_error(2500, FLOOR_FRAMES), None);
    assert_eq!(cadence_error(FLOOR_FRAMES / 2, FLOOR_FRAMES), None);
    assert!(
        cadence_error(25000, FLOOR_FRAMES)
            .unwrap()
            .contains("coarser")
    );
    let verdict = judge_cadence(&visits(&warm_swing()), 25000, 25001);
    assert_eq!(verdict["pass"], false);
    assert!(verdict["reason"].as_str().unwrap().contains("coarser"));
}

#[test]
fn cadence_the_floor_window_is_frames_not_samples() {
    let rows = visits(&warm_swing());
    assert_eq!(judge(&rows)["floor_samples"], FLOOR_FRAMES / EVERY);
    assert_eq!(
        judge_cadence(&rows, 500, 501)["floor_samples"],
        FLOOR_FRAMES / 500
    );
}

// --- RustHeap (2 tests) ---

#[test]
fn rust_heap_a_growing_rust_heap_fails_whatever_the_map() {
    let rows = [
        row(250.0, 100.0, 2800, 2),
        row(250.0, 100.0, 2800, 2),
        row(380.0, 210.0, 2800, 1),
        row(290.0, 100.0, 2800, 2),
        row(420.0, 210.0, 2800, 1),
    ];
    let verdict = rss_verdict(
        &samples_with(&rows, 1000, 0.0),
        2000,
        16.0,
        DEFAULT_OBJECT_BOUND,
        2000,
        2000,
        &bracket(),
    );
    assert_eq!(verdict["pass"], false);
    assert_eq!(verdict["rust_heap"]["pass"], false);
    assert_eq!(verdict["rust_heap"]["growth_mb"], 60.0);
    assert_eq!(verdict["rust_heap"]["slope_kb_per_kframe"], 20480.0);
}

#[test]
fn rust_heap_a_transient_rust_heap_peak_counts_even_if_it_falls_back() {
    let mut rows = visits(&[WARM, step(1, 100.0, 1, 2)]);
    rows.push(row(300.0, 100.0, 1, 1));
    rows.extend(visits(&swing()));
    let verdict = judge(&rows);
    assert_eq!(verdict["pass"], false);
    assert_eq!(verdict["rust_heap"]["pass"], false);
}

// --- Inputs (2 tests) ---

#[test]
fn inputs_the_verdict_leaves_the_report_samples_untouched() {
    let rows = samples(&visits(&warm_swing()));
    let probes = bracket();
    let before = (rows.clone(), probes.clone());
    let _ = rss_verdict(
        &rows,
        WARMUP,
        16.0,
        DEFAULT_OBJECT_BOUND,
        FLOOR_FRAMES,
        GAP_LIMIT_FRAMES,
        &probes,
    );
    assert_eq!((rows, probes), before);
}

#[test]
fn inputs_missing_or_unreadable_samples_fail_rather_than_pass() {
    assert_eq!(
        rss_verdict(
            &Value::Null,
            0,
            16.0,
            DEFAULT_OBJECT_BOUND,
            FLOOR_FRAMES,
            GAP_LIMIT_FRAMES,
            &bracket()
        )["pass"],
        false
    );
    let flat = visits(&warm_swing());
    assert_eq!(
        rss_verdict(
            &samples(&flat),
            0,
            16.0,
            DEFAULT_OBJECT_BOUND,
            FLOOR_FRAMES,
            GAP_LIMIT_FRAMES,
            &bracket()
        )["pass"],
        false
    );
    assert_eq!(
        rss_verdict(
            &samples(&flat[..2]),
            WARMUP,
            16.0,
            DEFAULT_OBJECT_BOUND,
            FLOOR_FRAMES,
            GAP_LIMIT_FRAMES,
            &bracket()
        )["pass"],
        false
    );
    let mut unreadable = samples(&flat);
    unreadable[2]["rss_kb"] = json!(-1);
    assert_eq!(
        rss_verdict(
            &unreadable,
            WARMUP,
            16.0,
            DEFAULT_OBJECT_BOUND,
            FLOOR_FRAMES,
            GAP_LIMIT_FRAMES,
            &bracket()
        )["pass"],
        false
    );
    for key in ["static_kb", "map", "activity", "rust_live_bytes"] {
        let mut missing = samples(&flat);
        missing[1].as_object_mut().unwrap().remove(key);
        let verdict = rss_verdict(
            &missing,
            WARMUP,
            16.0,
            DEFAULT_OBJECT_BOUND,
            FLOOR_FRAMES,
            GAP_LIMIT_FRAMES,
            &bracket(),
        );
        assert_eq!(verdict["pass"], false, "{key}");
        assert!(
            verdict["reason"].as_str().unwrap().contains("unreadable"),
            "{key}: {verdict}"
        );
    }
}
