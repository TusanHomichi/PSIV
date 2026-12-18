#![cfg(unix)]
//! Synthetic no-Cargo, no-Python, no-CLI-bridge tests for `psiv-native-verify
//! certify`'s direct `psiv_oracle::host_binary` integration (`#887`).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use psiv_native_verify::certification::{HEAVY_LOCK_HELD_ENV, ORACLE_HOST_ENV};
use psiv_oracle::host_binary::{DEFAULT_BINARY_REL, NO_REBUILD_ENV, source_fingerprint};
use serde_json::Value;

use crate::cli::{
    BIN, setup_checkout_with_version, setup_fake_gate, setup_fake_godot, write_executable,
};

#[path = "../support/oracle_tools.rs"]
mod oracle_tools;
use oracle_tools::{
    assert_no_forbidden_tools, guarded_path, install_forbidden_tool_traps,
    populate_synthetic_host_sources,
};

fn install_synthetic_host_binary(
    repo_root: &Path,
    build_id: &str,
    probe_log: &Path,
    dump_log: &Path,
) -> PathBuf {
    let binary = repo_root.join(DEFAULT_BINARY_REL);
    write_executable(
        &binary,
        &format!(
            "#!/bin/sh\n\
             set -eu\n\
             if [ \"${{1:-}}\" = '--build-id' ]; then\n\
               printf 'probe\\n' >> '{probe}'\n\
               printf '%s\\n' '{build_id}'\n\
               exit 0\n\
             fi\n\
             printf '%s\\n' \"$*\" >> '{dump}'\n\
             out_dir=''\n\
             frames=''\n\
             while [ \"$#\" -gt 0 ]; do\n\
               case \"$1\" in\n\
                 --dump-frames-dir) out_dir=\"$2\"; shift 2 ;;\n\
                 --dump-frames) frames=\"$2\"; shift 2 ;;\n\
                 *) shift ;;\n\
               esac\n\
             done\n\
             mkdir -p \"$out_dir\"\n\
             old_ifs=\"$IFS\"; IFS=','\n\
             for f in $frames; do\n\
               printf 'synthetic-frame-%s' \"$f\" > \"$out_dir/frame_${{f}}.png\"\n\
             done\n\
             IFS=\"$old_ifs\"\n",
            probe = probe_log.display(),
            dump = dump_log.display(),
            build_id = build_id,
        ),
    );
    binary
}

fn install_fake_gcc(trap_bin: &Path, cc_log: &Path, dump_log: &Path, exit_code: i32) {
    let body = if exit_code == 0 {
        format!(
            "#!/bin/sh\n\
             set -eu\n\
             printf '%s\\n' \"$*\" >> '{cc_log}'\n\
             build_id='unknown'\n\
             out=''\n\
             while [ \"$#\" -gt 0 ]; do\n\
               case \"$1\" in\n\
                 -DPSIV_ORACLE_BUILD_ID=*)\n\
                   build_id=${{1#-DPSIV_ORACLE_BUILD_ID=}}\n\
                   build_id=${{build_id#\\\"}}\n\
                   build_id=${{build_id%\\\"}}\n\
                   ;;\n\
                 -o)\n\
                   shift\n\
                   out=$1\n\
                   ;;\n\
               esac\n\
               shift\n\
             done\n\
             cat > \"$out\" <<EOF\n\
#!/bin/sh\n\
set -eu\n\
if [ \"\\${{1:-}}\" = '--build-id' ]; then\n\
  printf '%s\\\\n' '$build_id'\n\
  exit 0\n\
fi\n\
printf '%s\\\\n' \"\\$*\" >> '{dump_log}'\n\
out_dir=''\n\
frames=''\n\
while [ \"\\$#\" -gt 0 ]; do\n\
  case \"\\$1\" in\n\
    --dump-frames-dir) out_dir=\"\\$2\"; shift 2 ;;\n\
    --dump-frames) frames=\"\\$2\"; shift 2 ;;\n\
    *) shift ;;\n\
  esac\n\
done\n\
mkdir -p \"\\$out_dir\"\n\
old_ifs=\"\\$IFS\"; IFS=','\n\
for f in \\$frames; do\n\
  printf 'rebuilt-frame-%s' \"\\$f\" > \"\\$out_dir/frame_\\${{f}}.png\"\n\
done\n\
IFS=\"\\$old_ifs\"\n\
EOF\n\
             chmod +x \"$out\"\n",
            cc_log = cc_log.display(),
            dump_log = dump_log.display(),
        )
    } else {
        format!(
            "#!/bin/sh\n\
             printf '%s\\n' \"$*\" >> '{cc_log}'\n\
             echo 'synthetic gcc failure' >&2\n\
             exit {exit_code}\n",
            cc_log = cc_log.display(),
        )
    };
    write_executable(&trap_bin.join("gcc"), &body);
}

#[test]
fn certify_default_auto_path_ensures_lazily_and_reuses_verified_host_without_python_or_cargo() {
    let checkout = setup_checkout_with_version("certify-oracle-auto-reuse");
    let host_dir = populate_synthetic_host_sources(&checkout.source);
    let expected_fp = source_fingerprint(&host_dir).expect("source fingerprint");

    let gate_log = checkout.dir.join("gate.log");
    let lock_file = checkout.dir.join("heavy.lock");
    let probe_log = checkout.dir.join("host-probes.log");
    let dump_log = checkout.dir.join("host-dumps.log");
    let receipt = checkout.dir.join("receipt-auto");

    let (trap_bin, trap_log) = install_forbidden_tool_traps(&checkout.dir);
    let cc_log = checkout.dir.join("cc.log");
    install_fake_gcc(&trap_bin, &cc_log, &dump_log, 1);

    let fake_gate = setup_fake_gate(&checkout.dir, 2, &gate_log, &lock_file);
    let fake_godot = setup_fake_godot(
        &checkout.dir,
        "fake-godot",
        "4.7.1.stable.official.synthetic",
    );
    install_synthetic_host_binary(
        &checkout.source,
        expected_fp.as_str(),
        &probe_log,
        &dump_log,
    );

    // Two distinct missing recipe-backed pairs must share one verified HostBinary.
    let output = Command::new(BIN)
        .args([
            "certify",
            "--backend",
            "godot",
            "--no-build",
            "--quiet",
            "--only",
            "meeting-rika",
            "anger-tower-barrier",
            "--display",
            ":71,:72",
            "--root",
            checkout.source.to_str().unwrap(),
            "--receipt-dir",
            receipt.to_str().unwrap(),
            "--gate-bin",
            fake_gate.to_str().unwrap(),
        ])
        .env("PATH", guarded_path(&trap_bin))
        .env("PSIV_GODOT", &fake_godot)
        .env_remove(ORACLE_HOST_ENV)
        .env_remove(NO_REBUILD_ENV)
        .env_remove(HEAVY_LOCK_HELD_ENV)
        .stdin(Stdio::null())
        .output()
        .expect("run certify default auto path");

    assert_eq!(
        output.status.code(),
        Some(1),
        "stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_no_forbidden_tools(&trap_log);
    assert!(
        !cc_log.exists(),
        "fresh host binary must not invoke compiler"
    );

    let probes: Vec<String> = fs::read_to_string(&probe_log)
        .expect("read probe log")
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(
        probes.len(),
        1,
        "host --build-id must be verified once and reused across missing frames: {probes:?}"
    );

    let dumps: Vec<String> = fs::read_to_string(&dump_log)
        .expect("read dump log")
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(dumps.len(), 2, "expected 2 frame dumps: {dumps:?}");
    assert!(dumps[0].contains("oracle/tapes/28_meeting_rika_retail_probe.tape"));
    assert!(dumps[0].contains("--dump-frames 7250"));
    assert!(dumps[0].contains("--ram-patch 7200:FFFFECA8:8007"));
    assert!(dumps[1].contains("oracle/tapes/37_anger_tower_barrier.tape"));
    assert!(dumps[1].contains("--dump-frames 7384"));

    let receipt_json: Value =
        serde_json::from_str(&fs::read_to_string(receipt.join("certify.json")).unwrap()).unwrap();
    for pair in receipt_json["pairs"].as_array().unwrap() {
        let err = pair["error"].as_str().unwrap();
        assert!(err.contains("!= certified"), "{err}");
    }
}

#[test]
fn certify_default_auto_path_rebuilds_missing_host_without_python_or_cargo() {
    let checkout = setup_checkout_with_version("certify-oracle-rebuild");
    let host_dir = populate_synthetic_host_sources(&checkout.source);
    let expected_fp = source_fingerprint(&host_dir).expect("source fingerprint");

    let gate_log = checkout.dir.join("gate.log");
    let lock_file = checkout.dir.join("heavy.lock");
    let cc_log = checkout.dir.join("cc.log");
    let dump_log = checkout.dir.join("host-dumps.log");
    let receipt = checkout.dir.join("receipt-rebuild");

    let (trap_bin, trap_log) = install_forbidden_tool_traps(&checkout.dir);
    install_fake_gcc(&trap_bin, &cc_log, &dump_log, 0);

    let fake_gate = setup_fake_gate(&checkout.dir, 1, &gate_log, &lock_file);
    let fake_godot = setup_fake_godot(
        &checkout.dir,
        "fake-godot",
        "4.7.1.stable.official.synthetic",
    );

    let output = Command::new(BIN)
        .args([
            "certify",
            "--backend",
            "godot",
            "--no-build",
            "--quiet",
            "--only",
            "meeting-rika",
            "--display",
            ":73",
            "--root",
            checkout.source.to_str().unwrap(),
            "--receipt-dir",
            receipt.to_str().unwrap(),
            "--gate-bin",
            fake_gate.to_str().unwrap(),
        ])
        .env("PATH", guarded_path(&trap_bin))
        .env("PSIV_GODOT", &fake_godot)
        .env_remove(ORACLE_HOST_ENV)
        .env_remove(NO_REBUILD_ENV)
        .env_remove(HEAVY_LOCK_HELD_ENV)
        .stdin(Stdio::null())
        .output()
        .expect("run certify rebuild path");

    assert_eq!(output.status.code(), Some(1));
    assert_no_forbidden_tools(&trap_log);

    let cc_calls: Vec<String> = fs::read_to_string(&cc_log)
        .expect("read cc log")
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(
        cc_calls.len(),
        1,
        "expected one compiler call: {cc_calls:?}"
    );
    assert!(cc_calls[0].contains(&format!("-DPSIV_ORACLE_BUILD_ID=\"{expected_fp}\"")));
    assert!(checkout.source.join(DEFAULT_BINARY_REL).is_file());

    let dump_text = fs::read_to_string(&dump_log).expect("read rebuilt host dump log");
    assert!(dump_text.contains("--dump-frames 7250"));
}

#[test]
fn certify_no_regen_and_present_frame_never_touch_psiv_oracle() {
    let checkout = setup_checkout_with_version("certify-oracle-lazy");
    let gate_log = checkout.dir.join("gate.log");
    let lock_file = checkout.dir.join("heavy.lock");
    let (trap_bin, trap_log) = install_forbidden_tool_traps(&checkout.dir);
    let cc_log = checkout.dir.join("cc.log");
    let dump_log = checkout.dir.join("host-dumps.log");
    install_fake_gcc(&trap_bin, &cc_log, &dump_log, 1);

    let fake_gate = setup_fake_gate(&checkout.dir, 1, &gate_log, &lock_file);
    let fake_godot = setup_fake_godot(
        &checkout.dir,
        "fake-godot",
        "4.7.1.stable.official.synthetic",
    );

    // 1. --no-oracle-regen with missing oracle/host and missing frame refuses regen
    // without touching psiv-oracle.
    let receipt_no_regen = checkout.dir.join("receipt-no-regen");
    let no_regen_out = Command::new(BIN)
        .args([
            "certify",
            "--backend",
            "godot",
            "--no-build",
            "--no-oracle-regen",
            "--quiet",
            "--only",
            "meeting-rika",
            "--display",
            ":74",
            "--root",
            checkout.source.to_str().unwrap(),
            "--receipt-dir",
            receipt_no_regen.to_str().unwrap(),
            "--gate-bin",
            fake_gate.to_str().unwrap(),
        ])
        .env("PATH", guarded_path(&trap_bin))
        .env("PSIV_GODOT", &fake_godot)
        .env_remove(ORACLE_HOST_ENV)
        .env_remove(NO_REBUILD_ENV)
        .env_remove(HEAVY_LOCK_HELD_ENV)
        .stdin(Stdio::null())
        .output()
        .expect("run certify --no-oracle-regen");
    assert_eq!(no_regen_out.status.code(), Some(1));
    assert_no_forbidden_tools(&trap_log);
    assert!(!cc_log.exists());
    let json_no_regen: Value =
        serde_json::from_str(&fs::read_to_string(receipt_no_regen.join("certify.json")).unwrap())
            .unwrap();
    let err = json_no_regen["pairs"][0]["error"].as_str().unwrap();
    assert!(err.contains("oracle regeneration disabled"), "{err}");

    // 2. Default Auto mode when the oracle frame already exists on disk never
    // calls psiv-oracle ensure, even with oracle/host absent.
    let pair = crate::pair_named("meeting-rika");
    let existing_frame = checkout.source.join(pair.oracle_frame);
    fs::create_dir_all(existing_frame.parent().unwrap()).expect("mkdir oracle frame dir");
    fs::write(&existing_frame, b"preexisting-bytes").expect("write existing frame");

    let receipt_present = checkout.dir.join("receipt-present");
    let present_out = Command::new(BIN)
        .args([
            "certify",
            "--backend",
            "godot",
            "--no-build",
            "--quiet",
            "--only",
            "meeting-rika",
            "--display",
            ":75",
            "--root",
            checkout.source.to_str().unwrap(),
            "--receipt-dir",
            receipt_present.to_str().unwrap(),
            "--gate-bin",
            fake_gate.to_str().unwrap(),
        ])
        .env("PATH", guarded_path(&trap_bin))
        .env("PSIV_GODOT", &fake_godot)
        .env_remove(ORACLE_HOST_ENV)
        .env_remove(NO_REBUILD_ENV)
        .env_remove(HEAVY_LOCK_HELD_ENV)
        .stdin(Stdio::null())
        .output()
        .expect("run certify with existing frame");
    assert_eq!(present_out.status.code(), Some(1));
    assert_no_forbidden_tools(&trap_log);
    assert!(!cc_log.exists());
    let json_present: Value =
        serde_json::from_str(&fs::read_to_string(receipt_present.join("certify.json")).unwrap())
            .unwrap();
    let present_err = json_present["pairs"][0]["error"].as_str().unwrap();
    assert!(
        present_err.contains("!= certified"),
        "existing frame should be hashed directly without touching psiv-oracle: {present_err}"
    );
}

#[test]
fn certify_deliberate_failing_controls_and_explicit_override_precedence() {
    let checkout = setup_checkout_with_version("certify-oracle-controls");
    let gate_log = checkout.dir.join("gate.log");
    let lock_file = checkout.dir.join("heavy.lock");
    let (trap_bin, trap_log) = install_forbidden_tool_traps(&checkout.dir);
    let cc_log = checkout.dir.join("cc.log");
    let dump_log = checkout.dir.join("host-dumps.log");
    let fake_gate = setup_fake_gate(&checkout.dir, 1, &gate_log, &lock_file);
    let fake_godot = setup_fake_godot(
        &checkout.dir,
        "fake-godot",
        "4.7.1.stable.official.synthetic",
    );

    // Control 1: Missing oracle/host directory fails cleanly without invoking Python/Cargo.
    let receipt_no_host_dir = checkout.dir.join("receipt-no-host-dir");
    let out_missing = Command::new(BIN)
        .args([
            "certify",
            "--backend",
            "godot",
            "--no-build",
            "--quiet",
            "--only",
            "meeting-rika",
            "--display",
            ":76",
            "--root",
            checkout.source.to_str().unwrap(),
            "--receipt-dir",
            receipt_no_host_dir.to_str().unwrap(),
            "--gate-bin",
            fake_gate.to_str().unwrap(),
        ])
        .env("PATH", guarded_path(&trap_bin))
        .env("PSIV_GODOT", &fake_godot)
        .env_remove(ORACLE_HOST_ENV)
        .env_remove(NO_REBUILD_ENV)
        .env_remove(HEAVY_LOCK_HELD_ENV)
        .stdin(Stdio::null())
        .output()
        .expect("run certify missing host dir");
    assert_eq!(out_missing.status.code(), Some(1));
    assert_no_forbidden_tools(&trap_log);
    let missing_json: Value = serde_json::from_str(
        &fs::read_to_string(receipt_no_host_dir.join("certify.json")).unwrap(),
    )
    .unwrap();
    let missing_err = missing_json["pairs"][0]["error"].as_str().unwrap();
    assert!(
        missing_err.contains("oracle/host"),
        "expected missing host dir error: {missing_err}"
    );

    // Control 2: Explicit --oracle-host override works even when oracle/host is
    // missing and PSIV_ORACLE_NO_REBUILD=1.
    let override_log = checkout.dir.join("override.log");
    let override_host = checkout.dir.join("bin/override-oracle");
    write_executable(
        &override_host,
        &format!(
            "#!/bin/sh\n\
             set -eu\n\
             printf '%s\\n' \"$*\" >> '{}'\n\
             out_dir=''\n\
             while [ \"$#\" -gt 0 ]; do\n\
               if [ \"$1\" = '--dump-frames-dir' ]; then out_dir=\"$2\"; shift 2; else shift; fi\n\
             done\n\
             mkdir -p \"$out_dir\"\n\
             printf 'override-bytes' > \"$out_dir/frame_7250.png\"\n",
            override_log.display()
        ),
    );
    let receipt_override = checkout.dir.join("receipt-override");
    let out_override = Command::new(BIN)
        .args([
            "certify",
            "--backend",
            "godot",
            "--no-build",
            "--quiet",
            "--only",
            "meeting-rika",
            "--oracle-host",
            override_host.to_str().unwrap(),
            "--display",
            ":77",
            "--root",
            checkout.source.to_str().unwrap(),
            "--receipt-dir",
            receipt_override.to_str().unwrap(),
            "--gate-bin",
            fake_gate.to_str().unwrap(),
        ])
        .env("PATH", guarded_path(&trap_bin))
        .env("PSIV_GODOT", &fake_godot)
        .env(NO_REBUILD_ENV, "1")
        .env_remove(ORACLE_HOST_ENV)
        .env_remove(HEAVY_LOCK_HELD_ENV)
        .stdin(Stdio::null())
        .output()
        .expect("run certify --oracle-host override");
    assert_eq!(out_override.status.code(), Some(1));
    assert_no_forbidden_tools(&trap_log);
    assert!(
        fs::read_to_string(&override_log)
            .expect("override log")
            .contains("--dump-frames 7250")
    );
    // Clean up the synthetic frame written by the override host before Controls 3 & 4.
    let pair = crate::pair_named("meeting-rika");
    let _ = fs::remove_file(checkout.source.join(pair.oracle_frame));

    // Control 3: Stale/missing host refused when PSIV_ORACLE_NO_REBUILD=1 (no compile).
    let host_dir = populate_synthetic_host_sources(&checkout.source);
    let expected_fp = source_fingerprint(&host_dir).expect("fingerprint");
    install_fake_gcc(&trap_bin, &cc_log, &dump_log, 0);
    let receipt_refused = checkout.dir.join("receipt-no-rebuild");
    let out_refused = Command::new(BIN)
        .args([
            "certify",
            "--backend",
            "godot",
            "--no-build",
            "--quiet",
            "--only",
            "meeting-rika",
            "--display",
            ":78",
            "--root",
            checkout.source.to_str().unwrap(),
            "--receipt-dir",
            receipt_refused.to_str().unwrap(),
            "--gate-bin",
            fake_gate.to_str().unwrap(),
        ])
        .env("PATH", guarded_path(&trap_bin))
        .env("PSIV_GODOT", &fake_godot)
        .env(NO_REBUILD_ENV, "1")
        .env_remove(ORACLE_HOST_ENV)
        .env_remove(HEAVY_LOCK_HELD_ENV)
        .stdin(Stdio::null())
        .output()
        .expect("run certify no-rebuild refusal");
    assert_eq!(out_refused.status.code(), Some(1));
    assert_no_forbidden_tools(&trap_log);
    assert!(
        !cc_log.exists(),
        "PSIV_ORACLE_NO_REBUILD=1 must never invoke compiler"
    );
    assert!(!checkout.source.join(DEFAULT_BINARY_REL).exists());
    let refused_json: Value =
        serde_json::from_str(&fs::read_to_string(receipt_refused.join("certify.json")).unwrap())
            .unwrap();
    let refused_err = refused_json["pairs"][0]["error"].as_str().unwrap();
    assert!(
        refused_err.contains(expected_fp.as_str())
            && refused_err.contains("PSIV_ORACLE_NO_REBUILD"),
        "expected stale host refusal with fingerprint: {refused_err}"
    );

    // Control 4: Failing compiler fails cleanly and leaves no host binary installed.
    install_fake_gcc(&trap_bin, &cc_log, &dump_log, 1);
    let receipt_compile_fail = checkout.dir.join("receipt-compile-fail");
    let out_compile_fail = Command::new(BIN)
        .args([
            "certify",
            "--backend",
            "godot",
            "--no-build",
            "--quiet",
            "--only",
            "meeting-rika",
            "--display",
            ":79",
            "--root",
            checkout.source.to_str().unwrap(),
            "--receipt-dir",
            receipt_compile_fail.to_str().unwrap(),
            "--gate-bin",
            fake_gate.to_str().unwrap(),
        ])
        .env("PATH", guarded_path(&trap_bin))
        .env("PSIV_GODOT", &fake_godot)
        .env_remove(NO_REBUILD_ENV)
        .env_remove(ORACLE_HOST_ENV)
        .env_remove(HEAVY_LOCK_HELD_ENV)
        .stdin(Stdio::null())
        .output()
        .expect("run certify failing compiler");
    assert_eq!(out_compile_fail.status.code(), Some(1));
    assert_no_forbidden_tools(&trap_log);
    assert!(cc_log.exists(), "compiler should have been invoked");
    assert!(!checkout.source.join(DEFAULT_BINARY_REL).exists());
    let fail_json: Value = serde_json::from_str(
        &fs::read_to_string(receipt_compile_fail.join("certify.json")).unwrap(),
    )
    .unwrap();
    let fail_err = fail_json["pairs"][0]["error"].as_str().unwrap();
    assert!(
        fail_err.contains("synthetic gcc failure") || fail_err.contains("failed"),
        "expected compiler failure diagnostic: {fail_err}"
    );
}
