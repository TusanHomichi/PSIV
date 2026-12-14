//! Focused unit tests for host-binary internals (recheck hook, path display,
//! env switch parsing, and typed request validation).

use std::fs;
use std::path::Path;

use psiv_testkit::scratch_dir;
use sha2::{Digest, Sha256};

use super::build::HostBuild;
use super::ensure::{RebuildPolicy, ensure_with_rebuild_and_log, rebuilding_allowed_from_value};
use super::error::HostBinaryError;
use super::fingerprint::{FINGERPRINT_SCHEME, SourceFingerprint, display_path, source_fingerprint};
use super::launch::RamPatchSpec;
use super::{HostConfig, NO_REBUILD_ENV, SOURCES};

#[test]
fn rebuild_switch_reads_all_documented_spellings() {
    for value in ["1", "yes", "true", "on", " TRUE ", "  Yes\t", "ON"] {
        assert!(
            !rebuilding_allowed_from_value(Some(value)),
            "expected {value:?} to refuse rebuilds"
        );
    }
    for value in ["", "0", "no", "false", "off", "maybe", "  "] {
        assert!(
            rebuilding_allowed_from_value(Some(value)),
            "expected {value:?} to allow rebuilds"
        );
    }
    assert!(rebuilding_allowed_from_value(None));
}

#[test]
fn fingerprint_matches_explicit_sha256_v1_wire_format() {
    let dir = scratch_dir("oracle-fp-wire");
    let host = dir.join("host");
    fs::create_dir_all(&host).expect("create host dir");
    fs::write(host.join("b.c"), b"second").expect("write b.c");
    fs::write(host.join("a.h"), b"first").expect("write a.h");
    fs::write(host.join("notes.txt"), b"ignored").expect("write ignored");
    fs::write(host.join(".c"), b"dotfile ignored").expect("write dotfile");
    fs::create_dir(host.join("nested.c")).expect("create dir named .c");

    let mut expected = Sha256::new();
    expected.update(FINGERPRINT_SCHEME);
    expected.update(b"a.h\x005\0first");
    expected.update(b"b.c\x006\0second");
    let hex: String = expected
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();

    let got = source_fingerprint(&host).expect("fingerprint succeeds");
    assert_eq!(got.as_str(), hex);
}

#[test]
fn fingerprint_separates_file_boundaries() {
    let dir = scratch_dir("oracle-fp-boundary");
    let left = dir.join("left");
    let right = dir.join("right");
    fs::create_dir_all(&left).expect("create left");
    fs::create_dir_all(&right).expect("create right");

    fs::write(left.join("a.c"), b"ab").expect("write left a");
    fs::write(left.join("b.c"), b"c").expect("write left b");

    fs::write(right.join("a.c"), b"a").expect("write right a");
    fs::write(right.join("b.c"), b"bc").expect("write right b");

    assert_ne!(
        source_fingerprint(&left).expect("left fp"),
        source_fingerprint(&right).expect("right fp")
    );
}

#[test]
fn display_path_relativizes_nonexistent_leaf_inside_repo() {
    let dir = scratch_dir("oracle-display");
    let root = dir.join("repo");
    fs::create_dir_all(root.join("oracle")).expect("create oracle dir");
    let absent_binary = root.join("oracle/bin/psiv_oracle");
    assert_eq!(
        Path::new(&display_path(&absent_binary, Some(&root))),
        Path::new("oracle/bin/psiv_oracle")
    );

    let outside = dir.join("elsewhere/host");
    assert_eq!(
        display_path(&outside, Some(&root)),
        outside.display().to_string()
    );
}

#[test]
fn source_fingerprint_parse_rejects_malformed_digests() {
    let valid = "0123456789abcdef".repeat(4);
    assert!(SourceFingerprint::parse(valid).is_ok());
    for bad in [
        "",
        "unknown",
        &"0123456789ABCDEF".repeat(4),
        &"0".repeat(63),
        &"0".repeat(65),
        &format!("{}g", "0".repeat(63)),
    ] {
        assert!(
            SourceFingerprint::parse(bad).is_err(),
            "expected {bad:?} to be rejected"
        );
    }
}

#[test]
fn ram_patch_spec_parses_valid_and_rejects_malformed_inputs() {
    let ok = RamPatchSpec::parse("7200:FFFFECA8:8021").expect("valid patch");
    assert_eq!(ok.frame(), 7200);
    assert_eq!(ok.address(), 0xFFFF_ECA8);
    assert_eq!(ok.as_str(), "7200:FFFFECA8:8021");

    for bad in [
        "",
        "7200:FFFFECA8",
        "7200:FFFFECA8:8021:extra",
        "-1:FFFFECA8:80",
        "abc:FFFFECA8:80",
        "7200::80",
        "7200:123456789:80",
        "7200:ZZZZ:80",
        "7200:FFFFECA8:",
        "7200:FFFFECA8:8",
        "7200:FFFFECA8:80;id",
        "7200:FFFFECA8:GG",
    ] {
        assert!(
            RamPatchSpec::parse(bad).is_err(),
            "expected malformed patch {bad:?} to be rejected"
        );
    }
}

#[test]
fn ensure_reports_error_when_rebuild_leaves_binary_stale() {
    let dir = scratch_dir("oracle-still-stale");
    let host = dir.join("host");
    fs::create_dir_all(&host).expect("create host dir");
    fs::write(
        host.join("psiv_oracle.c"),
        b"int main(void) { return 0; }\n",
    )
    .expect("write c");

    let binary = dir.join("bin/psiv_oracle");
    let config = HostConfig::new(binary, &host).with_rebuild(RebuildPolicy::Allow);
    let expected = source_fingerprint(&host).expect("fingerprint");

    let mut log = Vec::new();
    let err = ensure_with_rebuild_and_log(
        &config,
        |cfg| {
            // Simulate a broken rebuild that succeeds without installing a matching binary.
            Ok(HostBuild {
                binary: cfg.binary.clone(),
                fingerprint: expected.clone(),
                source_count: SOURCES.len(),
            })
        },
        &mut log,
    )
    .expect_err("must fail post-rebuild verification");

    assert!(matches!(
        err,
        HostBinaryError::StillStaleAfterRebuild { .. }
    ));
    let msg = err.to_string();
    assert!(msg.contains(expected.as_str()), "message: {msg}");
    assert!(msg.contains("after a rebuild"), "message: {msg}");
    let stderr = String::from_utf8(log).expect("utf8 log");
    assert!(stderr.contains("oracle: rebuilding the host;"), "{stderr}");
    assert!(stderr.contains("host built:"), "{stderr}");
}

#[test]
fn stale_error_display_names_env_var_and_both_fingerprints() {
    let dir = scratch_dir("oracle-stale-display");
    let host = dir.join("host");
    fs::create_dir_all(&host).expect("create host dir");
    fs::write(host.join("psiv_oracle.c"), b"/* source */\n").expect("write c");

    let config = HostConfig::new(dir.join("bin/psiv_oracle"), &host)
        .with_repo_root(dir.path())
        .with_rebuild(RebuildPolicy::Refuse);
    let err = config.ensure().expect_err("refuse missing binary");
    assert!(err.is_stale_host());
    let msg = err.to_string();
    assert!(msg.contains(NO_REBUILD_ENV), "message: {msg}");
    assert!(
        msg.contains(source_fingerprint(&host).expect("fp").as_str()),
        "message: {msg}"
    );
    assert!(!Path::new(&config.binary).exists());
}
