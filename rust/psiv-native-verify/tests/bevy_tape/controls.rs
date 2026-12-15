//! Post-launch negative controls for `psiv-native-verify tape --backend bevy`
//! (`#887`): swapped, truncated, symlinked, or missing actual evidence despite
//! host pass; forged report fields and Godot-only schema leaks; forged
//! `--drop-pad-at` success; and mid-run input mutations.
//!
//! Every post-launch evidence failure must exit 1 and publish a failed
//! `<out>/receipt.json` with `backend == "bevy"` and `pass == false`.

use std::fs;

use serde_json::{Map, Value, json};

use crate::fake_host::HostBehavior;
use crate::{
    BevyTapeFixture, HANDOFF_TICK, assert_failed_evidence_receipt, assert_lock_released,
    read_receipt,
};

#[test]
fn swapped_truncated_symlinked_and_missing_actual_evidence_fail_despite_host_pass() {
    let fixture = BevyTapeFixture::new("bevy-tape-evidence-neg");
    let written_bytes = fs::read(&fixture.written_save).expect("read written save");

    let base_args = [
        "--expect-save",
        fixture.expect_save.to_str().unwrap(),
        "--expect-written-save",
        fixture.written_save.to_str().unwrap(),
        "--expect-map",
        "0x13",
        "--expect-cell",
        "12,34",
        "--checkpoints",
        fixture.checkpoints_file.to_str().unwrap(),
        "--observations",
        fixture.observations_file.to_str().unwrap(),
    ];

    let healthy_base = || HostBehavior {
        write_live_slot: Some(written_bytes.clone()),
        camp_save_acks: Some([1, 0, 0]),
        ..HostBehavior::default()
    };

    let cases: Vec<(&str, HostBehavior)> = vec![
        (
            "missing-snapshot",
            HostBehavior {
                skip_snapshot: true,
                ..healthy_base()
            },
        ),
        (
            "truncated-snapshot",
            HostBehavior {
                truncate_snapshot_to: Some(4),
                ..healthy_base()
            },
        ),
        (
            "swapped-snapshot",
            HostBehavior {
                snapshot_bytes: Some(b"wrong-final-slot-snapshot-bytes!".to_vec()),
                ..healthy_base()
            },
        ),
        (
            "symlink-snapshot",
            HostBehavior {
                symlink_snapshot_target: Some(fixture.expect_save.clone()),
                ..healthy_base()
            },
        ),
        (
            "missing-checkpoint-file",
            HostBehavior {
                skip_checkpoint_indices: vec![0],
                ..healthy_base()
            },
        ),
        (
            "swapped-checkpoint-file",
            HostBehavior {
                swap_checkpoint: Some((0, b"wrong-checkpoint-00-bytes-------".to_vec())),
                ..healthy_base()
            },
        ),
        (
            "truncated-checkpoint-file",
            HostBehavior {
                truncate_checkpoint: Some((0, 5)),
                ..healthy_base()
            },
        ),
        (
            "symlink-checkpoint-file",
            HostBehavior {
                symlink_checkpoint: Some((0, fixture.cp0_save.clone())),
                ..healthy_base()
            },
        ),
        (
            "swapped-written-save",
            HostBehavior {
                write_live_slot: Some(b"wrong-camp-written-save-bytes---".to_vec()),
                ..healthy_base()
            },
        ),
        (
            "missing-written-save",
            HostBehavior {
                write_live_slot: None,
                camp_save_acks: Some([1, 0, 0]),
                ..healthy_base()
            },
        ),
        (
            "unacknowledged-written-save",
            HostBehavior {
                camp_save_acks: Some([0, 0, 0]),
                ..healthy_base()
            },
        ),
        (
            "missing-report",
            HostBehavior {
                skip_report: true,
                ..healthy_base()
            },
        ),
        (
            "truncated-report",
            HostBehavior {
                raw_report: Some("{\"result\": \"pass\", \"frames".to_owned()),
                ..healthy_base()
            },
        ),
    ];

    for (name, behavior) in cases {
        let (host, _) = fixture.write_host(name, &behavior);
        let (output, out) = fixture.run_bevy(&format!("out-{name}"), &host, &base_args, &[]);
        assert_failed_evidence_receipt(&output, &out, name);
        assert_lock_released(&fixture.lock_file);
    }
    fixture.assert_no_decoys_invoked();
}

#[test]
fn forged_report_fields_and_godot_only_schema_fail_despite_host_pass() {
    let fixture = BevyTapeFixture::new("bevy-tape-report-neg");
    let base_args = [
        "--expect-save",
        fixture.expect_save.to_str().unwrap(),
        "--expect-map",
        "0x13",
        "--expect-cell",
        "12,34",
        "--observations",
        fixture.observations_file.to_str().unwrap(),
    ];

    let patch_map = |entries: &[(&str, Value)]| -> Map<String, Value> {
        entries
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
            .collect()
    };

    let cases: Vec<(&str, HostBehavior)> = vec![
        (
            "wrong-first-pad",
            HostBehavior {
                report_patch: Some(patch_map(&[("first_pad", json!(0))])),
                ..HostBehavior::default()
            },
        ),
        (
            "wrong-last-pad",
            HostBehavior {
                report_patch: Some(patch_map(&[("last_pad", json!(0))])),
                ..HostBehavior::default()
            },
        ),
        (
            "missing-title-handoff-tick",
            HostBehavior {
                remove_report_keys: vec!["title_handoff_shell_tick".to_owned()],
                ..HostBehavior::default()
            },
        ),
        (
            "title-handoff-gap",
            HostBehavior {
                report_patch: Some(patch_map(&[(
                    "first_gameplay_shell_tick",
                    json!(HANDOFF_TICK + 2),
                )])),
                ..HostBehavior::default()
            },
        ),
        (
            "post-stop-leak",
            HostBehavior {
                report_patch: Some(patch_map(&[("post_stop_session_frames", json!(13))])),
                ..HostBehavior::default()
            },
        ),
        (
            "wrong-endpoint-map",
            HostBehavior {
                report_patch: Some(patch_map(&[(
                    "endpoint",
                    json!({"map": 18, "cell": [12, 34], "title": false, "scene": false}),
                )])),
                ..HostBehavior::default()
            },
        ),
        (
            "wrong-endpoint-cell",
            HostBehavior {
                report_patch: Some(patch_map(&[(
                    "endpoint",
                    json!({"map": 19, "cell": [12, 35], "title": false, "scene": false}),
                )])),
                ..HostBehavior::default()
            },
        ),
        (
            "godot-only-rss-field",
            HostBehavior {
                report_patch: Some(patch_map(&[("rss_samples", json!([]))])),
                ..HostBehavior::default()
            },
        ),
        (
            "observation-tick-mismatch",
            HostBehavior {
                report_patch: Some(patch_map(&[(
                    "observations",
                    json!([
                        {
                            "label": "mid_field",
                            "frame": 6,
                            "state": {"map": 19, "cell": [12, 34], "tick": 999, "scene_active": false}
                        },
                        {
                            "label": "endpoint_state",
                            "frame": 12,
                            "state": {"map": 19, "cell": [12, 34], "tick": HANDOFF_TICK + 12, "scene_active": false}
                        }
                    ]),
                )])),
                ..HostBehavior::default()
            },
        ),
    ];

    for (name, behavior) in cases {
        let (host, _) = fixture.write_host(name, &behavior);
        let (output, out) = fixture.run_bevy(&format!("out-{name}"), &host, &base_args, &[]);
        assert_failed_evidence_receipt(&output, &out, name);
        assert_lock_released(&fixture.lock_file);
    }
    fixture.assert_no_decoys_invoked();
}

#[test]
fn forged_drop_pad_success_fails_receipt_and_genuine_drop_fail_is_retained() {
    let fixture = BevyTapeFixture::new("bevy-tape-drop-pad");
    // Index 1 holds non-neutral pad 0x08 in the synthetic tape.
    let drop_args = ["--drop-pad-at", "1"];

    // 1. Host exits 0 claiming pass while recording dropped_pad_at: 1.
    let mut with_drop_patch = Map::new();
    with_drop_patch.insert("dropped_pad_at".to_owned(), json!(1));
    let (host_with_field, _) = fixture.write_host(
        "forged-drop-field",
        &HostBehavior {
            report_patch: Some(with_drop_patch),
            ..HostBehavior::default()
        },
    );
    let (out1, dir1) = fixture.run_bevy("out-forged-drop-field", &host_with_field, &drop_args, &[]);
    assert_failed_evidence_receipt(&out1, &dir1, "forged-drop-with-field");

    // 2. Host exits 0 claiming pass while silently omitting dropped_pad_at.
    let (host_omitted, _) = fixture.write_host("forged-drop-omit", &HostBehavior::default());
    let (out2, dir2) = fixture.run_bevy("out-forged-drop-omit", &host_omitted, &drop_args, &[]);
    assert_failed_evidence_receipt(&out2, &dir2, "forged-drop-omitting-field");

    // 3. Genuine drop-pad failure exits 1, fails receipt, and retains request + native.json.
    let mut fail_patch = Map::new();
    fail_patch.insert("result".to_owned(), json!("fail"));
    fail_patch.insert("error".to_owned(), json!("pad mismatch at frame 2"));
    fail_patch.insert("dropped_pad_at".to_owned(), json!(1));
    let (host_fail, _) = fixture.write_host(
        "genuine-drop-fail",
        &HostBehavior {
            report_patch: Some(fail_patch),
            skip_snapshot: true,
            exit_code: 1,
            ..HostBehavior::default()
        },
    );
    let (out3, dir3) = fixture.run_bevy("out-genuine-drop-fail", &host_fail, &drop_args, &[]);
    assert_eq!(
        out3.status.code(),
        Some(1),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&out3.stdout),
        String::from_utf8_lossy(&out3.stderr),
    );
    let receipt3 = read_receipt(&dir3);
    assert_eq!(receipt3["backend"], json!("bevy"));
    assert_eq!(receipt3["pass"], json!(false));
    assert!(receipt3["evidence_errors"].is_array());
    assert!(dir3.join("request.json").is_file());
    assert!(dir3.join("native/native.json").is_file());
    assert_lock_released(&fixture.lock_file);
}

#[test]
fn mid_run_input_mutations_invalidate_passing_host() {
    let fixture = BevyTapeFixture::new("bevy-tape-input-drift");
    let manifest_path = fixture.pack.join("manifest.json");
    let empty_args: &[&str] = &[];
    let cp_args = ["--checkpoints", fixture.checkpoints_file.to_str().unwrap()];

    for (name, target, args) in [
        ("mutated-tape", fixture.tape.clone(), empty_args),
        ("mutated-pack-manifest", manifest_path, empty_args),
        (
            "mutated-checkpoint-save",
            fixture.cp0_save.clone(),
            cp_args.as_slice(),
        ),
    ] {
        let original = fs::read(&target).expect("snapshot input before mutation");
        let (host, _) = fixture.write_host(
            name,
            &HostBehavior {
                mutate_paths: vec![target.clone()],
                ..HostBehavior::default()
            },
        );
        let (output, out) = fixture.run_bevy(&format!("out-{name}"), &host, args, &[]);
        fs::write(&target, original).expect("restore mutated input");

        assert_eq!(
            output.status.code(),
            Some(1),
            "case={name}: expected exit 1\nstdout={}\nstderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
        let receipt = read_receipt(&out);
        assert_eq!(receipt["backend"], json!("bevy"), "case={name}");
        assert_eq!(receipt["pass"], json!(false), "case={name}");
        assert!(receipt["evidence_errors"].is_array(), "case={name}");
        assert_lock_released(&fixture.lock_file);
    }
    fixture.assert_no_decoys_invoked();
}
