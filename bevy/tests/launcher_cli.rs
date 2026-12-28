//! CLI guard tests and isolated Xvfb/Lavapipe integration tests for `psiv-bevy`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use psiv_data::mods::init_mod_dir;
use serde_json::json;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_psiv-bevy")
}

fn unique_temp(label: &str) -> PathBuf {
    fs::canonicalize(std::env::temp_dir())
        .unwrap_or_else(|_| std::env::temp_dir())
        .join(format!(
            "psiv-bevy-cli-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system clock")
                .as_nanos()
        ))
}

fn isolated_command(data_root: &Path) -> Command {
    let mut cmd = Command::new(bin());
    for var in [
        "PSIV_DATA_DIR",
        "PSIV_RUNTIME_PACK",
        "PSIV_SAVE_DIR",
        "PSIV_SETTINGS",
        "PSIV_MODS",
        "PSIV_DEV",
        "PSIV_SCREENSHOT_DIR",
        "HOME",
        "XDG_DATA_HOME",
        "APPDATA",
        "USERPROFILE",
        "SteamDeck",
        "SteamGamepadUI",
    ] {
        cmd.env_remove(var);
    }
    cmd.env("HOME", data_root.join("home"));
    cmd.env("XDG_DATA_HOME", data_root.join("xdg"));
    cmd.env("APPDATA", data_root.join("appdata"));
    cmd.env("USERPROFILE", data_root.join("profile"));
    cmd
}

#[test]
fn launcher_cli_help_and_invalid_flag_guards() {
    let help = Command::new(bin()).arg("--help").output().unwrap();
    assert!(help.status.success());
    let stdout = String::from_utf8_lossy(&help.stdout);
    assert!(stdout.contains("--sandbox"), "{stdout}");
    assert!(stdout.contains("--data-dir"), "{stdout}");
    assert!(stdout.contains("--open-setup"), "{stdout}");
    assert!(stdout.contains("--self-check"), "{stdout}");
    assert!(stdout.contains("--dev"), "{stdout}");

    for bad in [
        &["--scale", "0"][..],
        &["--scale", "9"][..],
        &["--max-frames", "0"][..],
        &["--max-steps", "0"][..],
        &["--sandbox", "--pack", "/tmp/p"][..],
        &["--sandbox", "--runtime-pack", "/tmp/p"][..],
        &["--pack", "/tmp/a", "--runtime-pack", "/tmp/b"][..],
        &["--sandbox", "--open-setup"][..],
        &["--open-setup", "--max-steps", "1"][..],
    ] {
        let out = Command::new(bin()).args(bad).output().unwrap();
        assert!(
            !out.status.success(),
            "psiv-bevy unexpectedly accepted {bad:?}"
        );
    }
}

#[test]
#[ignore = "requires Xvfb/display server and software Vulkan (lavapipe) ICD"]
fn first_run_shows_pack_setup_and_refuses_non_rom_cleanly() {
    let root = unique_temp("first-run-non-rom");
    let data = root.join("data");
    fs::create_dir_all(&data).unwrap();

    // 1. Empty PSIV_DATA_DIR boots into PackSetup cleanly.
    let out1 = isolated_command(&root)
        .env("PSIV_DATA_DIR", &data)
        .args(["--software-vulkan", "--max-frames", "4"])
        .output()
        .expect("spawn psiv-bevy pack_setup");
    let stdout1 = String::from_utf8_lossy(&out1.stdout);
    assert!(
        out1.status.success(),
        "stdout:\n{stdout1}\nstderr:\n{}",
        String::from_utf8_lossy(&out1.stderr)
    );
    assert!(
        stdout1.contains("pack setup: no usable runtime pack at "),
        "{stdout1}"
    );
    assert!(stdout1.contains("mode=pack_setup"), "{stdout1}");
    assert!(stdout1.contains("reason=max-frames"), "{stdout1}");

    // 2. Positional non-ROM builds fail safely and leave no runtime-pack.
    let bad_rom = root.join("not the game (portabilité).md");
    fs::write(&bad_rom, b"not the retail cartridge").unwrap();
    let out2 = isolated_command(&root)
        .env("PSIV_DATA_DIR", &data)
        .arg(&bad_rom)
        .args(["--software-vulkan", "--max-frames", "20"])
        .output()
        .expect("spawn psiv-bevy with non-rom");
    let stdout2 = String::from_utf8_lossy(&out2.stdout);
    assert!(
        out2.status.success(),
        "stdout:\n{stdout2}\nstderr:\n{}",
        String::from_utf8_lossy(&out2.stderr)
    );
    assert!(
        stdout2.contains("pack setup: no usable runtime pack at "),
        "{stdout2}"
    );
    assert!(stdout2.contains("pack setup: building "), "{stdout2}");
    assert!(
        stdout2.contains("is not the US retail ROM PSIV builds from"),
        "{stdout2}"
    );
    assert!(!data.join("runtime-pack").exists());

    fs::remove_dir_all(&root).unwrap();
}

#[test]
#[ignore = "requires Xvfb/display server and software Vulkan (lavapipe) ICD"]
fn sandbox_portable_and_mod_error_modes_run_cleanly_under_lavapipe() {
    let root = unique_temp("sandbox-portable-moderror");
    let data = root.join("data");
    fs::create_dir_all(&data).unwrap();
    let settings_path = data.join("settings.json");
    let noop_settings = br#"{"format_version":3,"mods":{"root":null,"entries":[]},"game":{}}"#;
    fs::write(&settings_path, noop_settings).unwrap();

    // 1. --sandbox builds and launches cleanly without mutating clean settings.json.
    let out_sandbox = isolated_command(&root)
        .env("PSIV_DATA_DIR", &data)
        .args(["--sandbox", "--software-vulkan", "--max-frames", "4"])
        .output()
        .expect("spawn psiv-bevy --sandbox");
    let stdout_s = String::from_utf8_lossy(&out_sandbox.stdout);
    assert!(
        out_sandbox.status.success(),
        "stdout:\n{stdout_s}\nstderr:\n{}",
        String::from_utf8_lossy(&out_sandbox.stderr)
    );
    assert!(stdout_s.contains("mode=playing"), "{stdout_s}");
    assert!(data.join("packs/sandbox/manifest.json").is_file());
    assert_eq!(fs::read(&settings_path).unwrap(), noop_settings);

    // 2. Explicit runtime-pack + PSIV_SAVE_DIR precedence in fresh process.
    let pack_copy = root.join("explicit-pack");
    psiv_pack::sandbox::build_sandbox_pack(&pack_copy).unwrap();
    let alt_data = root.join("alt-data");
    let explicit_saves = root.join("explicit-saves");
    let out_pack = isolated_command(&root)
        .env("PSIV_DATA_DIR", &alt_data)
        .env("PSIV_RUNTIME_PACK", &pack_copy)
        .env("PSIV_SAVE_DIR", &explicit_saves)
        .args(["--software-vulkan", "--max-steps", "2"])
        .output()
        .expect("spawn psiv-bevy with PSIV_RUNTIME_PACK");
    let stdout_p = String::from_utf8_lossy(&out_pack.stdout);
    assert!(
        out_pack.status.success(),
        "stdout:\n{stdout_p}\nstderr:\n{}",
        String::from_utf8_lossy(&out_pack.stderr)
    );
    assert!(stdout_p.contains("mode=playing"), "{stdout_p}");
    assert!(stdout_p.contains("reason=max-steps"), "{stdout_p}");

    // 3. Broken mod in <data_root>/mods boots cleanly into mode=mod_error.
    psiv_pack::sandbox::build_sandbox_pack(&alt_data.join("runtime-pack")).unwrap();
    let bad_mod = alt_data.join("mods/broken-mod");
    init_mod_dir(
        &bad_mod,
        &json!({
            "schema_version": 1,
            "id": "broken-mod",
            "name": "Broken Mod",
            "version": "1.0.0",
            "kind": "overlay"
        }),
    )
    .unwrap();
    fs::create_dir_all(bad_mod.join("scenes")).unwrap();
    fs::write(bad_mod.join("scenes/bad.script"), b"broken scene").unwrap();

    let out_err = isolated_command(&root)
        .env("PSIV_DATA_DIR", &alt_data)
        .args(["--software-vulkan", "--max-frames", "4"])
        .output()
        .expect("spawn psiv-bevy mod_error");
    let stdout_e = String::from_utf8_lossy(&out_err.stdout);
    assert!(
        out_err.status.success(),
        "stdout:\n{stdout_e}\nstderr:\n{}",
        String::from_utf8_lossy(&out_err.stderr)
    );
    assert!(stdout_e.contains("mode=mod_error"), "{stdout_e}");
    assert!(stdout_e.contains("mod_error_frames=4"), "{stdout_e}");

    fs::remove_dir_all(&root).unwrap();
}

fn simulation_sha256_line(stdout: &str) -> Option<&str> {
    stdout
        .lines()
        .find(|line| line.trim_start().starts_with("[PASS] simulation"))
        .and_then(|line| line.split("sha256=").nth(1))
}

#[test]
fn self_check_passes_with_sandbox_fallback_and_is_deterministic() {
    let root = unique_temp("self-check-cli-ok");
    let data = root.join("data");
    let saves = root.join("saves");
    fs::create_dir_all(&data).unwrap();

    let run = |extra: &[&str]| {
        isolated_command(&root)
            .env("PSIV_DATA_DIR", &data)
            .env("PSIV_SAVE_DIR", &saves)
            .args(extra)
            .output()
            .expect("spawn psiv-bevy --self-check")
    };

    let out1 = run(&["--sandbox", "--self-check"]);
    let stdout1 = String::from_utf8_lossy(&out1.stdout);
    assert!(
        out1.status.success(),
        "stdout:\n{stdout1}\nstderr:\n{}",
        String::from_utf8_lossy(&out1.stderr)
    );
    for expected in [
        "PSIV self-check: PASS",
        "[PASS] pack",
        "[PASS] simulation",
        "[PASS] settings",
        "[PASS] save_dir",
        "[PASS] audio",
    ] {
        assert!(stdout1.contains(expected), "missing {expected}:\n{stdout1}");
    }

    // Without --sandbox or runtime-pack/, resolves <data_root>/packs/sandbox via sandbox-fallback.
    let out2 = run(&["--self-check"]);
    let stdout2 = String::from_utf8_lossy(&out2.stdout);
    assert!(out2.status.success(), "{stdout2}");
    assert!(stdout2.contains("sandbox-fallback"), "{stdout2}");
    assert_eq!(
        simulation_sha256_line(&stdout1).unwrap(),
        simulation_sha256_line(&stdout2).unwrap()
    );

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn self_check_fails_when_save_dir_is_unwritable_file() {
    let root = unique_temp("self-check-cli-fail");
    let data = root.join("data");
    fs::create_dir_all(&data).unwrap();
    let blocker = root.join("save-blocker");
    fs::write(&blocker, b"not a dir").unwrap();

    let out = isolated_command(&root)
        .env("PSIV_DATA_DIR", &data)
        .args(["--sandbox", "--self-check", "--save-dir"])
        .arg(&blocker)
        .output()
        .expect("spawn psiv-bevy --self-check fail case");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "stdout:\n{stdout}");
    assert!(stdout.contains("PSIV self-check: FAIL"), "{stdout}");
    assert!(stdout.contains("[FAIL] save_dir"), "{stdout}");

    fs::remove_dir_all(&root).unwrap();
}

#[test]
#[ignore = "requires Xvfb/display server and software Vulkan (lavapipe) ICD"]
fn dev_mode_and_screenshot_dir_launch_cleanly_under_lavapipe() {
    let root = unique_temp("dev-xvfb");
    let data = root.join("data");
    let shots = root.join("screenshots");
    fs::create_dir_all(&data).unwrap();

    let out = isolated_command(&root)
        .env("PSIV_DATA_DIR", &data)
        .env("PSIV_SCREENSHOT_DIR", &shots)
        .args([
            "--sandbox",
            "--dev",
            "--software-vulkan",
            "--max-frames",
            "4",
        ])
        .output()
        .expect("spawn psiv-bevy --sandbox --dev");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "stdout:\n{stdout}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.contains("dev hot-reload enabled"), "{stdout}");
    assert!(stdout.contains("mode=playing"), "{stdout}");
    assert!(stdout.contains("reason=max-frames"), "{stdout}");

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn mods_subcommand_enforces_strict_args_json_errors_and_tc_scaffold_roundtrip() {
    use serde_json::Value;

    let root = unique_temp("mods-cli-strict");
    fs::create_dir_all(&root).unwrap();
    let sandbox = root.join("sandbox");
    psiv_pack::sandbox::build_sandbox_pack(&sandbox).unwrap();
    let sandbox_s = sandbox.to_str().unwrap();

    // 1. Conflicting launcher-level --pack before `mods validate` is rejected with JSON on stdout.
    let conflict = Command::new(bin())
        .args([
            "--pack", sandbox_s, "mods", "validate", "--root", sandbox_s, "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(conflict.status.code(), Some(1));
    let conflict_json: Value =
        serde_json::from_slice(&conflict.stdout).expect("conflict JSON on stdout");
    assert_eq!(conflict_json["ok"], false);

    // 2. Flag-like value (`--pack --json`) is rejected with JSON on stdout.
    let bad_flag_val = Command::new(bin())
        .args(["mods", "validate", "--root", sandbox_s, "--pack", "--json"])
        .output()
        .unwrap();
    assert_eq!(bad_flag_val.status.code(), Some(1));
    let bad_val_json: Value =
        serde_json::from_slice(&bad_flag_val.stdout).expect("flag-val JSON on stdout");
    assert_eq!(bad_val_json["ok"], false);

    // 3. `mods scaffold --kind total-conversion` -> `mods validate --root <dir> --strict --json` succeeds.
    let tc_dir = root.join("bevy-tc");
    let scaf = Command::new(bin())
        .args([
            "mods",
            "scaffold",
            tc_dir.to_str().unwrap(),
            "--id",
            "bevy-tc",
            "--kind",
            "total-conversion",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        scaf.status.success(),
        "bevy TC scaffold failed: {}",
        String::from_utf8_lossy(&scaf.stdout)
    );
    let val = Command::new(bin())
        .args([
            "mods",
            "validate",
            "--root",
            tc_dir.to_str().unwrap(),
            "--strict",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        val.status.success(),
        "bevy TC validate failed: {}",
        String::from_utf8_lossy(&val.stdout)
    );
    let val_json: Value = serde_json::from_slice(&val.stdout).expect("valid TC validate JSON");
    assert_eq!(val_json["ok"], true);

    // 4. Non-UTF-8 OS args to `psiv-bevy mods validate --json` never panic (exit 2 + JSON).
    #[cfg(unix)]
    {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt as _;

        let bad_utf8 = OsString::from_vec(vec![0xFF, 0xFE]);
        let out = Command::new(bin())
            .arg("mods")
            .arg("validate")
            .arg("--json")
            .arg(&bad_utf8)
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(2),
            "non-UTF-8 arg must exit 2, never panic (101)"
        );
        let parsed: Value =
            serde_json::from_slice(&out.stdout).expect("non-UTF-8 error JSON on stdout");
        assert_eq!(parsed["ok"], false);
    }

    // 5. `--pack mods --help` treats `mods` as `--pack`'s option value, NOT the `mods` subcommand!
    let pack_named_mods = Command::new(bin())
        .args(["--pack", "mods", "--help"])
        .output()
        .unwrap();
    assert!(
        pack_named_mods.status.success(),
        "`psiv-bevy --pack mods --help` must exit 0, got status={:?} stderr={}",
        pack_named_mods.status,
        String::from_utf8_lossy(&pack_named_mods.stderr)
    );

    fs::remove_dir_all(&root).unwrap();
}
