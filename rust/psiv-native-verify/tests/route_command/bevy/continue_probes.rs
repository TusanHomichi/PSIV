//! End-to-end CLI tests for `psiv-native-verify route --backend bevy --continue-probes`
//! (`#887`): fresh zero-frame host invocations through one real gate without
//! Godot/Xvfb/library, prefix filtering, mismatch/cutter failures, planted
//! `continue-summary.json`, mid-run source mutations, and host/pack swaps
//! across probes.

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use psiv_data::tape_replay::{ReplayResult, TapeReplayReport, TapeReplayRequest, TapeStartKind};
use psiv_native_verify::sha256;
use psiv_native_verify::tape::evidence::pack_manifest_sha256;
use psiv_native_verify::tape::evidence::sha256_file;
use psiv_runtime::tape::fnv1a64;
use serde_json::{Value, json};

use crate::signal_helpers::sh_single_quote;
use crate::{read_json, write_executable};

use super::fake_host::HostBehavior;
use super::{
    BevyRouteHarness, assert_bevy_tape_receipt, assert_no_godot_only_fields,
    assert_strict_host_isolation, read_host_invocation_log,
};

fn assert_continue_summary_no_godot_fields(summary: &Value, context: &str) {
    assert_no_godot_only_fields(summary, context);
    if let Some(probes) = summary.get("probes").and_then(Value::as_array) {
        for (idx, probe) in probes.iter().enumerate() {
            assert_no_godot_only_fields(probe, &format!("{context} probes[{idx}]"));
        }
    }
}

fn write_swapping_campaign_wrapper(
    dir: &Path,
    name: &str,
    delegate: &Path,
    target: &Path,
    alt: &Path,
    orig: &Path,
    executable_target: bool,
) -> PathBuf {
    let wrapper = dir.join(format!("bin/swap-campaign-{name}"));
    let tmp = target.with_extension("probe-swap");
    let chmod_line = if executable_target {
        format!("chmod 0755 {}\n", sh_single_quote(&tmp.to_string_lossy()))
    } else {
        String::new()
    };
    let script = format!(
        "#!/bin/sh\n\
         set -eu\n\
         dir=\"${{3%/*}}\"\n\
         chapter=\"${{dir##*/}}\"\n\
         case \"$chapter\" in\n\
           01-holt)\n\
             cp {alt} {tmp}\n\
             {chmod_line}\
             mv {tmp} {target}\n\
             ;;\n\
           02-rune-dorin)\n\
             cp {orig} {tmp}\n\
             {chmod_line}\
             mv {tmp} {target}\n\
             ;;\n\
         esac\n\
         exec {delegate} \"$@\"\n",
        alt = sh_single_quote(&alt.to_string_lossy()),
        orig = sh_single_quote(&orig.to_string_lossy()),
        tmp = sh_single_quote(&tmp.to_string_lossy()),
        target = sh_single_quote(&target.to_string_lossy()),
        delegate = sh_single_quote(&delegate.to_string_lossy()),
    );
    write_executable(&wrapper, &script);
    wrapper
}

#[test]
fn continue_probes_run_fresh_zero_frame_hosts_under_one_gate_without_godot_or_library() {
    let harness = BevyRouteHarness::new("bevy-route-continue-pass");
    let inv_log = harness.fixture.checkout.dir.join("bevy-invocations.jsonl");
    let (host, _) = harness.write_host(
        "continue-ok",
        &HostBehavior {
            invocation_log: Some(inv_log.clone()),
            ..HostBehavior::default()
        },
    );
    let campaign_str = harness.fixture.campaign_bin.to_str().unwrap();

    let (res, out) = harness.run_route(
        "out-continue",
        &host,
        &["--continue-probes", "--campaign-bin", campaign_str],
        &[
            ("PSIV_AUTOSTART", "must-be-stripped"),
            ("PSIV_SETTINGS", "/tmp/forbidden-settings.json"),
            ("PSIV_GODOT", "/tmp/wrong-godot"),
            ("DISPLAY", ":99"),
            ("WAYLAND_DISPLAY", "wayland-0"),
        ],
    );
    let stdout = String::from_utf8_lossy(&res.stdout);
    let stderr = String::from_utf8_lossy(&res.stderr);
    assert_eq!(
        res.status.code(),
        Some(0),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );

    // One outer gate admission for all 3 fresh zero-frame host invocations.
    harness.assert_gate_handoffs(1);
    harness.assert_no_godot_or_xvfb_or_library();
    assert!(!out.join("run-root").exists());

    // Campaign cutter invoked 3 times for zero-pad probe tapes.
    let cut_log = fs::read_to_string(&harness.fixture.campaign_log).expect("read campaign log");
    let cut_lines: Vec<&str> = cut_log.lines().collect();
    assert_eq!(cut_lines.len(), 3, "cut_log={cut_log}");
    for line in &cut_lines {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        assert_eq!(tokens[0], "save-probe-tape");
        assert_eq!(tokens[3], "0", "zero-frame probe tape expected");
    }

    let summary = read_json(&out.join("continue-summary.json"));
    assert_eq!(summary["backend"], json!("bevy"));
    assert_eq!(summary["pass"], json!(true));
    assert_eq!(summary["one_host"], json!(true));
    assert_eq!(summary["one_pack"], json!(true));
    assert_eq!(summary["identity_stable"], json!(true));
    assert_continue_summary_no_godot_fields(&summary, "healthy continue-summary.json");

    let expected_chapters: &[(&str, &[u8])] = &[
        ("00-academy", b"save-0"),
        ("01-holt", b"save-1"),
        ("02-rune-dorin", b"save-2"),
    ];
    let probes = summary["probes"]
        .as_array()
        .expect("continue-summary probes array");
    assert_eq!(probes.len(), expected_chapters.len());
    let names: Vec<&str> = probes
        .iter()
        .map(|item| item["chapter"].as_str().expect("probe chapter label"))
        .collect();
    assert_eq!(names, vec!["00-academy", "01-holt", "02-rune-dorin"]);
    for (item, &(label, bytes)) in probes.iter().zip(expected_chapters) {
        assert_eq!(item["pass"], json!(true), "{label}");
        assert_eq!(item["source_unchanged"], json!(true), "{label}");
        assert_eq!(item["save_sha256"], json!(sha256(bytes)), "{label}");
        assert_eq!(item["snapshot_sha256"], item["save_sha256"], "{label}");
        assert_eq!(item["host_sha256"], summary["host_sha256"], "{label}");
        assert_eq!(item["pack_sha256"], summary["pack_sha256"], "{label}");
        assert!(
            item["receipt"]
                .as_str()
                .is_some_and(|p| p.ends_with(&format!("continue/{label}/native/receipt.json"))),
            "{label}: item={item}"
        );
    }

    // Host invoked 3 times in 3 distinct fresh processes with strict isolation.
    let invocations = read_host_invocation_log(&inv_log);
    assert_eq!(invocations.len(), 3, "expected 3 fresh host invocations");
    let unique_pids: BTreeSet<u32> = invocations.iter().map(|rec| rec.pid).collect();
    assert_eq!(
        unique_pids.len(),
        3,
        "each CONTINUE probe must run in its own fresh host process: {invocations:?}"
    );
    let pack_manifest = fs::read(harness.fixture.pack.join("manifest.json")).unwrap();

    for (rec, &(label, bytes)) in invocations.iter().zip(expected_chapters) {
        let probe_native = out.join(format!("continue/{label}/native"));
        assert!(!probe_native.join("run-root").exists(), "{label}");
        assert_strict_host_isolation(
            rec,
            &probe_native.join("request.json"),
            &probe_native.join("native"),
            &probe_native.join("saves"),
            &pack_manifest,
        );
        assert_bevy_tape_receipt(&probe_native.join("receipt.json"), true, label);

        let request: TapeReplayRequest =
            serde_json::from_str(&fs::read_to_string(probe_native.join("request.json")).unwrap())
                .expect("decode probe request.json");
        let chapter_save = harness.fixture.run_dir.join(label).join("slot_1.sram");
        assert_eq!(
            fs::canonicalize(request.from_save.as_ref().expect("probe from_save")).unwrap(),
            fs::canonicalize(&chapter_save).unwrap()
        );
        assert_eq!(
            fs::canonicalize(request.expect_save.as_ref().expect("probe expect_save")).unwrap(),
            fs::canonicalize(&chapter_save).unwrap()
        );
        assert_eq!(request.stop_at, None);
        assert!(request.checkpoints.is_empty());
        assert!(request.observations.is_empty());

        let report: TapeReplayReport = serde_json::from_str(
            &fs::read_to_string(probe_native.join("native/native.json")).unwrap(),
        )
        .expect("decode probe native.json");
        assert_eq!(report.result, ReplayResult::Pass);
        assert_eq!(report.start_kind, Some(TapeStartKind::Save));
        assert_eq!(report.frames_declared, Some(0));
        assert_eq!(report.frames_consumed, Some(0));
        assert_eq!(report.first_pad, None);
        assert_eq!(report.last_pad, None);
        assert_eq!(
            report.source_fnv_hex.as_deref(),
            Some(format!("{:016x}", fnv1a64(bytes)).as_str())
        );
        assert_eq!(report.source_hash_verified_before_copy, Some(true));
        assert!(report.source_copied);

        assert_eq!(
            fs::read(probe_native.join("native/slot_1.snapshot.sram")).unwrap(),
            bytes
        );
        assert_eq!(
            fs::read(probe_native.join("saves/slot_1.sram")).unwrap(),
            bytes
        );
    }

    // Prefix filtering with --until-chapter probes only the selected prefix.
    let (res_prefix, out_prefix) = harness.run_route(
        "out-continue-prefix",
        &host,
        &[
            "--continue-probes",
            "--until-chapter",
            "holt",
            "--campaign-bin",
            campaign_str,
        ],
        &[],
    );
    assert_eq!(
        res_prefix.status.code(),
        Some(0),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&res_prefix.stdout),
        String::from_utf8_lossy(&res_prefix.stderr)
    );
    let prefix_summary = read_json(&out_prefix.join("continue-summary.json"));
    assert_eq!(prefix_summary["backend"], json!("bevy"));
    assert_eq!(prefix_summary["pass"], json!(true));
    assert_eq!(prefix_summary["one_host"], json!(true));
    assert_eq!(prefix_summary["one_pack"], json!(true));
    let prefix_names: Vec<&str> = prefix_summary["probes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["chapter"].as_str().unwrap())
        .collect();
    assert_eq!(prefix_names, vec!["00-academy", "01-holt"]);
    assert!(!out_prefix.join("continue/02-rune-dorin").exists());
    harness.assert_gate_handoffs(2);
}

#[test]
fn continue_probes_reject_mismatch_despite_host_pass_and_cutter_failure() {
    let harness = BevyRouteHarness::new("bevy-route-continue-fail");
    let campaign_str = harness.fixture.campaign_bin.to_str().unwrap();

    // 1. One chapter writes a mismatched snapshot while host still exits 0 claiming pass.
    let (mismatch_host, _) = harness.write_host(
        "continue-mismatch",
        &HostBehavior {
            fail_from_save_substring: Some("01-holt".to_owned()),
            ..HostBehavior::default()
        },
    );
    let (res_mis, out_mis) = harness.run_route(
        "out-continue-mismatch",
        &mismatch_host,
        &["--continue-probes", "--campaign-bin", campaign_str],
        &[],
    );
    assert_eq!(res_mis.status.code(), Some(1));
    assert_bevy_tape_receipt(
        &out_mis.join("continue/00-academy/native/receipt.json"),
        true,
        "continue mismatch probe 0",
    );
    assert_bevy_tape_receipt(
        &out_mis.join("continue/01-holt/native/receipt.json"),
        false,
        "continue mismatch probe 1",
    );
    assert_bevy_tape_receipt(
        &out_mis.join("continue/02-rune-dorin/native/receipt.json"),
        true,
        "continue mismatch probe 2",
    );
    let mis_summary = read_json(&out_mis.join("continue-summary.json"));
    assert_eq!(mis_summary["backend"], json!("bevy"));
    assert_eq!(mis_summary["pass"], json!(false));
    assert_continue_summary_no_godot_fields(&mis_summary, "continue mismatch summary");
    let flags: Vec<bool> = mis_summary["probes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["pass"].as_bool().unwrap())
        .collect();
    assert_eq!(flags, vec![true, false, true]);

    // 2. Non-zero campaign cutter exit fails continue-summary.json.
    let (ok_host, _) = harness.write_host("continue-cut-fail", &HostBehavior::default());
    let (res_cut, out_cut) = harness.run_route(
        "out-continue-cut-fail",
        &ok_host,
        &["--continue-probes", "--campaign-bin", campaign_str],
        &[
            ("FAKE_CAMPAIGN_EXIT_CODE", "1"),
            ("FAKE_CAMPAIGN_STDERR", "no save"),
        ],
    );
    assert_eq!(res_cut.status.code(), Some(1));
    let cut_summary = read_json(&out_cut.join("continue-summary.json"));
    assert_eq!(cut_summary["backend"], json!("bevy"));
    assert_eq!(cut_summary["pass"], json!(false));
    assert_eq!(cut_summary["probes"][0]["pass"], json!(false));
    assert_continue_summary_no_godot_fields(&cut_summary, "cutter fail summary");

    harness.assert_gate_handoffs(2);
    harness.assert_no_godot_or_xvfb_or_library();
}

#[test]
fn continue_probes_reject_planted_continue_summary_and_mid_run_source_mutations() {
    let harness = BevyRouteHarness::new("bevy-route-continue-controls");
    let campaign_str = harness.fixture.campaign_bin.to_str().unwrap();
    let planted_payload = serde_json::to_vec_pretty(&json!({
        "backend": "bevy",
        "pass": true,
        "one_host": true,
        "one_pack": true,
        "probes": [],
    }))
    .expect("encode planted continue-summary.json");

    // 1. Passing host (exit 0) plants <out>/continue-summary.json.
    let out_plant_zero = harness.fixture.checkout.dir.join("out-plant-cont-zero");
    let (plant_zero_host, _) = harness.write_host(
        "plant-cont-zero",
        &HostBehavior {
            write_files: vec![(
                out_plant_zero.join("continue-summary.json"),
                planted_payload.clone(),
            )],
            ..HostBehavior::default()
        },
    );
    let (res_pz, out_pz) = harness.run_route(
        "out-plant-cont-zero",
        &plant_zero_host,
        &["--continue-probes", "--campaign-bin", campaign_str],
        &[],
    );
    assert_eq!(
        res_pz.status.code(),
        Some(1),
        "planted continue-summary with exit 0 must fail\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&res_pz.stdout),
        String::from_utf8_lossy(&res_pz.stderr)
    );
    let sum_pz = read_json(&out_pz.join("continue-summary.json"));
    assert_eq!(sum_pz["backend"], json!("bevy"));
    assert_eq!(sum_pz["pass"], json!(false));
    assert!(
        sum_pz["evidence_errors"].to_string().contains("summary"),
        "expected planted summary error in {sum_pz}"
    );
    assert_eq!(
        read_json(&out_pz.join("untrusted-0/continue-summary.json"))["pass"],
        json!(true)
    );
    assert_continue_summary_no_godot_fields(&sum_pz, "planted continue-summary (exit 0)");

    // 2. Failing host (exit 1) plants a passing <out>/continue-summary.json.
    let out_plant_fail = harness.fixture.checkout.dir.join("out-plant-cont-fail");
    let (plant_fail_host, _) = harness.write_host(
        "plant-cont-fail",
        &HostBehavior {
            skip_report: true,
            skip_snapshot: true,
            write_files: vec![(
                out_plant_fail.join("continue-summary.json"),
                planted_payload,
            )],
            exit_code: 1,
            ..HostBehavior::default()
        },
    );
    let (res_pf, out_pf) = harness.run_route(
        "out-plant-cont-fail",
        &plant_fail_host,
        &["--continue-probes", "--campaign-bin", campaign_str],
        &[],
    );
    assert_eq!(res_pf.status.code(), Some(1));
    let sum_pf = read_json(&out_pf.join("continue-summary.json"));
    assert_eq!(sum_pf["backend"], json!("bevy"));
    assert_eq!(sum_pf["pass"], json!(false));
    assert!(
        sum_pf["evidence_errors"].to_string().contains("summary"),
        "expected planted summary error in {sum_pf}"
    );
    assert_eq!(
        read_json(&out_pf.join("untrusted-0/continue-summary.json"))["pass"],
        json!(true)
    );
    assert_continue_summary_no_godot_fields(&sum_pf, "planted continue-summary (exit 1)");

    // 3. Mid-run report.json mutation (all 3 individual probes still pass locally).
    let report_path = harness.fixture.run_dir.join("report.json");
    let orig_report = fs::read(&report_path).expect("snapshot report.json");
    let (mut_report_host, _) = harness.write_host(
        "cont-mut-report",
        &HostBehavior {
            write_files: vec![(report_path.clone(), b"{}".to_vec())],
            ..HostBehavior::default()
        },
    );
    let (res_mr, out_mr) = harness.run_route(
        "out-cont-mut-report",
        &mut_report_host,
        &["--continue-probes", "--campaign-bin", campaign_str],
        &[],
    );
    fs::write(&report_path, &orig_report).expect("restore report.json");
    assert_eq!(res_mr.status.code(), Some(1));
    let sum_mr = read_json(&out_mr.join("continue-summary.json"));
    assert_eq!(sum_mr["backend"], json!("bevy"));
    assert_eq!(sum_mr["pass"], json!(false));
    assert_eq!(sum_mr["identity_stable"], json!(false));
    assert_continue_summary_no_godot_fields(&sum_mr, "mutated report continue-summary");

    // 4. Mid-run chapter-save mutation during probe 0 fails probe 0 and summary.
    let save0_path = harness.fixture.run_dir.join("00-academy/slot_1.sram");
    let orig_save0 = fs::read(&save0_path).expect("snapshot 00-academy save");
    let (mut_save_host, _) = harness.write_host(
        "cont-mut-save",
        &HostBehavior {
            mutate_paths: vec![save0_path.clone()],
            ..HostBehavior::default()
        },
    );
    let (res_ms, out_ms) = harness.run_route(
        "out-cont-mut-save",
        &mut_save_host,
        &["--continue-probes", "--campaign-bin", campaign_str],
        &[],
    );
    fs::write(&save0_path, &orig_save0).expect("restore 00-academy save");
    assert_eq!(res_ms.status.code(), Some(1));
    assert_bevy_tape_receipt(
        &out_ms.join("continue/00-academy/native/receipt.json"),
        false,
        "mutated source save probe 0",
    );
    let sum_ms = read_json(&out_ms.join("continue-summary.json"));
    assert_eq!(sum_ms["backend"], json!("bevy"));
    assert_eq!(sum_ms["pass"], json!(false));
    assert_eq!(sum_ms["probes"][0]["pass"], json!(false));
    assert_eq!(sum_ms["probes"][0]["source_unchanged"], json!(false));
    assert_continue_summary_no_godot_fields(&sum_ms, "mutated save continue-summary");

    harness.assert_gate_handoffs(4);
    harness.assert_no_godot_or_xvfb_or_library();
}

#[test]
fn continue_probes_reject_host_and_pack_swaps_across_probes() {
    // 1. Host swap: probe 1 runs an alternate Bevy host executable; probes 0 and 2 run original.
    {
        let harness = BevyRouteHarness::new("bevy-route-swap-host");
        let (host, _) = harness.write_host("swap-host", &HostBehavior::default());
        let orig_host_copy = harness.fixture.checkout.dir.join("orig-host.copy");
        let alt_host_copy = harness.fixture.checkout.dir.join("alt-host.copy");
        let mut alt_bytes = fs::read(&host).expect("read original fake host");
        fs::write(&orig_host_copy, &alt_bytes).expect("write original host backup");
        alt_bytes.extend_from_slice(b"\n# alt-bevy-host\n");
        fs::write(&alt_host_copy, &alt_bytes).expect("write alternate host backup");
        fs::set_permissions(&orig_host_copy, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&alt_host_copy, fs::Permissions::from_mode(0o755)).unwrap();

        let orig_sha = sha256_file(&orig_host_copy).unwrap();
        let alt_sha = sha256_file(&alt_host_copy).unwrap();
        assert_ne!(orig_sha, alt_sha);

        let swap_campaign = write_swapping_campaign_wrapper(
            &harness.fixture.checkout.dir,
            "host",
            &harness.fixture.campaign_bin,
            &host,
            &alt_host_copy,
            &orig_host_copy,
            true,
        );
        let (res, out) = harness.run_route(
            "out-swap-host",
            &host,
            &[
                "--continue-probes",
                "--campaign-bin",
                swap_campaign.to_str().unwrap(),
            ],
            &[],
        );
        assert_eq!(
            res.status.code(),
            Some(1),
            "host swap across probes must fail\nstdout={}\nstderr={}",
            String::from_utf8_lossy(&res.stdout),
            String::from_utf8_lossy(&res.stderr)
        );
        harness.assert_gate_handoffs(1);
        harness.assert_no_godot_or_xvfb_or_library();

        let summary = read_json(&out.join("continue-summary.json"));
        assert_eq!(summary["backend"], json!("bevy"));
        assert_eq!(summary["pass"], json!(false));
        assert_eq!(summary["one_host"], json!(false));
        assert_eq!(summary["one_pack"], json!(true));
        assert_eq!(summary["identity_stable"], json!(false));
        assert_eq!(summary["probes"][0]["pass"], json!(true));
        assert_eq!(summary["probes"][1]["pass"], json!(false));
        assert_continue_summary_no_godot_fields(&summary, "host swap continue-summary");

        // All three probes passed locally; only the cross-probe one_host invariant rejects them.
        for (label, expected_host_sha) in [
            ("00-academy", orig_sha.as_str()),
            ("01-holt", alt_sha.as_str()),
            ("02-rune-dorin", orig_sha.as_str()),
        ] {
            let receipt = assert_bevy_tape_receipt(
                &out.join(format!("continue/{label}/native/receipt.json")),
                true,
                label,
            );
            assert_eq!(
                receipt["identity_before"]["host"]["sha256"],
                json!(expected_host_sha),
                "{label}"
            );
            assert_eq!(
                receipt["identity_after"]["host"]["sha256"],
                json!(expected_host_sha),
                "{label}"
            );
        }
        assert_eq!(sha256_file(&host).unwrap(), orig_sha);
    }

    // 2. Pack swap: probe 1 reads an alternate pack manifest; probes 0 and 2 read original.
    {
        let harness = BevyRouteHarness::new("bevy-route-swap-pack");
        let (host, _) = harness.write_host("swap-pack", &HostBehavior::default());
        let manifest = harness.fixture.pack.join("manifest.json");
        let orig_manifest = harness.fixture.checkout.dir.join("orig-manifest.json");
        let alt_manifest = harness.fixture.checkout.dir.join("alt-manifest.json");
        fs::copy(&manifest, &orig_manifest).expect("backup original manifest");
        fs::write(&alt_manifest, b"{\"pack\":\"alternate-probe-pack\"}\n")
            .expect("write alternate manifest");

        let orig_pack_sha = pack_manifest_sha256(&harness.fixture.pack).unwrap();
        let alt_pack_sha = sha256_file(&alt_manifest).unwrap();
        assert_ne!(orig_pack_sha, alt_pack_sha);

        let swap_campaign = write_swapping_campaign_wrapper(
            &harness.fixture.checkout.dir,
            "pack",
            &harness.fixture.campaign_bin,
            &manifest,
            &alt_manifest,
            &orig_manifest,
            false,
        );
        let (res, out) = harness.run_route(
            "out-swap-pack",
            &host,
            &[
                "--continue-probes",
                "--campaign-bin",
                swap_campaign.to_str().unwrap(),
            ],
            &[],
        );
        assert_eq!(
            res.status.code(),
            Some(1),
            "pack swap across probes must fail\nstdout={}\nstderr={}",
            String::from_utf8_lossy(&res.stdout),
            String::from_utf8_lossy(&res.stderr)
        );
        harness.assert_gate_handoffs(1);
        harness.assert_no_godot_or_xvfb_or_library();

        let summary = read_json(&out.join("continue-summary.json"));
        assert_eq!(summary["backend"], json!("bevy"));
        assert_eq!(summary["pass"], json!(false));
        assert_eq!(summary["one_host"], json!(true));
        assert_eq!(summary["one_pack"], json!(false));
        assert_eq!(summary["identity_stable"], json!(false));
        assert_eq!(summary["probes"][0]["pass"], json!(true));
        assert_eq!(summary["probes"][1]["pass"], json!(false));
        assert_continue_summary_no_godot_fields(&summary, "pack swap continue-summary");

        // All three probes passed locally; only the cross-probe one_pack invariant rejects them.
        for (label, expected_pack_sha) in [
            ("00-academy", orig_pack_sha.as_str()),
            ("01-holt", alt_pack_sha.as_str()),
            ("02-rune-dorin", orig_pack_sha.as_str()),
        ] {
            let receipt = assert_bevy_tape_receipt(
                &out.join(format!("continue/{label}/native/receipt.json")),
                true,
                label,
            );
            assert_eq!(
                receipt["identity_before"]["pack_manifest_sha256"],
                json!(expected_pack_sha),
                "{label}"
            );
            assert_eq!(
                receipt["identity_after"]["pack_manifest_sha256"],
                json!(expected_pack_sha),
                "{label}"
            );
        }
        assert_eq!(
            pack_manifest_sha256(&harness.fixture.pack).unwrap(),
            orig_pack_sha
        );
    }
}

fn check_campaign_swap(name: &str) {
    let harness = BevyRouteHarness::new("bevy-route-campaign-swap");
    let (host, _) = harness.write_host("probe", &HostBehavior::default());
    let fx = &harness.fixture;
    let input = fx.run_dir.join(name);
    let original = fx.checkout.dir.join("campaign-original");
    let alternate = fx.checkout.dir.join("campaign-alternate");
    fs::copy(&input, &original).unwrap();
    // Alter only a byte outside the selected save, during the middle probe.
    let mut changed = fs::read(&input).unwrap();
    changed.push(b'\n');
    fs::write(&alternate, changed).unwrap();
    let cutter = write_swapping_campaign_wrapper(
        &fx.checkout.dir,
        "campaign",
        &fx.campaign_bin,
        &input,
        &alternate,
        &original,
        false,
    );
    let (result, out) = harness.run_route(
        "campaign-mutation",
        &host,
        &[
            "--continue-probes",
            "--campaign-bin",
            cutter.to_str().unwrap(),
        ],
        &[],
    );
    assert_eq!(fs::read(input).unwrap(), fs::read(original).unwrap());
    assert_eq!(
        result.status.code(),
        Some(1),
        "transient source change must fail: {name}"
    );
    let summary = read_json(&out.join("continue-summary.json"));
    assert_eq!(summary["pass"], false);
    assert_eq!(summary["identity_stable"], false);
    assert_eq!(summary["probes"][1]["pass"], false);
    assert!(summary["evidence_errors"].to_string().contains("campaign"));
}

#[test]
fn route_evidence_rejects_transient_report_changes() {
    check_campaign_swap("report.json");
}

#[test]
fn route_evidence_rejects_transient_tape_changes() {
    check_campaign_swap("run.tape");
}

fn check_foreign_summary(probes: bool) {
    let harness = BevyRouteHarness::new("bevy-route-other-summary");
    let fx = &harness.fixture;
    let campaign = fx.campaign_bin.to_str().unwrap();
    let (name, other, args) = if probes {
        (
            "continue-summary.json",
            "summary.json",
            vec!["--continue-probes", "--campaign-bin", campaign],
        )
    } else {
        ("summary.json", "continue-summary.json", Vec::new())
    };
    let (host, _) = harness.write_host(
        "forger",
        &HostBehavior {
            write_files: vec![(
                fx.checkout.dir.join("out-foreign").join(other),
                br#"{"pass":true}"#.to_vec(),
            )],
            ..HostBehavior::default()
        },
    );
    let (result, out) = harness.run_route("out-foreign", &host, &args, &[]);
    assert_eq!(result.status.code(), Some(1), "host planted {other}");
    assert!(!out.join(other).try_exists().unwrap());
    assert_eq!(
        read_json(&out.join("untrusted-0").join(other))["pass"],
        true
    );
    let summary = read_json(&out.join(name));
    assert_eq!(summary["pass"], false);
    assert!(summary["evidence_errors"].to_string().contains("summary"));
}

#[test]
fn route_evidence_rejects_cross_mode_forgeries_from_probes() {
    check_foreign_summary(true);
}

#[test]
fn route_evidence_rejects_cross_mode_forgeries_from_replay() {
    check_foreign_summary(false);
}
