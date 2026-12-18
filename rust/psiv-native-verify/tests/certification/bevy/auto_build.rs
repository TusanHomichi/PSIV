use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use psiv_native_verify::certification::{
    BEVY_HOST_ENV, HEAVY_LOCK_CLASS_ENV, HEAVY_LOCK_HELD_ENV, HEAVY_LOCK_SLOTS_ENV,
    default_bevy_host_path,
};
use serde_json::Value;

use super::setup_minimal_bevy_root;
use crate::cli::{BIN, write_executable};

fn fake_gate(dir: &Path, gate_log: &Path, lock_file: &Path) -> PathBuf {
    #[cfg(target_os = "linux")]
    return crate::replay::recording_gate(dir, gate_log, lock_file);
    #[cfg(not(target_os = "linux"))]
    return crate::cli::setup_fake_gate(dir, 2, gate_log, lock_file);
}

#[test]
fn default_bevy_host_path_honors_target_dir_environment_precedence() {
    let root = Path::new("/repo");
    let binary = format!("psiv-bevy-capture{}", std::env::consts::EXE_SUFFIX);
    let expected = |target: &str| PathBuf::from(target).join("debug").join(&binary);

    let mut env = BTreeMap::new();
    assert_eq!(
        default_bevy_host_path(root, &env).unwrap(),
        expected("/repo/bevy/target")
    );

    env.insert("CARGO_TARGET_DIR".to_owned(), "/cargo-target".to_owned());
    assert_eq!(
        default_bevy_host_path(root, &env).unwrap(),
        expected("/cargo-target")
    );

    env.insert("PSIV_BEVY_TARGET_DIR".to_owned(), "/bevy-target".to_owned());
    assert_eq!(
        default_bevy_host_path(root, &env).unwrap(),
        expected("/bevy-target")
    );

    env.insert(
        "PSIV_BEVY_TARGET_DIR".to_owned(),
        "  /bevy-target  ".to_owned(),
    );
    assert_eq!(
        default_bevy_host_path(root, &env).unwrap(),
        expected("/bevy-target")
    );

    env.insert("PSIV_BEVY_TARGET_DIR".to_owned(), "   ".to_owned());
    assert_eq!(
        default_bevy_host_path(root, &env).unwrap(),
        expected("/cargo-target")
    );

    env.insert("PSIV_BEVY_TARGET_DIR".to_owned(), String::new());
    assert_eq!(
        default_bevy_host_path(root, &env).unwrap(),
        expected("/cargo-target")
    );
}

#[test]
fn bevy_default_host_auto_builds_unless_explicit_host_or_no_build() {
    let (scratch, root, _pack) = setup_minimal_bevy_root("certify-bevy-auto-build");
    let dir = fs::canonicalize(scratch.path()).unwrap();
    let bevy_dir = root.join("bevy");
    let manifest = bevy_dir.join("Cargo.toml");
    fs::create_dir_all(&bevy_dir).unwrap();
    fs::write(&manifest, "[workspace]\n").unwrap();

    let gate_log = dir.join("gate.log");
    let lock_file = dir.join("heavy.lock");
    let cargo_log = dir.join("cargo.log");
    let target_dir = dir.join("bevy-target");
    let cargo = dir.join("bin/cargo");
    write_executable(
        &cargo,
        &format!(
            "#!/bin/sh\nset -eu\nprintf '%s\\n' \"$*\" >> '{log}'\n\
             target=''\nprev=''\nsaw_format=0\n\
             for arg in \"$@\"; do\n\
               if [ \"$prev\" = '--target-dir' ]; then target=\"$arg\"; fi\n\
               if [ \"$arg\" = '--message-format=json-render-diagnostics' ]; then saw_format=1; fi\n\
               prev=\"$arg\"\n\
             done\n\
             test -n \"$target\"\n\
             test \"$saw_format\" = 1\n\
             mkdir -p \"$target/debug\"\n\
             host=\"$target/debug/psiv-bevy-capture\"\n\
             printf '#!/bin/sh\\nexit 0\\n' > \"$host\"\n\
             chmod 755 \"$host\"\n\
             printf '{{\"reason\":\"compiler-artifact\",\"manifest_path\":\"{manifest}\",\"target\":{{\"name\":\"psiv-bevy-capture\"}},\"executable\":\"%s\"}}\\n' \"$host\"\n\
             printf '{{\"reason\":\"build-finished\",\"success\":true}}\\n'\n",
            log = cargo_log.display(),
            manifest = manifest.display(),
        ),
    );
    let fake_gate = fake_gate(&dir, &gate_log, &lock_file);

    let path_env = format!(
        "{}:{}",
        dir.join("bin").display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let run = |receipt: &Path, extra: &[&str], envs: &[(&str, &str)]| {
        let mut cmd = Command::new(BIN);
        cmd.args([
            "certify",
            "--only",
            "title",
            "--no-oracle-regen",
            "--root",
            root.to_str().unwrap(),
            "--receipt-dir",
            receipt.to_str().unwrap(),
            "--gate-bin",
            fake_gate.to_str().unwrap(),
        ])
        .args(extra)
        .env("PATH", &path_env)
        .env("PSIV_HEAVY_LOCK", &lock_file)
        .env("PSIV_BEVY_TARGET_DIR", &target_dir)
        .env_remove("CARGO_TARGET_DIR")
        .env_remove(BEVY_HOST_ENV)
        .env_remove(HEAVY_LOCK_HELD_ENV)
        .env_remove(HEAVY_LOCK_CLASS_ENV)
        .env_remove(HEAVY_LOCK_SLOTS_ENV)
        .stdin(Stdio::null());
        for (key, value) in envs {
            cmd.env(key, value);
        }
        cmd.output().expect("run certify")
    };

    // 1. Default backend resolves and builds psiv-bevy-capture under the
    //    extension lock when no explicit host was provided.
    let auto_receipt = dir.join("receipt-auto");
    let out = run(&auto_receipt, &[], &[]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let cargo_calls = fs::read_to_string(&cargo_log).expect("cargo build ran");
    let expected_build = format!(
        "build --locked --manifest-path {} --bin psiv-bevy-capture --target-dir {} --message-format=json-render-diagnostics",
        manifest.display(),
        target_dir.display()
    );
    assert!(cargo_calls.contains(&expected_build), "{cargo_calls}");
    let gate_calls = fs::read_to_string(&gate_log).expect("gate calls");
    let extension_pos = gate_calls
        .find("lock run --class extension --")
        .unwrap_or_else(|| panic!("missing extension build: {gate_calls}"));
    let godot_pos = gate_calls
        .find("lock run --class godot --slots 1 --")
        .unwrap_or_else(|| panic!("missing capture lock: {gate_calls}"));
    assert!(extension_pos < godot_pos, "{gate_calls}");
    let receipt_json: Value =
        serde_json::from_str(&fs::read_to_string(auto_receipt.join("certify.json")).unwrap())
            .unwrap();
    assert_eq!(receipt_json["backend"], "bevy");
    assert_eq!(
        receipt_json["bevy"]["host"],
        target_dir
            .join("debug/psiv-bevy-capture")
            .to_string_lossy()
            .as_ref()
    );

    // 2. PSIV_BEVY_HOST bypasses the default build even without --no-build.
    let _ = fs::remove_file(&cargo_log);
    let env_host = dir.join("bin/env-host");
    write_executable(&env_host, "#!/bin/sh\nexit 0\n");
    let env_receipt = dir.join("receipt-env");
    let out = run(
        &env_receipt,
        &[],
        &[(BEVY_HOST_ENV, env_host.to_str().unwrap())],
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(
        !cargo_log.exists(),
        "PSIV_BEVY_HOST must skip the Cargo build"
    );
    let receipt_json: Value =
        serde_json::from_str(&fs::read_to_string(env_receipt.join("certify.json")).unwrap())
            .unwrap();
    assert_eq!(receipt_json["backend"], "bevy");
    assert_eq!(
        receipt_json["bevy"]["host"],
        env_host.to_string_lossy().as_ref()
    );

    // 3. Explicit --bevy-host also bypasses the default build.
    let flag_receipt = dir.join("receipt-flag");
    let out = run(
        &flag_receipt,
        &["--bevy-host", env_host.to_str().unwrap()],
        &[],
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(!cargo_log.exists(), "--bevy-host must skip the Cargo build");

    // 4. --no-build without an explicit host refuses a missing default host
    //    before invoking Cargo or psiv-gate.
    let missing_target = dir.join("absent-target");
    let no_build_receipt = dir.join("receipt-no-build");
    let mut cmd = Command::new(BIN);
    cmd.args([
        "certify",
        "--no-build",
        "--only",
        "title",
        "--no-oracle-regen",
        "--root",
        root.to_str().unwrap(),
        "--receipt-dir",
        no_build_receipt.to_str().unwrap(),
        "--gate-bin",
        fake_gate.to_str().unwrap(),
    ])
    .env("PATH", &path_env)
    .env("PSIV_HEAVY_LOCK", &lock_file)
    .env("PSIV_BEVY_TARGET_DIR", &missing_target)
    .env_remove("CARGO_TARGET_DIR")
    .env_remove(BEVY_HOST_ENV)
    .env_remove(HEAVY_LOCK_HELD_ENV)
    .stdin(Stdio::null());
    let out = cmd.output().expect("run certify --no-build");
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("missing Bevy capture host"), "{stderr}");
    assert!(stderr.contains("--bevy-host"), "{stderr}");
    assert!(!no_build_receipt.exists());
    assert!(!cargo_log.exists(), "--no-build must not invoke Cargo");
    assert!(
        !missing_target.exists(),
        "--no-build must not create target dir"
    );
}

#[test]
fn bevy_default_host_refuses_diverted_cargo_artifact() {
    let (scratch, root, _pack) = setup_minimal_bevy_root("certify-bevy-diverted-artifact");
    let dir = fs::canonicalize(scratch.path()).unwrap();
    let bevy_dir = root.join("bevy");
    let manifest = bevy_dir.join("Cargo.toml");
    fs::create_dir_all(&bevy_dir).unwrap();
    fs::write(&manifest, "[workspace]\n").unwrap();

    let target_dir = dir.join("bevy-target");
    let stale_host = target_dir.join("debug/psiv-bevy-capture");
    write_executable(&stale_host, "#!/bin/sh\nexit 0\n");

    let gate_log = dir.join("gate.log");
    let lock_file = dir.join("heavy.lock");
    let cargo = dir.join("bin/cargo");
    write_executable(
        &cargo,
        &format!(
            "#!/bin/sh\nset -eu\n\
             target=''\nprev=''\n\
             for arg in \"$@\"; do\n\
               if [ \"$prev\" = '--target-dir' ]; then target=\"$arg\"; fi\n\
               prev=\"$arg\"\n\
             done\n\
             diverted=\"$target/x86_64-unknown-linux-gnu/debug/psiv-bevy-capture\"\n\
             mkdir -p \"$(dirname \"$diverted\")\"\n\
             printf '#!/bin/sh\\nexit 0\\n' > \"$diverted\"\n\
             chmod 755 \"$diverted\"\n\
             printf '{{\"reason\":\"compiler-artifact\",\"manifest_path\":\"{manifest}\",\"target\":{{\"name\":\"psiv-bevy-capture\"}},\"executable\":\"%s\"}}\\n' \"$diverted\"\n\
             printf '{{\"reason\":\"build-finished\",\"success\":true}}\\n'\n",
            manifest = manifest.display(),
        ),
    );
    let fake_gate = fake_gate(&dir, &gate_log, &lock_file);
    let receipt_dir = dir.join("receipt-diverted");
    let path_env = format!(
        "{}:{}",
        dir.join("bin").display(),
        std::env::var("PATH").unwrap_or_default()
    );

    let out = Command::new(BIN)
        .args([
            "certify",
            "--only",
            "title",
            "--no-oracle-regen",
            "--root",
            root.to_str().unwrap(),
            "--receipt-dir",
            receipt_dir.to_str().unwrap(),
            "--gate-bin",
            fake_gate.to_str().unwrap(),
        ])
        .env("PATH", &path_env)
        .env("PSIV_HEAVY_LOCK", &lock_file)
        .env("PSIV_BEVY_TARGET_DIR", &target_dir)
        .env_remove("CARGO_TARGET_DIR")
        .env_remove(BEVY_HOST_ENV)
        .env_remove(HEAVY_LOCK_HELD_ENV)
        .env_remove(HEAVY_LOCK_CLASS_ENV)
        .env_remove(HEAVY_LOCK_SLOTS_ENV)
        .stdin(Stdio::null())
        .output()
        .expect("run certify with diverted cargo artifact");

    assert_eq!(
        out.status.code(),
        Some(2),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("cannot verify Cargo artifacts"), "{stderr}");
    assert!(!receipt_dir.exists());
    let gate_calls = fs::read_to_string(&gate_log).expect("gate calls");
    assert!(
        gate_calls.contains("lock run --class extension --"),
        "{gate_calls}"
    );
    assert!(
        !gate_calls.contains("lock run --class godot"),
        "must not acquire capture lock after diverted artifact: {gate_calls}"
    );
}
