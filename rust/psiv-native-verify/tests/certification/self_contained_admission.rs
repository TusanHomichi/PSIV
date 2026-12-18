//! Hermetic zero-ROM CLI regressions for self-contained in-process `psiv-gate`
//! admission, relative `PSIV_GATE_BINARY` overrides, non-UTF-8 environment
//! survival, and symlink `certify.json` receipt refusal (`#887`).

use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::{Command, Stdio};

use psiv_native_verify::certification::GATE_BINARY_ENV;
use serde_json::Value;

use crate::cargo_artifacts::REPORT;
use crate::cli::{
    BIN, setup_checkout_with_version, setup_fake_gate, setup_fake_godot, write_executable,
};
use crate::run_root_common::Checkout;

fn host_path() -> OsString {
    std::env::var_os("PATH").unwrap_or_default()
}

fn prepend_path(dir: &Path) -> OsString {
    let mut path = dir.as_os_str().to_os_string();
    let existing = host_path();
    if !existing.is_empty() {
        path.push(":");
        path.push(existing);
    }
    path
}

fn isolated_command(
    program: &Path,
    checkout: &Checkout,
    godot: &Path,
    lock_file: &Path,
    path_env: &OsStr,
) -> Command {
    let mut cmd = Command::new(program);
    cmd.env_clear()
        .env("PATH", path_env)
        .env("HOME", &checkout.home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", checkout.home.join("gitconfig"))
        .env("GIT_CEILING_DIRECTORIES", &checkout.dir)
        .env("PSIV_GODOT", godot)
        .env("PSIV_HEAVY_LOCK", lock_file)
        .env("PSIV_SAVE_DIR", checkout.dir.join("isolated-saves"))
        .env("PSIV_SETTINGS", checkout.dir.join("isolated-settings.json"))
        .stdin(Stdio::null());
    cmd
}

fn assert_lock_released(path: &Path) {
    let file = File::options().read(true).write(true).open(path).unwrap();
    file.try_lock().expect("lock must be free on process exit");
    file.unlock().expect("release independent lock probe");
}

#[test]
fn cold_target_in_process_gate_ignores_path_decoy_with_native_verify_binary_set() {
    let checkout = setup_checkout_with_version("certify-cold-in-process");
    let root = fs::canonicalize(&checkout.source).unwrap();
    let lock_file = fs::canonicalize(&checkout.dir).unwrap().join("heavy.lock");
    let receipt = checkout.dir.join("receipt-cold");
    let decoy_log = checkout.dir.join("path-decoy.log");
    let oracle_marker = checkout.dir.join("oracle-lock.marker");

    let verifier = checkout.dir.join("isolated-bin/psiv-native-verify");
    crate::cargo_artifacts::copy_verifier(&verifier);
    assert!(!verifier.parent().unwrap().join("psiv-gate").exists());
    assert!(!root.join("rust/target/debug/psiv-gate").exists());
    assert!(!root.join("rust/target/psiv-gate/debug/psiv-gate").exists());

    let poison_path_dir = checkout.dir.join("poison-path");
    write_executable(
        &poison_path_dir.join("psiv-gate"),
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexit 99\n",
            decoy_log.display()
        ),
    );
    let poisoned_path = prepend_path(&poison_path_dir);

    let fake_godot = setup_fake_godot(
        &checkout.dir,
        "fake-godot",
        "4.7.1.stable.official.synthetic",
    );
    let fake_oracle = checkout.dir.join("bin/oracle-lock-probe");
    write_executable(
        &fake_oracle,
        &format!(
            "#!/bin/sh\nset -eu\n\
             printf 'HELD=%s CLASS=%s SLOTS=%s\\n' \
               \"${{PSIV_HEAVY_LOCK_HELD:-}}\" \
               \"${{PSIV_HEAVY_LOCK_CLASS:-}}\" \
               \"${{PSIV_HEAVY_LOCK_SLOTS:-}}\" > '{}'\n\
             exit 1\n",
            oracle_marker.display()
        ),
    );

    let out = isolated_command(
        &verifier,
        &checkout,
        &fake_godot,
        &lock_file,
        &poisoned_path,
    )
    .env("PSIV_NATIVE_VERIFY_BINARY", &verifier)
    .args([
        "certify",
        "--backend",
        "godot",
        "--no-build",
        "--only",
        "meeting-rika",
        "--oracle-host",
        fake_oracle.to_str().unwrap(),
        "--display",
        ":41",
        "--root",
        root.to_str().unwrap(),
        "--receipt-dir",
        receipt.to_str().unwrap(),
    ])
    .output()
    .expect("run isolated certify");

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(1),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        !decoy_log.exists(),
        "PATH psiv-gate decoy was unexpectedly invoked:\n{}",
        fs::read_to_string(&decoy_log).unwrap_or_default()
    );
    assert!(
        stdout.contains(&format!("holding godot {}", lock_file.display())),
        "{stdout}"
    );

    let marker = fs::read_to_string(&oracle_marker).expect("oracle lock marker");
    assert_eq!(
        marker.trim(),
        format!("HELD={} CLASS=godot SLOTS=1", lock_file.display())
    );

    let receipt_json: Value =
        serde_json::from_str(&fs::read_to_string(receipt.join("certify.json")).unwrap()).unwrap();
    assert_eq!(receipt_json["jobs"], 1);
    assert_eq!(receipt_json["launches"], 1);
    assert_eq!(receipt_json["pairs"][0]["pair"], "meeting-rika");
    assert_eq!(receipt_json["pairs"][0]["pass"], false);

    assert!(lock_file.exists(), "in-process gate must use isolated lock");
    assert_lock_released(&lock_file);
}

#[test]
fn linked_admission_rejects_excess_slots_before_build_and_hands_off_under_godot() {
    let checkout = setup_checkout_with_version("certify-linked-build");
    let root = checkout.source.canonicalize().unwrap();
    let lock = checkout.dir.canonicalize().unwrap().join("heavy.lock");
    let receipt = checkout.dir.join("receipt");
    let record = checkout.dir.join("admission.log");
    let godot = setup_fake_godot(&checkout.dir, "editor", "4.7.1.stable.official.synthetic");
    let cargo = checkout.dir.join("bin/cargo");
    let worker = checkout.dir.join("bin/built-verifier");
    let log = r#"printf '%s %s\n' "$PSIV_HEAVY_LOCK_CLASS" "$PSIV_HEAVY_LOCK_HELD" >> "$RECORD""#;
    write_executable(
        &cargo,
        &format!(
            "#!/bin/sh\nset -eu\n{log}\nln -s \"$WORKER\" rust/target/debug/psiv-native-verify\n{REPORT}"
        ),
    );
    write_executable(
        &worker,
        &format!(
            "#!/bin/sh\nset -eu\n{log}\ntest \"$PSIV_HEAVY_LOCK_SLOTS\" = 1\nexec \"$VERIFIER\" \"$@\"\n"
        ),
    );

    let run = |jobs| {
        isolated_command(Path::new(BIN), &checkout, &godot, &lock, &host_path())
            .env("RECORD", &record)
            .env("WORKER", &worker)
            .env("VERIFIER", BIN)
            .env("PSIV_GODOT_SLOTS", "1")
            .args([
                "certify",
                "--backend",
                "godot",
                "--only",
                "title",
                "--no-oracle-regen",
                "--display",
                ":41",
            ])
            .args(["--jobs", jobs, "--root"])
            .arg(&root)
            .arg("--cargo-bin")
            .arg(&cargo)
            .arg("--receipt-dir")
            .arg(&receipt)
            .output()
            .unwrap()
    };

    // Validate the request before capping it to the single selected launch.
    let refused = run("2");
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    assert!(String::from_utf8_lossy(&refused.stderr).contains("--jobs 2: the godot slot cap is 1"));
    assert!(!record.exists() && !receipt.exists() && !lock.exists());

    let accepted = run("1");
    // The synthetic checkout deliberately has no oracle PNG.
    assert_eq!(accepted.status.code(), Some(1), "{accepted:?}");
    assert_eq!(
        fs::read_to_string(record).unwrap(),
        format!("extension {0}\ngodot {0}\n", lock.display())
    );
    let report: Value =
        serde_json::from_slice(&fs::read(receipt.join("certify.json")).unwrap()).unwrap();
    assert_eq!(report["jobs"], 1);
    assert_eq!(report["pairs"][0]["pair"], "title");
    assert_eq!(report["pairs"][0]["pass"], false);
    assert_lock_released(&lock);
}

#[test]
fn successful_build_cannot_reuse_old_outputs_when_cargo_reports_other_paths() {
    let checkout = setup_checkout_with_version("certify-diverted-build");
    let root = checkout.source.canonicalize().unwrap();
    let lock = checkout.dir.join("heavy.lock");
    let godot = setup_fake_godot(&checkout.dir, "editor", "4.7.1.stable.official.synthetic");
    let cargo = checkout.dir.join("bin/cargo");
    let worker = root.join("rust/target/debug/psiv-native-verify");
    let ran = checkout.dir.join("stale-worker-ran");
    write_executable(&worker, "#!/bin/sh\n: > \"$RAN\"\n");
    assert!(checkout.library.is_file());

    for (name, report) in [
        ("silent", String::new()),
        (
            "other-worker",
            REPORT.replace("debug/psiv-native-verify", "other/psiv-native-verify"),
        ),
        (
            "other-library",
            REPORT.replace("debug/libpsiv_godot", "other/libpsiv_godot"),
        ),
        (
            "other-package",
            REPORT.replace("psiv-godot/Cargo.toml", "psiv-frame/Cargo.toml"),
        ),
        (
            "incomplete",
            REPORT.lines().take(4).collect::<Vec<_>>().join("\n"),
        ),
    ] {
        write_executable(&cargo, &format!("#!/bin/sh\nset -eu\n{report}\nexit 0\n"));
        let receipt = checkout.dir.join(name);
        let output = isolated_command(Path::new(BIN), &checkout, &godot, &lock, &host_path())
            .env("RAN", &ran)
            .args([
                "certify",
                "--backend",
                "godot",
                "--only",
                "title",
                "--no-oracle-regen",
                "--display",
                ":41",
            ])
            .arg("--root")
            .arg(&root)
            .arg("--cargo-bin")
            .arg(&cargo)
            .arg("--receipt-dir")
            .arg(&receipt)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{name}: {output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("Cargo"),
            "{name}: {output:?}"
        );
        assert!(!ran.exists() && !receipt.exists(), "{name}");
        assert_lock_released(&lock);
    }
}

#[test]
fn relative_gate_binary_override_resolves_against_cwd_and_invalid_overrides_refuse() {
    let checkout = setup_checkout_with_version("certify-rel-gate-override");
    let root = fs::canonicalize(&checkout.source).unwrap();
    let caller_cwd = checkout.dir.join("caller-cwd");
    fs::create_dir_all(&caller_cwd).unwrap();

    let gate_log = checkout.dir.join("gate.log");
    let external_lock = checkout.dir.join("external.lock");
    let in_process_lock = checkout.dir.join("must-not-use-in-process.lock");
    let receipt = checkout.dir.join("receipt-rel-gate");

    let _fake_gate = setup_fake_gate(&caller_cwd, 2, &gate_log, &external_lock);
    assert!(!root.join("bin/fake-psiv-gate").exists());

    let fake_godot = setup_fake_godot(
        &checkout.dir,
        "fake-godot",
        "4.7.1.stable.official.synthetic",
    );
    let path_env = host_path();

    let out = isolated_command(
        Path::new(BIN),
        &checkout,
        &fake_godot,
        &in_process_lock,
        &path_env,
    )
    .current_dir(&caller_cwd)
    .env(GATE_BINARY_ENV, "bin/fake-psiv-gate")
    .args([
        "certify",
        "--backend",
        "godot",
        "--no-build",
        "--no-oracle-regen",
        "--only",
        "title",
        "--display",
        ":41",
        "--root",
        root.to_str().unwrap(),
        "--receipt-dir",
        receipt.to_str().unwrap(),
    ])
    .output()
    .expect("run certify with relative PSIV_GATE_BINARY");

    assert_eq!(
        out.status.code(),
        Some(1),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(receipt.join("certify.json").is_file());
    let gate_calls = fs::read_to_string(&gate_log).expect("read fake gate log");
    assert!(gate_calls.contains("lock slots"), "{gate_calls}");
    assert!(
        gate_calls.contains("lock run --class godot --slots 1 -- "),
        "{gate_calls}"
    );
    assert!(
        !in_process_lock.exists(),
        "must not fall back to in-process lock"
    );

    let non_exec = caller_cwd.join("bin/non-exec-gate");
    fs::write(&non_exec, "#!/bin/sh\nexit 0\n").unwrap();
    let dir_gate = caller_cwd.join("bin/dir-gate");
    fs::create_dir_all(&dir_gate).unwrap();

    for (label, bad_value) in [
        ("empty", ""),
        ("blank", "   "),
        ("missing", "bin/missing-gate"),
        ("non-exec", "bin/non-exec-gate"),
        ("dir", "bin/dir-gate"),
    ] {
        let bad_receipt = checkout.dir.join(format!("receipt-invalid-{label}"));
        let out = isolated_command(
            Path::new(BIN),
            &checkout,
            &fake_godot,
            &in_process_lock,
            &path_env,
        )
        .current_dir(&caller_cwd)
        .env(GATE_BINARY_ENV, bad_value)
        .args([
            "certify",
            "--backend",
            "godot",
            "--no-build",
            "--no-oracle-regen",
            "--only",
            "title",
            "--display",
            ":41",
            "--root",
            root.to_str().unwrap(),
            "--receipt-dir",
            bad_receipt.to_str().unwrap(),
        ])
        .output()
        .expect("run certify with invalid PSIV_GATE_BINARY");

        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{label}: {stderr}");
        assert!(stderr.contains("certify: refused, "), "{label}: {stderr}");
        assert!(stderr.contains(GATE_BINARY_ENV), "{label}: {stderr}");
        assert!(
            !in_process_lock.exists(),
            "{label}: invalid override fell back to in-process lock"
        );
        assert!(
            !bad_receipt.join("certify.json").exists(),
            "{label}: invalid override wrote certify.json"
        );
    }
}

#[test]
fn unrelated_non_utf8_env_survives_and_non_utf8_psiv_override_refuses() {
    let checkout = setup_checkout_with_version("certify-non-utf8-env");
    let root = fs::canonicalize(&checkout.source).unwrap();
    let lock_file = fs::canonicalize(&checkout.dir).unwrap().join("heavy.lock");
    let receipt = checkout.dir.join("receipt-non-utf8");
    let fake_godot = setup_fake_godot(
        &checkout.dir,
        "fake-godot",
        "4.7.1.stable.official.synthetic",
    );
    let path_env = host_path();

    let out = isolated_command(
        Path::new(BIN),
        &checkout,
        &fake_godot,
        &lock_file,
        &path_env,
    )
    .env(
        "UNRELATED_NON_UTF8_VALUE",
        OsString::from_vec(vec![b'x', 0xff, 0xfe]),
    )
    .env(
        OsString::from_vec(b"UNRELATED_NON_UTF8_KEY_\xff".to_vec()),
        "1",
    )
    .args([
        "certify",
        "--backend",
        "godot",
        "--no-build",
        "--no-oracle-regen",
        "--only",
        "title",
        "--display",
        ":41",
        "--root",
        root.to_str().unwrap(),
        "--receipt-dir",
        receipt.to_str().unwrap(),
    ])
    .output()
    .expect("run certify with unrelated non-UTF-8 env");

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(1),
        "unrelated non-UTF-8 env must not panic or refuse\nstdout:\n{}\nstderr:\n{stderr}",
        String::from_utf8_lossy(&out.stdout),
    );
    assert!(!stderr.contains("panicked"), "{stderr}");
    assert!(receipt.join("certify.json").is_file());
    assert_lock_released(&lock_file);

    let refused_lock = checkout.dir.join("non-utf8-refused.lock");
    let refused = isolated_command(
        Path::new(BIN),
        &checkout,
        &fake_godot,
        &refused_lock,
        &path_env,
    )
    .env(
        GATE_BINARY_ENV,
        OsString::from_vec(vec![b'/', b'b', b'i', b'n', 0xff]),
    )
    .args([
        "certify",
        "--backend",
        "godot",
        "--no-build",
        "--no-oracle-regen",
        "--only",
        "title",
        "--display",
        ":41",
        "--root",
        root.to_str().unwrap(),
        "--receipt-dir",
        checkout
            .dir
            .join("receipt-non-utf8-refused")
            .to_str()
            .unwrap(),
    ])
    .output()
    .expect("run certify with non-UTF-8 PSIV_GATE_BINARY");

    let refused_stderr = String::from_utf8_lossy(&refused.stderr);
    assert_eq!(refused.status.code(), Some(2), "{refused_stderr}");
    assert!(refused_stderr.contains(GATE_BINARY_ENV), "{refused_stderr}");
    assert!(refused_stderr.contains("non-UTF-8"), "{refused_stderr}");
    assert!(!refused_lock.exists());
}

#[test]
fn symlink_certify_json_receipt_is_rejected_without_touching_target() {
    let checkout = setup_checkout_with_version("certify-symlink-receipt");
    let root = fs::canonicalize(&checkout.source).unwrap();
    let lock_file = fs::canonicalize(&checkout.dir).unwrap().join("heavy.lock");
    let receipt = checkout.dir.join("receipt-symlink");
    fs::create_dir_all(&receipt).unwrap();

    const SENTINEL: &str = "sentinel-do-not-overwrite\n";
    let target = checkout.dir.join("protected-target.txt");
    fs::write(&target, SENTINEL).unwrap();
    let receipt_file = receipt.join("certify.json");
    symlink(&target, &receipt_file).expect("symlink certify.json");

    let fake_godot = setup_fake_godot(
        &checkout.dir,
        "fake-godot",
        "4.7.1.stable.official.synthetic",
    );
    let path_env = host_path();

    let out = isolated_command(
        Path::new(BIN),
        &checkout,
        &fake_godot,
        &lock_file,
        &path_env,
    )
    .args([
        "certify",
        "--backend",
        "godot",
        "--no-build",
        "--no-oracle-regen",
        "--only",
        "title",
        "--display",
        ":41",
        "--root",
        root.to_str().unwrap(),
        "--receipt-dir",
        receipt.to_str().unwrap(),
    ])
    .output()
    .expect("run certify against symlink certify.json");

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(1),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        stderr.contains("refusing to overwrite non-regular"),
        "{stderr}"
    );
    assert!(stderr.contains("certify.json"), "{stderr}");
    assert!(
        !stdout.contains("receipt="),
        "failed receipt publish must not print receipt summary:\n{stdout}"
    );
    assert!(
        fs::symlink_metadata(&receipt_file)
            .unwrap()
            .file_type()
            .is_symlink(),
        "certify.json symlink must remain intact"
    );
    assert_eq!(
        fs::read_to_string(&target).unwrap(),
        SENTINEL,
        "symlink target must remain untouched"
    );
    for entry in fs::read_dir(&receipt).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().into_owned();
        assert!(
            !name.ends_with(".tmp"),
            "unexpected temp file left behind: {name}"
        );
    }
    assert_lock_released(&lock_file);
}
