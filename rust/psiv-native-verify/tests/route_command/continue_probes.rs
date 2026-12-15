//! End-to-end CLI tests for `psiv-native-verify route --continue-probes`,
//! porting `ContinueProbes` from `tests/test_verify_native_route.py` (`#887`).

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use psiv_native_verify::route::fnv1a64;
use psiv_native_verify::run_root::sha256_file;
use psiv_native_verify::sha256;
use psiv_native_verify::tape::evidence::pack_manifest_sha256;
use serde_json::json;

use crate::run_root_common::sorted_names;
use crate::signal_helpers::assert_lock_released;
use crate::{RouteFixture, read_json};

/// Maps `ContinueProbes::test_every_chapter_save_must_load_and_reencode_identically`,
/// `test_every_probe_snapshots_the_one_run_root_library`, and
/// `test_every_probe_reads_the_one_pinned_pack`.
#[test]
fn continue_probes_reencode_every_chapter_with_one_pinned_library_and_pack() {
    let fixture = RouteFixture::new("route-continue-pass");
    let inv_log = fixture.checkout.dir.join("godot-inv.log");
    let (res, out) = fixture.run_route(
        "out-continue",
        &[
            "--continue-probes",
            "--campaign-bin",
            fixture.campaign_bin.to_str().unwrap(),
        ],
        &[("FAKE_GODOT_INVOCATION_LOG", inv_log.display().to_string())],
    );
    let stdout = String::from_utf8_lossy(&res.stdout);
    let stderr = String::from_utf8_lossy(&res.stderr);
    assert_eq!(
        res.status.code(),
        Some(0),
        "stdout={stdout}\nstderr={stderr}"
    );
    assert!(
        stdout.contains(
            "native route: CONTINUE probes PASS; 3/3 chapter saves load and re-encode identically;"
        ),
        "stdout={stdout}"
    );

    // Outer heavy lock taken exactly once for the whole --continue-probes run.
    let gate_log = fs::read_to_string(&fixture.gate_log).unwrap();
    let lock_run_lines: Vec<&str> = gate_log
        .lines()
        .filter(|line| line.starts_with("lock run "))
        .collect();
    assert_eq!(lock_run_lines.len(), 1, "gate_log={gate_log}");
    assert!(
        lock_run_lines[0].contains("lock run --class godot --slots 1 --"),
        "gate_log={gate_log}"
    );
    assert_lock_released(&fixture.lock_file);

    // Cutter invoked 3 times with `save-probe-tape <save> <probe.tape> 0`.
    let cut_log = fs::read_to_string(&fixture.campaign_log).unwrap();
    let cut_lines: Vec<&str> = cut_log.lines().collect();
    assert_eq!(cut_lines.len(), 3, "cut_log={cut_log}");
    for line in &cut_lines {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        assert_eq!(tokens[0], "save-probe-tape");
        assert_eq!(tokens[3], "0", "zero-pad probe: load only");
    }

    let summary = read_json(&out.join("continue-summary.json"));
    assert_eq!(summary["version"], json!(1));
    assert_eq!(summary["pass"], json!(true));
    assert_eq!(summary["one_library"], json!(true));
    assert_eq!(summary["one_pack"], json!(true));
    let expected_lib = sha256_file(&fixture.checkout.library).unwrap();
    let expected_pack = pack_manifest_sha256(&fixture.pack).unwrap();
    assert_eq!(summary["library_sha256"], json!(expected_lib));
    assert_eq!(summary["pack_sha256"], json!(expected_pack));

    let expected_saves: &[(&str, &[u8])] = &[
        ("00-academy", b"save-0"),
        ("01-holt", b"save-1"),
        ("02-rune-dorin", b"save-2"),
    ];
    let chapters = summary["chapters"].as_array().unwrap();
    let names: Vec<&str> = chapters
        .iter()
        .map(|item| item["chapter"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["00-academy", "01-holt", "02-rune-dorin"]);
    for (item, &(label, bytes)) in chapters.iter().zip(expected_saves) {
        assert_eq!(item["pass"], json!(true), "{label}");
        assert_eq!(item["source_unchanged"], json!(true), "{label}");
        assert_eq!(item["library_sha256"], json!(expected_lib), "{label}");
        assert_eq!(item["pack_sha256"], json!(expected_pack), "{label}");
        assert_eq!(item["save_sha256"], json!(sha256(bytes)), "{label}");
        assert_eq!(item["save_sha256"], item["snapshot_sha256"], "{label}");
    }

    // Outer run-root released cleanly leaving only run-root.json.
    assert_eq!(sorted_names(&out.join("run-root")), vec!["run-root.json"]);

    // Each probe's own receipt pinned the outer run-root's library and pack
    // and recorded valid zero-frame save-start driver evidence.
    for &(label, bytes) in expected_saves {
        let probe_dir = out.join(format!("continue/{label}/native"));
        assert_eq!(
            sorted_names(&probe_dir.join("run-root")),
            vec!["run-root.json"],
            "{label}"
        );
        let probe_receipt = read_json(&probe_dir.join("receipt.json"));
        assert_eq!(probe_receipt["pass"], json!(true), "{label}");
        assert_eq!(
            probe_receipt["mapped_library_matches_preflight"],
            json!(true),
            "{label}"
        );
        assert!(probe_receipt.get("evidence_errors").is_none(), "{label}");
        assert_eq!(
            probe_receipt["run_root"]["library_source"],
            json!(
                out.join("run-root/rust/target/debug/libpsiv_godot.so")
                    .display()
                    .to_string()
            )
        );
        assert_eq!(
            probe_receipt["pack"],
            json!(out.join("run-root/runtime-pack").display().to_string())
        );
        let native = &probe_receipt["native_report"];
        assert_eq!(native["start_kind"], json!("save"), "{label}");
        assert_eq!(native["frames_declared"], json!("0"), "{label}");
        assert_eq!(native["frames_consumed"], json!(0), "{label}");
        assert_eq!(native["post_stop_session_frames"], json!(0), "{label}");
        assert_eq!(
            native["source_fnv_hex"],
            json!(format!("{:016x}", fnv1a64(bytes))),
            "{label}"
        );
        assert_eq!(native["snapshot_bytes"], json!(bytes.len()), "{label}");
        assert_eq!(
            native["source_hash_verified_before_copy"],
            json!(true),
            "{label}"
        );
        assert_eq!(native["source_copied"], json!(true), "{label}");
    }
}

/// Maps `ContinueProbes::test_the_library_flag_reaches_the_probe_run_root` plus
/// `--until-chapter` prefix support with `--continue-probes`.
#[test]
fn library_override_and_until_chapter_reach_continue_probes() {
    let fixture = RouteFixture::new("route-continue-lib-override");
    let custom_lib = fixture.checkout.dir.join("alt-libpsiv_godot.so");
    // Append a trailing overlay after the ELF image so Linux executes the
    // `/bin/sh` copy unchanged while producing a distinct SHA-256.
    let mut alt_bytes = fs::read(&fixture.checkout.library).unwrap();
    alt_bytes.extend_from_slice(b"ALT-LIB-OVERLAY");
    fs::write(&custom_lib, &alt_bytes).unwrap();
    fs::set_permissions(&custom_lib, fs::Permissions::from_mode(0o755)).unwrap();
    let alt_sha = sha256_file(&custom_lib).unwrap();
    assert_ne!(alt_sha, sha256_file(&fixture.checkout.library).unwrap());

    let (res, out) = fixture.run_route(
        "out-alt-lib",
        &[
            "--continue-probes",
            "--until-chapter",
            "holt",
            "--campaign-bin",
            fixture.campaign_bin.to_str().unwrap(),
            "--library",
            custom_lib.to_str().unwrap(),
        ],
        &[],
    );
    assert_eq!(
        res.status.code(),
        Some(0),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&res.stdout),
        String::from_utf8_lossy(&res.stderr)
    );
    let summary = read_json(&out.join("continue-summary.json"));
    assert_eq!(summary["pass"], json!(true));
    assert_eq!(summary["library_sha256"], json!(alt_sha));
    assert_eq!(
        summary["run_root"]["library_source"],
        json!(fs::canonicalize(&custom_lib).unwrap().display().to_string())
    );
    let names: Vec<&str> = summary["chapters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["chapter"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["00-academy", "01-holt"]);
    assert_lock_released(&fixture.lock_file);
}

/// Maps `ContinueProbes::test_one_save_that_does_not_reencode_fails_the_run`.
#[test]
fn one_save_that_does_not_reencode_fails_continue_probes() {
    let fixture = RouteFixture::new("route-continue-one-fail");
    let (res, out) = fixture.run_route(
        "out-one-fail",
        &[
            "--continue-probes",
            "--campaign-bin",
            fixture.campaign_bin.to_str().unwrap(),
        ],
        &[("FAKE_FAIL_CHAPTER", "01-holt".to_owned())],
    );
    assert_eq!(res.status.code(), Some(1));
    assert_lock_released(&fixture.lock_file);
    let summary = read_json(&out.join("continue-summary.json"));
    assert_eq!(summary["pass"], json!(false));
    let flags: Vec<bool> = summary["chapters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["pass"].as_bool().unwrap())
        .collect();
    assert_eq!(flags, vec![true, false, true]);
}

/// Maps `ContinueProbes::test_a_probe_that_touched_its_source_save_fails`.
#[test]
fn probe_that_touched_its_source_save_fails() {
    let fixture = RouteFixture::new("route-continue-touch-source");
    let (res, out) = fixture.run_route(
        "out-touch",
        &[
            "--continue-probes",
            "--campaign-bin",
            fixture.campaign_bin.to_str().unwrap(),
        ],
        &[("FAKE_TOUCH_SOURCE_SAVE", "1".to_owned())],
    );
    assert_eq!(res.status.code(), Some(1));
    assert_lock_released(&fixture.lock_file);
    let summary = read_json(&out.join("continue-summary.json"));
    assert_eq!(summary["pass"], json!(false));
    assert_eq!(summary["chapters"][0]["source_unchanged"], json!(false));
}

/// Maps `ContinueProbes::test_a_missing_binary_is_refused_and_a_failed_cutter_is_reported`.
#[test]
fn missing_campaign_bin_is_refused_and_failed_cutter_is_reported() {
    let fixture = RouteFixture::new("route-continue-cutter-fail");

    // 1. Missing --campaign-bin refused before taking lock or creating out.
    let absent = fixture.checkout.dir.join("absent-psiv-campaign");
    let (res, out_absent) = fixture.run_route(
        "out-absent",
        &[
            "--continue-probes",
            "--campaign-bin",
            absent.to_str().unwrap(),
        ],
        &[],
    );
    assert_eq!(res.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&res.stdout).contains("REFUSED"));
    assert!(!out_absent.exists());
    assert!(!fixture.gate_log.exists());

    // 2. Non-zero cutter exit reported in continue-summary.json.
    let (res_cut, out_cut) = fixture.run_route(
        "out-cut-fail",
        &[
            "--continue-probes",
            "--campaign-bin",
            fixture.campaign_bin.to_str().unwrap(),
        ],
        &[
            ("FAKE_CAMPAIGN_EXIT_CODE", "1".to_owned()),
            ("FAKE_CAMPAIGN_STDERR", "no save".to_owned()),
        ],
    );
    assert_eq!(res_cut.status.code(), Some(1));
    assert_lock_released(&fixture.lock_file);
    let summary = read_json(&out_cut.join("continue-summary.json"));
    assert_eq!(summary["pass"], json!(false));
    assert_eq!(summary["chapters"][0]["error"], json!("no save"));
    assert_eq!(summary["chapters"][0]["pass"], json!(false));
}

fn logged_field(inv_log: &Path, key: &str) -> Vec<String> {
    let prefix = format!("{key}=");
    fs::read_to_string(inv_log)
        .expect("read invocation log")
        .lines()
        .map(|line| {
            line.split('|')
                .find_map(|part| part.strip_prefix(&prefix))
                .unwrap_or_else(|| panic!("missing {prefix} in {line:?}"))
                .to_owned()
        })
        .collect()
}

/// The second chapter uses different bytes. All three probes must still
/// pass locally, so only the cross-chapter provenance check can reject them.
fn verify_replaced_input(
    fixture: &RouteFixture,
    kind: &str,
    original: &Path,
    alternate: &Path,
) -> serde_json::Value {
    let library = sha256_file(&fixture.checkout.library).unwrap();
    let pack = pack_manifest_sha256(&fixture.pack).unwrap();
    let alt = sha256_file(alternate).unwrap();
    assert_ne!(sha256_file(original).unwrap(), alt);
    let inv_log = fixture.checkout.dir.join("godot-substitution.log");
    let (res, out) = fixture.run_route(
        "out-substitution",
        &[
            "--continue-probes",
            "--campaign-bin",
            fixture.campaign_bin.to_str().unwrap(),
        ],
        &[
            ("FAKE_GODOT_INVOCATION_LOG", inv_log.display().to_string()),
            ("FAKE_CAMPAIGN_SWAP", kind.to_owned()),
            ("FAKE_CAMPAIGN_SWAP_ALT", alternate.display().to_string()),
            ("FAKE_CAMPAIGN_SWAP_RESTORE", original.display().to_string()),
        ],
    );
    let stdout = String::from_utf8_lossy(&res.stdout);
    let stderr = String::from_utf8_lossy(&res.stderr);
    assert_eq!(
        res.status.code(),
        Some(1),
        "stdout={stdout}\nstderr={stderr}"
    );
    assert!(
        stdout.contains(
            "native route: CONTINUE probes FAIL; 3/3 chapter saves load and re-encode identically;"
        ),
        "stdout={stdout}"
    );
    assert_lock_released(&fixture.lock_file);

    let summary = read_json(&out.join("continue-summary.json"));
    assert_eq!(summary["pass"], false);
    assert_eq!(summary["one_library"], kind != "library");
    assert_eq!(summary["one_pack"], kind != "pack");
    assert_eq!(summary["library_sha256"], library);
    assert_eq!(summary["pack_sha256"], pack);
    let chapters = summary["chapters"].as_array().unwrap();
    assert_eq!(chapters.len(), 3);
    for chapter in chapters {
        assert_eq!(chapter["pass"], true);
        assert_eq!(chapter["source_unchanged"], true);
    }
    // Check exactly what each process opened, independently of the summary.
    for (field, log_key, original) in [
        ("library", "lib_sha", library.as_str()),
        ("pack", "pack_sha", pack.as_str()),
    ] {
        let middle = if kind == field {
            alt.as_str()
        } else {
            original
        };
        let expected = [original, middle, original];
        assert_eq!(logged_field(&inv_log, log_key), expected);
        let key = format!("{field}_sha256");
        for (chapter, hash) in chapters.iter().zip(expected) {
            assert_eq!(chapter[&key], hash);
        }
    }

    assert_eq!(sha256_file(&fixture.checkout.library).unwrap(), library);
    assert_eq!(pack_manifest_sha256(&fixture.pack).unwrap(), pack);
    assert_eq!(sorted_names(&out.join("run-root")), vec!["run-root.json"]);
    let probe = read_json(&out.join("continue/01-holt/native/receipt.json"));
    assert_eq!(probe["pass"], true);
    assert_eq!(probe["run_root"][format!("{kind}_sha256")], alt);
    probe
}

#[test]
fn negative_control_probe_using_different_actual_extension_fails_cli() {
    let fixture = RouteFixture::new("route-continue-diff-lib-cli");
    let alternate = fixture.checkout.dir.join("alt-libpsiv_godot.so");
    let mut bytes = fs::read(&fixture.checkout.library).unwrap();
    bytes.extend_from_slice(b"ALT-PROBE-LIB-OVERLAY");
    fs::write(&alternate, &bytes).unwrap();
    fs::set_permissions(&alternate, fs::Permissions::from_mode(0o755)).unwrap();
    let probe = verify_replaced_input(&fixture, "library", &fixture.checkout.library, &alternate);
    let hash = sha256(&bytes);
    assert_eq!(probe["mapped_library_matches_preflight"], true);
    assert_eq!(probe["code_identity_before"]["extension"]["sha256"], hash);
    assert_eq!(probe["code_identity_after"]["extension"]["sha256"], hash);
}

#[test]
fn negative_control_probe_using_different_actual_pack_fails_cli() {
    let fixture = RouteFixture::new("route-continue-diff-pack-cli");
    let alternate = fixture.checkout.dir.join("alt-manifest.json");
    let bytes = b"{\"pack\":\"different-probe-pack\"}\n";
    fs::write(&alternate, bytes).unwrap();
    let probe = verify_replaced_input(
        &fixture,
        "pack",
        &fixture.pack.join("manifest.json"),
        &alternate,
    );
    let hash = sha256(bytes);
    assert_eq!(probe["pack_manifest_sha256_before"], hash);
    assert_eq!(probe["pack_manifest_sha256"], hash);
}
