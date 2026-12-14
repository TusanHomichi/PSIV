use std::io::Write;
use std::process::{Command, Stdio};

use psiv_native_verify::exchange;
use psiv_native_verify::native_rss::{
    DEFAULT_OBJECT_BOUND, FLOOR_FRAMES, GAP_LIMIT_FRAMES, MIN_FLOOR_SAMPLES, PROBE_SAMPLE_EVERY,
    PROBE_SAMPLES, PROBE_SETTLE_FRAMES, PROBE_SLOT, PROBE_TIMEOUT_FRAMES, ROUTE_BOUND_MB,
    RUN_SLOT_FILE, bracket_verdict,
};
use serde_json::{Value, json};

use crate::helpers::{
    ProbeOpts, WARMUP, bracket, cache, caches_map, default_probe, probe, samples, visits,
    warm_swing,
};

fn run_cli(request: &Value) -> (std::process::ExitStatus, Value) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_psiv-native-verify"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(request.to_string().as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    let body: Value = serde_json::from_slice(&output.stdout).unwrap();
    (output.status, body)
}

#[test]
fn transport_rss_config_exposes_all_rust_owned_constants() {
    let (status, cfg) = run_cli(&json!({"operation": "rss-config"}));
    assert!(status.success());
    assert_eq!(cfg["floor_frames"], FLOOR_FRAMES);
    assert_eq!(cfg["gap_limit_frames"], GAP_LIMIT_FRAMES);
    assert_eq!(cfg["min_floor_samples"], MIN_FLOOR_SAMPLES);
    assert_eq!(cfg["probe_settle_frames"], PROBE_SETTLE_FRAMES);
    assert_eq!(cfg["probe_samples"], PROBE_SAMPLES);
    assert_eq!(cfg["probe_sample_every"], PROBE_SAMPLE_EVERY);
    assert_eq!(cfg["probe_timeout_frames"], PROBE_TIMEOUT_FRAMES);
    assert_eq!(cfg["probe_slot"], PROBE_SLOT);
    assert_eq!(cfg["run_slot_file"], RUN_SLOT_FILE);
    assert_eq!(cfg["route_bound_mb"], ROUTE_BOUND_MB);
    assert_eq!(cfg["default_object_bound"], DEFAULT_OBJECT_BOUND);
    assert!(exchange(&json!({"operation": "rss-config", "extra": 1})).is_err());
}

#[test]
fn transport_rss_cadence_and_verdict_and_bracket_roundtrip_over_cli() {
    let (status, ok_cadence) = run_cli(&json!({"operation": "rss-cadence", "cadence": 2500}));
    assert!(status.success());
    assert_eq!(ok_cadence, json!({"error": null}));

    let (status, bad_cadence) =
        run_cli(&json!({"operation": "rss-cadence", "cadence": 25000, "floor_frames": 10000}));
    assert!(status.success());
    assert!(bad_cadence["error"].as_str().unwrap().contains("coarser"));

    let (status, verdict) = run_cli(&json!({
        "operation": "rss-verdict",
        "samples": samples(&visits(&warm_swing())),
        "warmup_frames": WARMUP,
        "bound_mb": 16.0,
        "probes": bracket(),
    }));
    assert!(status.success());
    assert_eq!(verdict["pass"], true, "{verdict}");
    assert_eq!(verdict["object_bound"], DEFAULT_OBJECT_BOUND);
    assert_eq!(verdict["floor_frames"], FLOOR_FRAMES);
    assert_eq!(verdict["gap_limit_frames"], GAP_LIMIT_FRAMES);

    let (status, b) = run_cli(&json!({
        "operation": "rss-bracket",
        "probes": bracket(),
        "bound_mb": 8.0,
    }));
    assert!(status.success());
    assert_eq!(b["pass"], true, "{b}");
}

#[test]
fn transport_typed_requests_reject_bools_floats_missing_and_unknown_fields() {
    for bad in [
        json!({"operation": "rss-verdict", "bound_mb": 16.0}),
        json!({"operation": "rss-verdict", "warmup_frames": true, "bound_mb": 16.0}),
        json!({"operation": "rss-verdict", "warmup_frames": 5000.0, "bound_mb": 16.0}),
        json!({"operation": "rss-verdict", "warmup_frames": 5000, "bound_mb": true}),
        json!({"operation": "rss-verdict", "warmup_frames": 5000, "bound_mb": "16"}),
        json!({"operation": "rss-verdict", "warmup_frames": 5000, "bound_mb": 16.0, "object_bound": true}),
        json!({"operation": "rss-verdict", "warmup_frames": 5000, "bound_mb": 16.0, "floor_frames": 10000.5}),
        json!({"operation": "rss-verdict", "warmup_frames": 5000, "bound_mb": 16.0, "gap_limit_frames": false}),
        json!({"operation": "rss-verdict", "warmup_frames": 5000, "bound_mb": 16.0, "unknown": 1}),
        json!({"operation": "rss-cadence"}),
        json!({"operation": "rss-cadence", "cadence": true}),
        json!({"operation": "rss-cadence", "cadence": 2500.0}),
        json!({"operation": "rss-cadence", "cadence": 2500, "floor_frames": false}),
        json!({"operation": "rss-cadence", "cadence": 2500, "extra": 1}),
        json!({"operation": "rss-bracket"}),
        json!({"operation": "rss-bracket", "bound_mb": true}),
        json!({"operation": "rss-bracket", "bound_mb": 8.0, "object_bound": 64.5}),
        json!({"operation": "rss-bracket", "bound_mb": 8.0, "extra": 1}),
        json!({"operation": "rss-unknown"}),
    ] {
        let (status, body) = run_cli(&bad);
        assert!(!status.success(), "{bad}: {body}");
        assert!(body["error"].is_string(), "{bad}: {body}");
    }
}

#[test]
fn bracket_edge_cases_single_probe_cache_bool_cache_and_optional_nodes() {
    let start = probe(ProbeOpts {
        caches: Some(caches_map(&[("only_start", cache(1, None, 0, 0, 0.0, 10))])),
        ..ProbeOpts::default()
    });
    let end = probe(ProbeOpts {
        caches: Some(caches_map(&[("only_end", cache(1, None, 0, 0, 0.0, 10))])),
        ..ProbeOpts::default()
    });
    let verdict = bracket_verdict(&json!({"start": start, "end": end}), 16.0, 64);
    assert_eq!(verdict["pass"], false);
    assert_eq!(
        verdict["caches"]["only_start"]["reason"],
        "reported by one probe only"
    );
    assert_eq!(
        verdict["caches"]["only_end"]["reason"],
        "reported by one probe only"
    );

    let mut bool_cache_probe = default_probe();
    bool_cache_probe["samples"][0]["caches"]["battle_command_tiles"]["entries"] = json!(true);
    let verdict = bracket_verdict(
        &json!({"start": default_probe(), "end": bool_cache_probe}),
        16.0,
        64,
    );
    assert_eq!(verdict["pass"], false);
    assert!(verdict["reason"].as_str().unwrap().contains("named caches"));

    let mut no_nodes = default_probe();
    for sample in no_nodes["samples"].as_array_mut().unwrap() {
        sample.as_object_mut().unwrap().remove("nodes");
    }
    let verdict = bracket_verdict(
        &json!({"start": no_nodes, "end": default_probe()}),
        16.0,
        64,
    );
    assert_eq!(verdict["pass"], true);
    assert!(verdict["node_growth"].is_null());
}
