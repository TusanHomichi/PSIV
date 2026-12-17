//! Hermetic CLI and pre-flight refusal tests for
//! `psiv-bevy-preview flash-attack` over `packs/sandbox`.

use super::*;

fn flash_cmd(pack: &Path, scratch: &Path, formation: &str) -> Command {
    let mut cmd = base_cmd(pack, scratch);
    cmd.args(["flash-attack", "--formation", formation]);
    cmd
}

fn assert_runtime_refusal(label: &str, cmd: Command, scratch: &Path) -> String {
    let stderr = assert_refused_before_scratch(label, cmd, scratch);
    assert!(
        !stderr.contains("Usage:"),
        "{label}: expected runtime refusal after CLI parsing:\n{stderr}"
    );
    stderr
}

#[test]
fn flash_attack_help_lists_formation_and_attacks() {
    let root = create_temp_root("flash-help");
    let scratch = root.join("unused");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_psiv-bevy-preview"));
    cmd.args(["flash-attack", "--help"]);
    let out = cmd
        .output()
        .expect("spawn psiv-bevy-preview flash-attack --help");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "flash-attack --help failed:\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(stdout.contains("--formation"), "{stdout}");
    assert!(stdout.contains("--attacks"), "{stdout}");
    assert!(fs::symlink_metadata(&scratch).is_err());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn flash_attack_refuses_ambient_settings_before_scratch() {
    let root = create_temp_root("flash-settings");
    let pack = sandbox_pack();
    let scratch = root.join("scratch");
    let mut cmd = flash_cmd(&pack, &scratch, "0x12");
    cmd.env("PSIV_SETTINGS", root.join("settings.json"));
    let stderr = assert_runtime_refusal("ambient PSIV_SETTINGS", cmd, &scratch);
    assert!(
        stderr.contains("unset PSIV_SETTINGS for the flash-attack check"),
        "{stderr}"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn flash_attack_refuses_zero_attacks_and_static_probes() {
    let root = create_temp_root("flash-bad-args");
    let pack = sandbox_pack();

    let zero_scratch = root.join("zero");
    let mut zero_cmd = flash_cmd(&pack, &zero_scratch, "0x12");
    zero_cmd.args(["--attacks", "0"]);
    let zero_err = assert_runtime_refusal("zero attacks", zero_cmd, &zero_scratch);
    assert!(
        zero_err.contains("--attacks must be positive"),
        "{zero_err}"
    );

    for formation in ["0x88", "0x89"] {
        let probe_scratch = root.join(format!("probe-{formation}"));
        let probe_cmd = flash_cmd(&pack, &probe_scratch, formation);
        let probe_err = assert_runtime_refusal(formation, probe_cmd, &probe_scratch);
        assert!(probe_err.contains("static battle probe"), "{probe_err}");
    }

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn flash_attack_refuses_existing_scratch_and_scratch_inside_pack() {
    let root = create_temp_root("flash-scratch-guards");
    let pack = sandbox_pack();

    let existing = root.join("existing");
    fs::create_dir(&existing).unwrap();
    let existing_err = assert_runtime_refusal(
        "existing scratch",
        flash_cmd(&pack, &existing, "0x12"),
        &root.join("unused"),
    );
    assert!(existing_err.contains("already exists"), "{existing_err}");
    assert!(
        fs::read_dir(&existing).unwrap().next().is_none(),
        "existing scratch dir must remain untouched"
    );

    let copy = root.join("pack-copy");
    super::field_status::copy_dir_all(&pack, &copy);
    let inside = copy.join("flash-out");
    let inside_err = assert_runtime_refusal(
        "scratch inside pack",
        flash_cmd(&copy, &inside, "0x12"),
        &inside,
    );
    assert!(
        inside_err.contains("with mounted pack") && inside_err.contains("overlaps"),
        "{inside_err}"
    );

    let _ = fs::remove_dir_all(&root);
}
