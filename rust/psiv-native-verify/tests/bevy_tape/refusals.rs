//! Preflight refusal tests for `psiv-native-verify tape --backend bevy`
//! (`#887`).
//!
//! Every refusal must exit 2 before creating `--out`, acquiring
//! `PSIV_HEAVY_LOCK`, or invoking `--bevy-host`.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

use psiv_native_verify::sha256;
use serde_json::json;

use crate::{BIN, BevyTapeFixture, sh_single_quote, write_executable};

#[test]
fn bevy_host_refuses_missing_with_no_build_and_ignores_bare_bevy_host() {
    let fixture = BevyTapeFixture::new("bevy-tape-host-refusals");
    let guard_marker = fixture.checkout.dir.join("guard-host-invoked");
    let guard_host = fixture.checkout.dir.join("bin/guard-host");
    write_executable(
        &guard_host,
        &format!(
            "#!/bin/sh\nprintf 'ran\\n' > {}\nexit 99\n",
            sh_single_quote(&guard_marker.to_string_lossy()),
        ),
    );

    // 1. Missing --bevy-host with --no-build refused even when unrelated BEVY_HOST is set.
    let out_missing = fixture.checkout.dir.join("refused-missing-host");
    let missing = fixture
        .base_command()
        .arg("--no-build")
        .env("BEVY_HOST", &guard_host)
        .arg("--pack")
        .arg(&fixture.pack)
        .arg("--tape")
        .arg(&fixture.tape)
        .arg("--out")
        .arg(&out_missing)
        .output()
        .expect("run missing --bevy-host");
    assert_eq!(
        missing.status.code(),
        Some(2),
        "stderr={}",
        String::from_utf8_lossy(&missing.stderr)
    );
    assert!(!out_missing.exists());
    assert!(!guard_marker.exists());

    // 2. Non-existent, non-executable, and directory --bevy-host paths are refused.
    let non_exec = fixture.checkout.dir.join("not-executable-host");
    fs::write(&non_exec, "#!/bin/sh\nexit 0\n").expect("write non-exec file");
    fs::set_permissions(&non_exec, fs::Permissions::from_mode(0o644)).expect("chmod 644");
    let host_dir = fixture.checkout.dir.join("host-dir");
    fs::create_dir(&host_dir).expect("create host dir");

    for (name, candidate) in [
        ("missing-path", fixture.checkout.dir.join("does-not-exist")),
        ("non-executable", non_exec),
        ("directory", host_dir),
    ] {
        let out = fixture.checkout.dir.join(format!("refused-{name}"));
        let res = fixture
            .base_command()
            .arg("--bevy-host")
            .arg(&candidate)
            .arg("--pack")
            .arg(&fixture.pack)
            .arg("--tape")
            .arg(&fixture.tape)
            .arg("--out")
            .arg(&out)
            .output()
            .expect("run invalid --bevy-host");
        assert_eq!(
            res.status.code(),
            Some(2),
            "case={name} stderr={}",
            String::from_utf8_lossy(&res.stderr)
        );
        assert!(!out.exists(), "case={name} must not create --out");
    }

    // 3. Retired --backend godot is refused even if PSIV_BEVY_HOST is set.
    let out_default = fixture.checkout.dir.join("refused-retired-godot");
    let default_run = Command::new(BIN)
        .env_clear()
        .env("HOME", &fixture.checkout.home)
        .env("PSIV_HEAVY_LOCK", &fixture.lock_file)
        .env("PSIV_BEVY_HOST", &guard_host)
        .args(["tape", "--backend", "godot", "--root"])
        .arg(&fixture.checkout.source)
        .arg("--pack")
        .arg(&fixture.pack)
        .arg("--tape")
        .arg(&fixture.tape)
        .arg("--out")
        .arg(&out_default)
        .output()
        .expect("run retired godot backend");
    assert_eq!(
        default_run.status.code(),
        Some(2),
        "stderr={}",
        String::from_utf8_lossy(&default_run.stderr)
    );
    assert!(!out_default.exists());

    assert!(!guard_marker.exists(), "guard host must not be invoked");
    assert!(
        !fixture.lock_file.exists(),
        "refusals must not acquire lock"
    );
    fixture.assert_no_decoys_invoked();
}

#[test]
fn display_rss_godot_only_and_invalid_capture_observation_options_are_refused_before_out() {
    let fixture = BevyTapeFixture::new("bevy-tape-option-refusals");
    let guard_marker = fixture.checkout.dir.join("guard-host-invoked");
    let guard_host = fixture.checkout.dir.join("bin/guard-host");
    write_executable(
        &guard_host,
        &format!(
            "#!/bin/sh\nprintf 'ran\\n' > {}\nexit 99\n",
            sh_single_quote(&guard_marker.to_string_lossy()),
        ),
    );

    let probe_save = fixture.checkout.dir.join("probe.sram");
    fs::write(&probe_save, b"synthetic-probe-save").expect("write probe save");
    let probe_str = probe_save.to_str().unwrap();

    let fake_library = fixture.checkout.dir.join("libpsiv_godot.so");
    fs::write(&fake_library, b"synthetic-extension").expect("write dummy library");
    let fake_library_str = fake_library.to_str().unwrap();

    let tape_sha = sha256(&fs::read(&fixture.tape).unwrap());

    let obs_case_collision_array = fixture.checkout.dir.join("obs-case-collision-array.json");
    fs::write(
        &obs_case_collision_array,
        json!([
            {"frame": 6, "label": "Shot", "capture": true},
            {"frame": 12, "label": "shot", "capture": true}
        ])
        .to_string(),
    )
    .expect("write colliding capture array");

    let obs_case_collision_manifest = fixture
        .checkout
        .dir
        .join("obs-case-collision-manifest.json");
    fs::write(
        &obs_case_collision_manifest,
        json!({
            "tape_sha256": tape_sha,
            "requests": [
                {"frame": 6, "label": "Shot", "capture": true},
                {"frame": 6, "label": "shot", "capture": true}
            ]
        })
        .to_string(),
    )
    .expect("write colliding capture manifest");

    let obs_long_label_array = fixture.checkout.dir.join("obs-long-label-array.json");
    fs::write(
        &obs_long_label_array,
        json!([{"frame": 6, "label": "a".repeat(252), "capture": true}]).to_string(),
    )
    .expect("write overlong capture array");

    let obs_long_label_manifest = fixture.checkout.dir.join("obs-long-label-manifest.json");
    fs::write(
        &obs_long_label_manifest,
        json!({
            "tape_sha256": tape_sha,
            "requests": [{"frame": 6, "label": "b".repeat(252), "capture": true}]
        })
        .to_string(),
    )
    .expect("write overlong capture manifest");

    let cases: &[(&str, &[&str])] = &[
        ("render-capture", &["--render-capture"]),
        ("xvfb-run-bin", &["--xvfb-run-bin", "/bin/sh"]),
        ("library", &["--library", fake_library_str]),
        ("exit-leaks-bin", &["--exit-leaks-bin", "/bin/sh"]),
        ("rss-every", &["--rss-every", "2500"]),
        ("rss-warmup-frames", &["--rss-warmup-frames", "5000"]),
        ("rss-object-bound", &["--rss-object-bound", "20"]),
        ("rss-probe-save", &["--rss-probe-save", probe_str]),
        (
            "rss-bound-full",
            &[
                "--rss-every",
                "2500",
                "--rss-warmup-frames",
                "5000",
                "--rss-bound-mb",
                "16",
                "--rss-probe-save",
                probe_str,
            ],
        ),
        (
            "obs-capture-case-collision-array",
            &["--observations", obs_case_collision_array.to_str().unwrap()],
        ),
        (
            "obs-capture-case-collision-manifest",
            &[
                "--observations",
                obs_case_collision_manifest.to_str().unwrap(),
            ],
        ),
        (
            "obs-capture-label-too-long-array",
            &["--observations", obs_long_label_array.to_str().unwrap()],
        ),
        (
            "obs-capture-label-too-long-manifest",
            &["--observations", obs_long_label_manifest.to_str().unwrap()],
        ),
        ("zero-timeout", &["--timeout", "0"]),
        ("zero-stop-at", &["--stop-at", "0"]),
        ("bad-expect-cell", &["--expect-cell", "12,bad"]),
    ];

    for (name, extra) in cases {
        let out = fixture.checkout.dir.join(format!("refused-{name}"));
        let output = fixture
            .base_command()
            .arg("--bevy-host")
            .arg(&guard_host)
            .arg("--pack")
            .arg(&fixture.pack)
            .arg("--tape")
            .arg(&fixture.tape)
            .arg("--out")
            .arg(&out)
            .args(*extra)
            .output()
            .expect("run refusal case");
        assert_eq!(
            output.status.code(),
            Some(2),
            "case={name} stderr={}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            !output.stderr.is_empty(),
            "case={name}: refusal must report reason on stderr"
        );
        assert!(!out.exists(), "case={name} must not create --out");
    }

    // Existing --out directory is refused without touching its contents.
    let existing = fixture.checkout.dir.join("existing-out");
    fs::create_dir(&existing).expect("create existing --out");
    let sentinel = existing.join("keep.txt");
    fs::write(&sentinel, b"keep").expect("write sentinel");
    let existed = fixture
        .base_command()
        .arg("--bevy-host")
        .arg(&guard_host)
        .arg("--pack")
        .arg(&fixture.pack)
        .arg("--tape")
        .arg(&fixture.tape)
        .arg("--out")
        .arg(&existing)
        .output()
        .expect("run existing --out");
    assert_eq!(existed.status.code(), Some(2));
    assert_eq!(fs::read(&sentinel).unwrap(), b"keep");

    // Empty pack directory (missing manifest.json) is refused before --out.
    let empty_pack = fixture.checkout.dir.join("empty-pack");
    fs::create_dir(&empty_pack).expect("create empty pack");
    let out_bad_pack = fixture.checkout.dir.join("refused-empty-pack");
    let bad_pack = fixture
        .base_command()
        .arg("--bevy-host")
        .arg(&guard_host)
        .arg("--pack")
        .arg(&empty_pack)
        .arg("--tape")
        .arg(&fixture.tape)
        .arg("--out")
        .arg(&out_bad_pack)
        .output()
        .expect("run empty pack");
    assert_eq!(bad_pack.status.code(), Some(2));
    assert!(!out_bad_pack.exists());

    assert!(!guard_marker.exists(), "guard host must not be invoked");
    assert!(
        !fixture.lock_file.exists(),
        "refusals must not acquire lock"
    );
    fixture.assert_no_decoys_invoked();
}
