use super::*;
use std::time::UNIX_EPOCH;

#[test]
fn unreadable_route_evidence_fails_even_with_a_completed_report() {
    let out = psiv_testkit::scratch_dir("bad-route-artifact");
    let route = out.join("route");
    fs::create_dir(&route).unwrap();
    fs::write(route.join("report.json"), br#"{"result":"completed"}"#).unwrap();
    let mut failures = Vec::new();
    let facts = route_facts(&out, &mut failures);
    assert!(failures.is_empty());
    assert_eq!(facts.result.as_deref(), Some("completed"));
    // Directories in place of files reliably fail, even as root.
    for file in [route.join("run.tape"), out.join("route.log")] {
        fs::create_dir(&file).unwrap();
        let facts = route_facts(&out, &mut failures);
        assert_eq!(facts.result.as_deref(), Some("completed"));
        assert_eq!(failures.len(), 1);
        assert!(failures[0].contains(&file.display().to_string()));
        fs::remove_dir(file).unwrap();
        failures.clear();
    }
}

#[test]
fn utc_stamp_formats_epoch_and_leap_day() {
    assert_eq!(utc_stamp(UNIX_EPOCH), "19700101T000000Z");
    // 2024-02-29T23:59:59Z = 1709251199 seconds since Unix epoch.
    let leap = UNIX_EPOCH + Duration::from_secs(1_709_251_199);
    assert_eq!(utc_stamp(leap), "20240229T235959Z");
}

#[test]
fn tenths_rounds_without_floats() {
    assert_eq!(tenths(Duration::from_millis(0)).to_string(), "0.0");
    assert_eq!(tenths(Duration::from_millis(49)).to_string(), "0.0");
    assert_eq!(tenths(Duration::from_millis(50)).to_string(), "0.1");
    assert_eq!(tenths(Duration::from_millis(1_250)).to_string(), "1.3");
}

#[test]
fn extract_named_receipt_takes_last_receipt_or_summary() {
    assert_eq!(extract_named_receipt("no receipt here\n"), None);
    assert_eq!(extract_named_receipt("receipt= trailing space\n"), None);
    assert_eq!(
        extract_named_receipt("resume check: summary=build/resume/a\n"),
        Some("build/resume/a".to_owned())
    );
    assert_eq!(
        extract_named_receipt("first receipt=build/a/1\nsecond summary=build/b/2\n"),
        Some("build/b/2".to_owned())
    );
    assert_eq!(
        extract_named_receipt("summary=build/a/1 receipt=build/b/2 done\n"),
        Some("build/b/2".to_owned())
    );
}

#[test]
fn parse_chapter_frames_matches_only_anchored_chapter_lines() {
    assert_eq!(
        parse_chapter_frames("chapter one: 10 frames, 0 battles"),
        Some(10)
    );
    assert_eq!(parse_chapter_frames("chapter ch-02_a: 0 frames"), Some(0));
    assert_eq!(parse_chapter_frames("  chapter one: 10 frames"), None);
    assert_eq!(parse_chapter_frames("chapter one two: 10 frames"), None);
    assert_eq!(parse_chapter_frames("chapter : 10 frames"), None);
    assert_eq!(parse_chapter_frames("chapter one: x frames"), None);
}

#[test]
fn release_binaries_honor_custom_target_dir_and_default() {
    let campaign_exe = format!("psiv-campaign{}", env::consts::EXE_SUFFIX);
    let verify_exe = format!("psiv-native-verify{}", env::consts::EXE_SUFFIX);
    let gate_exe = format!("psiv-gate{}", env::consts::EXE_SUFFIX);

    assert_eq!(
        campaign_binary(None),
        PathBuf::from("rust")
            .join("target")
            .join("release")
            .join(&campaign_exe)
    );
    assert_eq!(
        campaign_binary(Some(Path::new(""))),
        PathBuf::from("rust")
            .join("target")
            .join("release")
            .join(&campaign_exe)
    );
    assert_eq!(
        campaign_binary(Some(Path::new("target with spaces"))),
        PathBuf::from("target with spaces")
            .join("release")
            .join(&campaign_exe)
    );
    assert_eq!(
        native_verify_binary(Some(Path::new("target with spaces"))),
        PathBuf::from("target with spaces")
            .join("release")
            .join(&verify_exe)
    );
    assert_eq!(
        gate_binary(Some(Path::new("target with spaces"))),
        PathBuf::from("target with spaces")
            .join("release")
            .join(&gate_exe)
    );
}

#[test]
fn spawn_error_code_distinguishes_not_found_and_other() {
    assert_eq!(
        spawn_error_code(&io::Error::new(io::ErrorKind::NotFound, "missing")),
        127
    );
    assert_eq!(
        spawn_error_code(&io::Error::new(io::ErrorKind::PermissionDenied, "denied")),
        126
    );
}

#[test]
fn resolve_binary_override_validates_files_and_refuses_bad_values() {
    let dir = psiv_testkit::scratch_dir("candidate-override");
    let root = dir.path();

    assert_eq!(
        resolve_binary_override(root, GATE_BINARY_ENV, None),
        Ok(None)
    );
    assert!(
        resolve_binary_override(root, GATE_BINARY_ENV, Some(OsStr::new("")))
            .unwrap_err()
            .contains("set but empty")
    );
    assert!(
        resolve_binary_override(root, GATE_BINARY_ENV, Some(OsStr::new("   ")))
            .unwrap_err()
            .contains("set but empty")
    );
    assert!(
        resolve_binary_override(root, GATE_BINARY_ENV, Some(OsStr::new("missing-bin")))
            .unwrap_err()
            .contains("not an executable file")
    );
    let subdir = root.join("some-dir");
    fs::create_dir(&subdir).unwrap();
    assert!(
        resolve_binary_override(root, GATE_BINARY_ENV, Some(subdir.as_os_str()))
            .unwrap_err()
            .contains("not an executable file")
    );

    let bin = root.join("tools-bin/custom-gate");
    fs::create_dir_all(bin.parent().unwrap()).unwrap();
    fs::write(&bin, "#!/bin/sh\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(
            resolve_binary_override(root, GATE_BINARY_ENV, Some(bin.as_os_str()))
                .unwrap_err()
                .contains("not an executable file")
        );
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let resolved = resolve_binary_override(
        root,
        GATE_BINARY_ENV,
        Some(OsStr::new("tools-bin/custom-gate")),
    )
    .expect("valid relative override")
    .expect("some path");
    assert_eq!(resolved, std::path::absolute(&bin).unwrap());
}

#[test]
fn display_command_and_steps_wire_native_binaries_and_overrides() {
    let list = steps(
        Path::new("build/candidate/20261212T000000Z-abcdef0"),
        Some(Path::new("target dir/with spaces")),
        Path::new("/tmp/psiv check/psiv-check"),
        None,
        None,
    );
    let run = Path::new("psiv-candidate").join("20261212T000000Z-abcdef0");
    let target = Path::new("target dir/with spaces").join(&run);
    assert_eq!(
        list[0].display_command(),
        format!(
            "CARGO_BUILD_JOBS=2 CARGO_BUILD_BUILD_DIR='target dir/with spaces' CARGO_TARGET_DIR='target dir/with spaces' cargo build --release --locked --manifest-path rust/Cargo.toml -p psiv-campaign -p psiv-native-verify -p psiv-gate --target-dir '{}' --message-format=json-render-diagnostics",
            target.display()
        )
    );
    let campaign = target
        .join("release")
        .join(format!("psiv-campaign{}", env::consts::EXE_SUFFIX));
    let verify = target
        .join("release")
        .join(format!("psiv-native-verify{}", env::consts::EXE_SUFFIX));
    let gate = target
        .join("release")
        .join(format!("psiv-gate{}", env::consts::EXE_SUFFIX));
    assert!(
        list[1]
            .display_command()
            .starts_with(&format!("'{}' run ", campaign.display()))
    );
    assert!(
        list[3]
            .display_command()
            .starts_with("'/tmp/psiv check/psiv-check' issues --cache ")
    );
    assert_eq!(
        list[4].display_command(),
        format!("'{}' flash-attack", verify.display())
    );
    assert_eq!(
        list[5].display_command(),
        format!("'{}' gate --wait", gate.display())
    );

    // Explicit overrides skip building those packages and wire overrides directly.
    let overridden = steps(
        Path::new("build/candidate/20261212T000000Z-abcdef0"),
        None,
        Path::new("/tmp/psiv-check"),
        Some(Path::new("/opt/gate bin/psiv-gate")),
        Some(Path::new("/opt/verify bin/psiv-native-verify")),
    );
    assert_eq!(
        overridden[0].display_command(),
        format!(
            "CARGO_BUILD_JOBS=2 CARGO_BUILD_BUILD_DIR=rust/target cargo build --release --locked --manifest-path rust/Cargo.toml -p psiv-campaign --target-dir {} --message-format=json-render-diagnostics",
            Path::new("rust/target").join(&run).display()
        )
    );
    assert_eq!(
        overridden[4].display_command(),
        "'/opt/verify bin/psiv-native-verify' flash-attack --gate-bin '/opt/gate bin/psiv-gate'"
    );
    assert_eq!(
        overridden[5].display_command(),
        "'/opt/gate bin/psiv-gate' gate --wait"
    );
}
