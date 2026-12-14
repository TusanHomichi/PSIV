use psiv_native_verify::native_rss::{
    DEFAULT_OBJECT_BOUND, FLOOR_FRAMES, GAP_LIMIT_FRAMES, ROUTE_BOUND_MB, rss_verdict,
};
use serde_json::{Value, json};

use crate::helpers::{Row, WARMUP, bracket, bracket_with, cache, row, samples, visits, warm_swing};

// --- NamedCachesInTheFloors (10 tests) ---

fn floor_rows(count: usize, step: i64) -> Vec<Row> {
    (0..count)
        .map(|index| row(250.0, 100.0, 3000 + index as i64 * step, 1))
        .collect()
}

fn cached_samples(rows: &[Row], cache_objects: &[i64], cache_bytes: &[i64]) -> Value {
    let mut recorded = samples(rows);
    for ((item, &objects), &bytes) in recorded
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .zip(cache_objects)
        .zip(cache_bytes)
    {
        item["cache_objects"] = json!(objects);
        item["cache_bytes"] = json!(bytes);
        item["cache_per_texture"] = json!(2);
    }
    recorded
}

#[test]
fn named_caches_a_filling_named_cache_is_not_a_leak() {
    let rows = floor_rows(10, 60);
    let caches: Vec<i64> = rows.iter().map(|r| 200 + (r.objects - 3000)).collect();
    let recorded = cached_samples(&rows, &caches, &[0; 10]);
    let verdict = rss_verdict(
        &recorded,
        WARMUP,
        16.0,
        DEFAULT_OBJECT_BOUND,
        FLOOR_FRAMES,
        GAP_LIMIT_FRAMES,
        &bracket(),
    );
    assert_eq!(verdict["pass"], true, "{verdict}");
    assert_eq!(verdict["objects"]["growth"], 0);
}

#[test]
fn named_caches_the_same_growth_without_cache_counts_fails() {
    let verdict = rss_verdict(
        &samples(&floor_rows(10, 60)),
        WARMUP,
        16.0,
        DEFAULT_OBJECT_BOUND,
        FLOOR_FRAMES,
        GAP_LIMIT_FRAMES,
        &bracket(),
    );
    assert_eq!(verdict["objects"]["pass"], false, "{verdict}");
    assert_eq!(verdict["objects"]["growth"], 300);
}

#[test]
fn named_caches_a_partial_cache_still_leaves_the_residual_leak() {
    let rows = floor_rows(10, 100);
    let caches: Vec<i64> = (0..10).map(|i| 200 + 20 * i).collect();
    let recorded = cached_samples(&rows, &caches, &[0; 10]);
    let verdict = rss_verdict(
        &recorded,
        WARMUP,
        16.0,
        DEFAULT_OBJECT_BOUND,
        FLOOR_FRAMES,
        GAP_LIMIT_FRAMES,
        &bracket(),
    );
    assert_eq!(verdict["objects"]["pass"], false, "{verdict}");
    assert!(verdict["objects"]["growth"].as_i64().unwrap() > 64);
    assert_eq!(verdict["objects"]["outside_caches"], true);
}

#[test]
fn named_caches_a_mixed_sample_set_fails_rather_than_judging_raw() {
    let mut recorded = samples(&floor_rows(10, 60));
    recorded[1]["cache_objects"] = json!(200);
    recorded[1]["cache_bytes"] = json!(0);
    recorded[1]["cache_per_texture"] = json!(2);
    let verdict = rss_verdict(
        &recorded,
        WARMUP,
        16.0,
        DEFAULT_OBJECT_BOUND,
        FLOOR_FRAMES,
        GAP_LIMIT_FRAMES,
        &bracket(),
    );
    assert_eq!(verdict["pass"], false);
    assert!(
        verdict["reason"]
            .as_str()
            .unwrap()
            .contains("lack the named cache")
    );
}

#[test]
fn named_caches_larger_than_the_objects_fail() {
    let rows = floor_rows(10, 60);
    let caches: Vec<i64> = (0..10).map(|i| 3000 + 2000 * i).collect();
    let recorded = cached_samples(&rows, &caches, &[0; 10]);
    let verdict = rss_verdict(
        &recorded,
        WARMUP,
        16.0,
        DEFAULT_OBJECT_BOUND,
        FLOOR_FRAMES,
        GAP_LIMIT_FRAMES,
        &bracket(),
    );
    assert_eq!(verdict["pass"], false);
    assert!(verdict["reason"].as_str().unwrap().contains("exceed"));
}

#[test]
fn named_caches_the_static_floors_subtract_the_cache_bytes() {
    let rows: Vec<Row> = (0..10)
        .map(|i| {
            let s = 100.0 + 10.0 * i as f64;
            row(s + 150.0, s, 3000, 1)
        })
        .collect();
    let bytes: Vec<i64> = (0..10).map(|i| 10 * i * 1024 * 1024).collect();
    let recorded = cached_samples(&rows, &[200; 10], &bytes);
    let verdict = rss_verdict(
        &recorded,
        WARMUP,
        16.0,
        DEFAULT_OBJECT_BOUND,
        FLOOR_FRAMES,
        GAP_LIMIT_FRAMES,
        &bracket(),
    );
    assert_eq!(verdict["pass"], true, "{verdict}");
    assert_eq!(verdict["godot_static"]["growth_mb"], 0.0);
    assert_eq!(verdict["godot_static"]["outside_caches"], true);
}

#[test]
fn named_caches_the_positive_case_labels_both_floors_outside_caches() {
    let rows = floor_rows(10, 60);
    let caches: Vec<i64> = rows.iter().map(|r| 200 + (r.objects - 3000)).collect();
    let recorded = cached_samples(&rows, &caches, &[0; 10]);
    let verdict = rss_verdict(
        &recorded,
        WARMUP,
        16.0,
        DEFAULT_OBJECT_BOUND,
        FLOOR_FRAMES,
        GAP_LIMIT_FRAMES,
        &bracket(),
    );
    assert_eq!(verdict["objects"]["outside_caches"], true);
    assert_eq!(verdict["godot_static"]["outside_caches"], true);
    assert_eq!(verdict["object_drift"]["drift"], 0.0);
    assert_eq!(verdict["object_drift"]["outside_caches"], true);
    assert_eq!(verdict["static_drift"]["outside_caches"], true);
}

#[test]
fn named_caches_a_basis_mismatch_fails() {
    let rows = floor_rows(10, 60);
    let mut recorded = cached_samples(&rows, &[200; 10], &[0; 10]);
    recorded[1]["cache_per_texture"] = json!(3);
    let verdict = rss_verdict(
        &recorded,
        WARMUP,
        16.0,
        DEFAULT_OBJECT_BOUND,
        FLOOR_FRAMES,
        GAP_LIMIT_FRAMES,
        &bracket(),
    );
    assert_eq!(verdict["pass"], false);
    assert!(verdict["reason"].as_str().unwrap().contains("basis"));
}

#[test]
fn named_caches_a_boolean_cache_count_fails() {
    let rows = floor_rows(10, 60);
    let mut recorded = cached_samples(&rows, &[200; 10], &[0; 10]);
    recorded[1]["cache_objects"] = json!(true);
    let verdict = rss_verdict(
        &recorded,
        WARMUP,
        16.0,
        DEFAULT_OBJECT_BOUND,
        FLOOR_FRAMES,
        GAP_LIMIT_FRAMES,
        &bracket(),
    );
    assert_eq!(verdict["pass"], false);
    assert!(
        verdict["reason"]
            .as_str()
            .unwrap()
            .contains("not an integer")
    );
}

#[test]
fn named_caches_cache_bytes_larger_than_static_memory_fail() {
    let rows = floor_rows(10, 60);
    let mut recorded = cached_samples(&rows, &[200; 10], &[0; 10]);
    let static_kb = recorded[1]["static_kb"].as_i64().unwrap();
    recorded[1]["cache_bytes"] = json!(static_kb * 1024 + 1);
    let verdict = rss_verdict(
        &recorded,
        WARMUP,
        16.0,
        DEFAULT_OBJECT_BOUND,
        FLOOR_FRAMES,
        GAP_LIMIT_FRAMES,
        &bracket(),
    );
    assert_eq!(verdict["pass"], false);
    assert!(verdict["reason"].as_str().unwrap().contains("exceed"));
}

// --- TheMeasuredBounds (3 tests) ---

#[test]
fn measured_bounds_the_constants_are_the_measured_ones() {
    assert_eq!(ROUTE_BOUND_MB, 8.0);
    assert_eq!(DEFAULT_OBJECT_BOUND, 64);
}

#[test]
fn measured_bounds_the_static_bound_is_the_constant() {
    for (rise, expected) in [(8.0, true), (8.5, false)] {
        let mut rows = vec![row(250.0, 100.0, 3000, 1); 3];
        rows.extend(vec![row(250.0 + rise, 100.0 + rise, 3000, 1); 6]);
        let verdict = rss_verdict(
            &samples(&rows),
            WARMUP,
            ROUTE_BOUND_MB,
            DEFAULT_OBJECT_BOUND,
            FLOOR_FRAMES,
            GAP_LIMIT_FRAMES,
            &bracket_with(100.0 + rise, 100.0 + rise, 2800, 2800, 150.0, 150.0),
        );
        assert_eq!(verdict["godot_static"]["pass"], expected, "{rise}");
        assert_eq!(verdict["pass"], expected, "{rise}");
    }
}

#[test]
fn measured_bounds_the_object_bound_is_the_constant() {
    for (rise, expected) in [(64, true), (65, false)] {
        let mut rows = vec![row(250.0, 100.0, 3000, 1); 3];
        rows.extend(vec![row(250.0, 100.0, 3000 + rise, 1); 6]);
        let verdict = rss_verdict(
            &samples(&rows),
            WARMUP,
            ROUTE_BOUND_MB,
            DEFAULT_OBJECT_BOUND,
            FLOOR_FRAMES,
            GAP_LIMIT_FRAMES,
            &bracket(),
        );
        assert_eq!(verdict["objects"]["pass"], expected, "{rise}");
    }
}

// --- TheCacheBasis (2 tests) ---

fn basis_cached() -> Value {
    let rows = floor_rows(10, 60);
    cached_samples(&rows, &[200; 10], &[0; 10])
}

#[test]
fn cache_basis_the_probes_bases_must_match() {
    let mut probes = bracket();
    probes["end"]["objects_per_texture"] = json!(3);
    let verdict = rss_verdict(
        &basis_cached(),
        WARMUP,
        16.0,
        DEFAULT_OBJECT_BOUND,
        FLOOR_FRAMES,
        GAP_LIMIT_FRAMES,
        &probes,
    );
    assert_eq!(verdict["pass"], false);
    assert!(verdict["reason"].as_str().unwrap().contains("bases differ"));
}

#[test]
fn cache_basis_a_non_integer_sample_basis_fails_with_a_reason() {
    let mut recorded = basis_cached();
    recorded[1]["cache_per_texture"] = json!([2]);
    let verdict = rss_verdict(
        &recorded,
        WARMUP,
        16.0,
        DEFAULT_OBJECT_BOUND,
        FLOOR_FRAMES,
        GAP_LIMIT_FRAMES,
        &bracket(),
    );
    assert_eq!(verdict["pass"], false);
    assert!(verdict["reason"].as_str().unwrap().contains("basis"));
}

// --- ReleaseTemplates (4 tests) ---

fn release_fixture() -> (Value, Value) {
    let mut rows = samples(&visits(&warm_swing()));
    let mut probes = bracket();
    for item in rows.as_array_mut().unwrap() {
        item["static_available"] = json!(false);
        item["static_kb"] = json!(0);
        item["cache_bytes"] = json!(4 * 1024 * 1024);
        item["cache_objects"] = json!(2);
        item["cache_per_texture"] = json!(2);
    }
    let texture_cache = json!({"texture_cache": cache(1, None, 0, 0, 4.0, 100)});
    for side in ["start", "end"] {
        probes[side]["orphan_monitor_available"] = json!(false);
        probes[side]["orphan_monitor_alive"] = json!(false);
        for item in probes[side]["samples"].as_array_mut().unwrap() {
            item["static_available"] = json!(false);
            item["static_kb"] = json!(0);
            item["caches"] = texture_cache.clone();
        }
    }
    (rows, probes)
}

#[test]
fn release_map_image_swing_is_not_mistaken_for_rust_heap_growth() {
    let (rows, probes) = release_fixture();
    let result = rss_verdict(
        &rows,
        WARMUP,
        16.0,
        DEFAULT_OBJECT_BOUND,
        FLOOR_FRAMES,
        GAP_LIMIT_FRAMES,
        &probes,
    );
    assert_eq!(result["pass"], true, "{result}");
    assert_eq!(result["static_available"], false);
    assert_eq!(result["godot_static"]["judged"], false);
    assert!(result["godot_static"]["growth_mb"].is_null());
    assert!(result["bracket"]["static_growth_mb"].is_null());
}

#[test]
fn release_still_rejects_counted_rust_leaks_and_object_leaks() {
    for kind in ["rust", "objects"] {
        let (mut rows, mut probes) = release_fixture();
        if kind == "rust" {
            let last = rows.as_array_mut().unwrap().last_mut().unwrap();
            let cur = last["rust_live_bytes"].as_i64().unwrap();
            last["rust_live_bytes"] = json!(cur + 20 * 1024 * 1024);
        } else {
            for item in probes["end"]["samples"].as_array_mut().unwrap() {
                let cur = item["objects"].as_i64().unwrap();
                item["objects"] = json!(cur + 100);
            }
        }
        let result = rss_verdict(
            &rows,
            WARMUP,
            16.0,
            DEFAULT_OBJECT_BOUND,
            FLOOR_FRAMES,
            GAP_LIMIT_FRAMES,
            &probes,
        );
        assert_eq!(result["pass"], false, "{kind}");
    }
}

#[test]
fn release_rejects_mixed_or_contradictory_counter_modes() {
    type ReleaseMutator = fn(&mut Value, &mut Value);
    let mutations: [(&str, ReleaseMutator); 5] = [
        ("sample_static_available", |rows, _| {
            rows.as_array_mut().unwrap().last_mut().unwrap()["static_available"] = json!(true);
        }),
        ("sample_static_kb", |rows, _| {
            rows.as_array_mut().unwrap().last_mut().unwrap()["static_kb"] = json!(1);
        }),
        ("probe_static_available", |_, probes| {
            probes["end"]["samples"]
                .as_array_mut()
                .unwrap()
                .last_mut()
                .unwrap()["static_available"] = json!(true);
        }),
        ("probe_orphan_monitor_available", |_, probes| {
            probes["end"]["orphan_monitor_available"] = json!(true);
        }),
        ("probe_orphan_nodes", |_, probes| {
            probes["end"]["samples"]
                .as_array_mut()
                .unwrap()
                .last_mut()
                .unwrap()["orphan_nodes"] = json!(1);
        }),
    ];
    for (name, mutate) in mutations {
        let (mut rows, mut probes) = release_fixture();
        mutate(&mut rows, &mut probes);
        let result = rss_verdict(
            &rows,
            WARMUP,
            16.0,
            DEFAULT_OBJECT_BOUND,
            FLOOR_FRAMES,
            GAP_LIMIT_FRAMES,
            &probes,
        );
        assert_eq!(result["pass"], false, "{name}: {result}");
    }
}

#[test]
fn release_probe_failures_keep_reason_only_bracket_diagnostics() {
    for defect in [
        "missing",
        "unsettled",
        "unreadable",
        "malformed",
        "capability",
    ] {
        let (rows, mut probes) = release_fixture();
        match defect {
            "missing" => {
                probes.as_object_mut().unwrap().remove("end");
            }
            "unsettled" => {
                probes["end"]["settled"] = json!(false);
            }
            "unreadable" => {
                probes["end"]["samples"][0]["rss_kb"] = json!(0);
            }
            "malformed" => {
                probes["end"]["samples"][0]
                    .as_object_mut()
                    .unwrap()
                    .remove("caches");
            }
            "capability" => {
                probes["end"]["orphan_monitor_available"] = json!(true);
            }
            _ => unreachable!(),
        }
        let result = rss_verdict(
            &rows,
            WARMUP,
            16.0,
            DEFAULT_OBJECT_BOUND,
            FLOOR_FRAMES,
            GAP_LIMIT_FRAMES,
            &probes,
        );
        assert_eq!(result["pass"], false, "{defect}");
        assert_eq!(result["bracket"]["pass"], false, "{defect}");
        assert!(result["bracket"]["reason"].is_string(), "{defect}");
        assert!(
            result["bracket"].get("static_growth_mb").is_none(),
            "{defect}"
        );
    }
}
