//! CLI usage-error and help-flag tests for
//! `psiv-native-verify alarm` and `psiv-native-verify zema` `--backend` flags.

use std::fs;

use psiv_native_verify::{alarm, zema};

use super::presentation_helpers::run_cli;

#[test]
fn alarm_and_zema_cli_usage_errors_exit_2_without_writing_reports() {
    let root = psiv_testkit::scratch_dir("bevy-presentations-cli-usage");
    let dir = root.join("run-dir");
    let pack = root.join("pack");
    fs::create_dir_all(&dir).expect("create dummy run dir");
    fs::create_dir_all(&pack).expect("create dummy pack dir");

    let dir_str = dir.to_str().unwrap();
    let pack_str = pack.to_str().unwrap();

    for help_args in [
        &["alarm", "--help"][..],
        &["alarm", "-h"][..],
        &["zema", "--help"][..],
        &["zema", "-h"][..],
    ] {
        let output = run_cli(help_args);
        assert_eq!(
            output.status.code(),
            Some(0),
            "args={help_args:?} stderr={}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            !String::from_utf8_lossy(&output.stdout).trim().is_empty(),
            "args={help_args:?} expected usage on stdout"
        );
    }

    let invalid_cases: Vec<(&str, Vec<&str>)> = vec![
        ("alarm-missing-dir", vec!["alarm"]),
        ("alarm-missing-backend-value", vec!["alarm", "--backend"]),
        (
            "alarm-godot-backend-refused",
            vec!["alarm", "--backend", "godot", dir_str],
        ),
        (
            "alarm-godot-backend-inline-refused",
            vec!["alarm", "--backend=godot", dir_str],
        ),
        (
            "alarm-unknown-backend",
            vec!["alarm", "--backend", "invalid", dir_str],
        ),
        (
            "alarm-unknown-backend-inline",
            vec!["alarm", "--backend=invalid", dir_str],
        ),
        ("alarm-bevy-missing-dir", vec!["alarm", "--backend", "bevy"]),
        (
            "alarm-bevy-extra-positional",
            vec!["alarm", "--backend", "bevy", dir_str, "extra"],
        ),
        (
            "alarm-duplicate-backend",
            vec!["alarm", "--backend", "bevy", "--backend", "bevy", dir_str],
        ),
        ("alarm-unknown-option", vec!["alarm", "--bogus", dir_str]),
        ("zema-missing-args", vec!["zema"]),
        ("zema-missing-backend-value", vec!["zema", "--backend"]),
        (
            "zema-godot-backend-refused",
            vec!["zema", "--backend", "godot", dir_str, "--pack", pack_str],
        ),
        (
            "zema-godot-backend-inline-refused",
            vec!["zema", "--backend=godot", dir_str, "--pack", pack_str],
        ),
        (
            "zema-unknown-backend",
            vec!["zema", "--backend", "invalid", dir_str, "--pack", pack_str],
        ),
        (
            "zema-unknown-backend-inline",
            vec!["zema", "--backend=invalid", dir_str, "--pack", pack_str],
        ),
        (
            "zema-bevy-missing-pack",
            vec!["zema", "--backend", "bevy", dir_str],
        ),
        (
            "zema-bevy-missing-dir",
            vec!["zema", "--backend", "bevy", "--pack", pack_str],
        ),
        (
            "zema-bevy-missing-pack-value",
            vec!["zema", "--backend", "bevy", dir_str, "--pack"],
        ),
        (
            "zema-bevy-extra-positional",
            vec![
                "zema",
                "--backend",
                "bevy",
                dir_str,
                "--pack",
                pack_str,
                "extra",
            ],
        ),
        (
            "zema-duplicate-backend",
            vec![
                "zema",
                "--backend",
                "bevy",
                "--backend",
                "bevy",
                dir_str,
                "--pack",
                pack_str,
            ],
        ),
        (
            "zema-unknown-option",
            vec!["zema", "--bogus", dir_str, "--pack", pack_str],
        ),
    ];

    for (name, args) in invalid_cases {
        let output = run_cli(&args);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            output.status.code(),
            Some(2),
            "case={name} args={args:?}\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
        assert!(
            !stderr.trim().is_empty(),
            "case={name} args={args:?}: expected usage diagnostic on stderr"
        );
        assert!(
            !dir.join(alarm::OUTPUT_FILE).exists(),
            "case={name}: usage error must not write {}",
            alarm::OUTPUT_FILE
        );
        assert!(
            !dir.join(zema::OUTPUT_FILE).exists(),
            "case={name}: usage error must not write {}",
            zema::OUTPUT_FILE
        );
    }
}
