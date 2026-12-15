//! Zero-ROM Linux CLI integration tests for default Godot ORDER replay
//! verification (`psiv-native-verify order [--backend godot] --source <FILE>
//! --replay <DIR> --oracle-ram <FILE> --oracle-frames <DIR> --out <NEW_FILE>`)
//! and backwards compatibility for the legacy `--ordered`/`--route` form.

mod controls;
mod fixture;

use std::fs;
use std::path::Path;

use psiv_native_verify::order::{MENU_REGION_SPECS, ORIGINAL_PARTY, WANTED_PARTY};
use psiv_native_verify::sha256;
use serde_json::{Value, json};

use super::super::presentation_helpers::run_cli;
use super::super::read_json;
use super::fixture::BIOPLANT_MAP;

use self::fixture::OrderGodotHarness;

fn assert_expected_verdict(harness: &OrderGodotHarness, verdict: &Value, capture_dir: &Path) {
    assert_eq!(verdict["complete"], json!(true));
    assert_eq!(
        verdict["source_sha256"],
        json!(sha256(&harness.order.source))
    );
    assert_eq!(
        verdict["ordered_sha256"],
        json!(sha256(&harness.order.ordered))
    );
    assert_eq!(
        verdict["oracle_ram_sha256"],
        json!(sha256(&harness.order.oracle_ram))
    );
    assert_eq!(verdict["party_before"], json!(ORIGINAL_PARTY));
    assert_eq!(verdict["party_after"], json!(WANTED_PARTY));
    assert_eq!(
        verdict["changed_payload_offsets"],
        json!(["0x30a", "0x30b", "0x30c", "0x30d"])
    );

    let regions = verdict["menu_regions"]
        .as_array()
        .expect("menu_regions array");
    assert_eq!(regions.len(), MENU_REGION_SPECS.len());
    // order-open matches both 1832 and 1845 -> earliest match 1832 must be recorded.
    let expected_frames = [1832_u64, 1880, 1915, 1985];
    for ((entry, spec), expected_frame) in regions
        .iter()
        .zip(MENU_REGION_SPECS.iter())
        .zip(expected_frames)
    {
        assert_eq!(entry["label"], json!(spec.label));
        assert_eq!(entry["region"], json!(spec.rect));
        assert_eq!(entry["oracle_frame"], json!(expected_frame));
        assert_eq!(entry["different_pixels"], json!(0));
        assert_eq!(entry["rmse"], json!(0.0));
        let native_png = capture_dir.join(format!("{}.png", spec.label));
        let oracle_png = harness
            .order
            .oracle_frames
            .join(format!("frame_{expected_frame}.png"));
        assert_eq!(
            entry["native_sha256"],
            json!(sha256(&fs::read(&native_png).expect("read native PNG")))
        );
        assert_eq!(
            entry["oracle_sha256"],
            json!(sha256(&fs::read(&oracle_png).expect("read oracle PNG")))
        );
    }
}

#[test]
fn order_godot_prepare_replay_and_verify_passes_for_default_and_explicit_backend() {
    let harness = OrderGodotHarness::new("godot-order-pass");
    let replay = harness.build_replay("pass");

    assert!(
        !replay.dir.join("observations/order-cancelled.png").exists(),
        "order-cancelled must not produce a screenshot capture"
    );

    // Confirm the fixture exercises float-encoded Godot state with leader/scene.
    let committed_state = replay.native_report["observations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["label"] == "order-committed")
        .unwrap()["state"]
        .as_object()
        .unwrap();
    assert_eq!(
        committed_state["map"].as_f64(),
        Some(f64::from(BIOPLANT_MAP))
    );
    assert!(committed_state["map"].as_u64().is_none());
    assert_eq!(committed_state["leader"].as_f64(), Some(4.0));
    assert!(committed_state.get("leader_sheet").is_none());
    assert_eq!(committed_state["scene"], json!(false));
    assert!(committed_state.get("scene_active").is_none());
    assert_eq!(committed_state["title"], json!(false));
    assert_eq!(committed_state["battle"], Value::Null);
    assert_eq!(committed_state["stepping"], json!(false));
    assert_eq!(committed_state["dialogue"], json!(false));
    assert_eq!(committed_state["transition"], json!(false));

    // Default backend (no --backend flag) verifies the Godot replay directory.
    let out = harness.fresh_verdict_path("pass-default");
    let pass = harness.run_order_default(&replay.dir, &out);
    let stdout = String::from_utf8_lossy(&pass.stdout);
    let stderr = String::from_utf8_lossy(&pass.stderr);
    assert_eq!(
        pass.status.code(),
        Some(0),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );
    let stdout_json: Value = serde_json::from_slice(&pass.stdout).expect("parse stdout JSON");
    let file_json = read_json(&out);
    assert_eq!(stdout_json, file_json);
    assert_expected_verdict(&harness, &file_json, &replay.dir.join("observations"));

    // Explicit `--backend godot` and `--backend=godot` produce the exact same verdict.
    for (tag, backend_args) in [
        ("pass-explicit", &["--backend", "godot"][..]),
        ("pass-inline", &["--backend=godot"][..]),
    ] {
        let alt_out = harness.fresh_verdict_path(tag);
        let alt = harness.run_order_verify_with(
            backend_args,
            &harness.order.source_path,
            &replay.dir,
            &harness.order.oracle_ram_path,
            &harness.order.oracle_frames,
            &alt_out,
        );
        assert_eq!(
            alt.status.code(),
            Some(0),
            "case={tag}\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&alt.stdout),
            String::from_utf8_lossy(&alt.stderr),
        );
        assert_eq!(read_json(&alt_out), file_json);
    }

    // `--out NEW_FILE` refuses overwriting an existing file and leaves it untouched.
    let before = fs::read(&out).expect("read existing verdict");
    let overwrite = harness.run_order_default(&replay.dir, &out);
    assert_eq!(
        overwrite.status.code(),
        Some(1),
        "must refuse overwriting existing --out file"
    );
    assert_eq!(fs::read(&out).expect("re-read verdict"), before);
}

#[test]
fn order_godot_legacy_ordered_and_route_form_remains_supported_and_rejects_mixed_flags() {
    let harness = OrderGodotHarness::new("godot-order-legacy");
    let (ordered_path, route_path) = harness.write_legacy_route_fixture("pass");
    let route_dir = route_path.parent().unwrap();

    for (tag, backend_args) in [
        ("legacy-default", &[][..]),
        ("legacy-godot", &["--backend", "godot"][..]),
    ] {
        let out = harness.fresh_verdict_path(tag);
        let mut args = vec!["order"];
        args.extend_from_slice(backend_args);
        args.extend_from_slice(&[
            "--source",
            harness.order.source_path.to_str().unwrap(),
            "--ordered",
            ordered_path.to_str().unwrap(),
            "--route",
            route_path.to_str().unwrap(),
            "--oracle-ram",
            harness.order.oracle_ram_path.to_str().unwrap(),
            "--oracle-frames",
            harness.order.oracle_frames.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ]);
        let output = run_cli(&args);
        assert_eq!(
            output.status.code(),
            Some(0),
            "case={tag}\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
        let stdout_json: Value = serde_json::from_slice(&output.stdout).expect("parse stdout");
        let file_json = read_json(&out);
        assert_eq!(stdout_json, file_json);
        assert_expected_verdict(&harness, &file_json, route_dir);
    }

    // Usage errors mixing `--replay` with `--ordered`/`--route` or omitting modes exit 2.
    let replay = harness.build_replay("usage");
    let out = harness.fresh_verdict_path("usage-never-written");
    let src_s = harness.order.source_path.to_str().unwrap();
    let ord_s = ordered_path.to_str().unwrap();
    let rte_s = route_path.to_str().unwrap();
    let rep_s = replay.dir.to_str().unwrap();
    let ram_s = harness.order.oracle_ram_path.to_str().unwrap();
    let frm_s = harness.order.oracle_frames.to_str().unwrap();
    let out_s = out.to_str().unwrap();
    let prep = harness.order.bevy.checkout.dir.join("prep-never-created");
    let prep_s = prep.to_str().unwrap();

    let invalid_cases: [(&str, Vec<&str>); 8] = [
        (
            "default-replay-with-ordered",
            vec![
                "order",
                "--source",
                src_s,
                "--replay",
                rep_s,
                "--ordered",
                ord_s,
                "--oracle-ram",
                ram_s,
                "--oracle-frames",
                frm_s,
                "--out",
                out_s,
            ],
        ),
        (
            "default-replay-with-route",
            vec![
                "order",
                "--source",
                src_s,
                "--replay",
                rep_s,
                "--route",
                rte_s,
                "--oracle-ram",
                ram_s,
                "--oracle-frames",
                frm_s,
                "--out",
                out_s,
            ],
        ),
        (
            "godot-replay-with-ordered-and-route",
            vec![
                "order",
                "--backend",
                "godot",
                "--source",
                src_s,
                "--replay",
                rep_s,
                "--ordered",
                ord_s,
                "--route",
                rte_s,
                "--oracle-ram",
                ram_s,
                "--oracle-frames",
                frm_s,
                "--out",
                out_s,
            ],
        ),
        (
            "godot-ordered-without-route",
            vec![
                "order",
                "--backend",
                "godot",
                "--source",
                src_s,
                "--ordered",
                ord_s,
                "--oracle-ram",
                ram_s,
                "--oracle-frames",
                frm_s,
                "--out",
                out_s,
            ],
        ),
        (
            "godot-route-without-ordered",
            vec![
                "order",
                "--backend",
                "godot",
                "--source",
                src_s,
                "--route",
                rte_s,
                "--oracle-ram",
                ram_s,
                "--oracle-frames",
                frm_s,
                "--out",
                out_s,
            ],
        ),
        (
            "godot-missing-replay-and-legacy",
            vec![
                "order",
                "--backend",
                "godot",
                "--source",
                src_s,
                "--oracle-ram",
                ram_s,
                "--oracle-frames",
                frm_s,
                "--out",
                out_s,
            ],
        ),
        (
            "godot-replay-missing-out",
            vec![
                "order",
                "--backend",
                "godot",
                "--source",
                src_s,
                "--replay",
                rep_s,
                "--oracle-ram",
                ram_s,
                "--oracle-frames",
                frm_s,
            ],
        ),
        (
            "prepare-with-godot-backend",
            vec![
                "order",
                "--backend",
                "godot",
                "--source",
                src_s,
                "--prepare",
                prep_s,
            ],
        ),
    ];

    for (name, args) in invalid_cases {
        let output = run_cli(&args);
        assert_eq!(
            output.status.code(),
            Some(2),
            "case={name}\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
        assert!(!out.exists(), "case={name}: must not write --out");
        assert!(!prep.exists(), "case={name}: must not create --prepare");
    }
}
