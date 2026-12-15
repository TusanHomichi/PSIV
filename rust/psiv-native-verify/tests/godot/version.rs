//! Unit and contract tests for `required_version`, `GodotVersion`,
//! `reported_version`, and `same_version`.

use std::str::FromStr;

use psiv_native_verify::godot::{
    GodotVersion, ReportedVersion, VERSION_FILE, reported_version, required_version, same_version,
};

use crate::helpers::FakeGodotFixture;

#[test]
fn required_version_reads_two_and_three_part_versions_with_whitespace() {
    let fixture = FakeGodotFixture::new("godot-ver-ok");
    let three = required_version(&fixture.version_file).expect("parse 4.7.1");
    assert_eq!(three.as_str(), "4.7.1");
    assert_eq!(three.major(), 4);
    assert_eq!(three.minor(), 7);
    assert_eq!(three.patch(), Some(1));
    assert_eq!(three.normalized_triple(), (4, 7, 1));
    assert_eq!(three.to_string(), "4.7.1");

    fixture.set_pinned_version("  4.7 \r\n");
    let two = required_version(&fixture.version_file).expect("parse 4.7");
    assert_eq!(two.as_str(), "4.7");
    assert_eq!(two.patch(), None);
    assert_eq!(two.normalized_triple(), (4, 7, 0));

    let zero = GodotVersion::from_str("4.7.0").expect("parse 4.7.0");
    assert!(two.same_release(&zero));
    assert!(!three.same_release(&zero));
}

#[test]
fn required_version_rejects_missing_unreadable_and_malformed_files() {
    let fixture = FakeGodotFixture::new("godot-ver-bad");
    let missing = fixture.dir.join("does-not-exist");
    let err = required_version(&missing).expect_err("missing version file");
    assert!(
        err.message()
            .contains("cannot read the pinned Godot version:"),
        "unexpected error: {err}"
    );

    for bad in [
        "",
        "   \n",
        "4",
        "4.7.x",
        "4.7.1\n4.7.2",
        "v4.7.1",
        "4.7.1.0",
    ] {
        fixture.set_pinned_version(bad);
        let err = required_version(&fixture.version_file).expect_err("malformed version");
        assert!(
            err.message().contains("must hold one version"),
            "input {bad:?} produced unexpected error: {err}"
        );
    }

    let non_utf8 = fixture.write_file("bad-utf8", &[0xff, 0xfe, 0x00]);
    let err = required_version(&non_utf8).expect_err("non-utf8 version file");
    assert!(
        err.message()
            .contains("cannot read the pinned Godot version:"),
        "unexpected error: {err}"
    );
}

#[test]
fn tracked_repo_version_file_parses() {
    let tracked = psiv_testkit::repo_root().join(VERSION_FILE);
    let parsed = required_version(&tracked).expect("tracked .godot-version parses");
    assert!(parsed.major() >= 4, "unexpected major version: {parsed}");
}

#[test]
fn reported_version_parses_stable_dot_zero_prerelease_and_rejects_noise() {
    assert_eq!(
        reported_version("4.7.1.stable.official.a13da4feb\n"),
        Some(ReportedVersion {
            version: "4.7.1".to_owned(),
            status: "stable".to_owned(),
        })
    );
    assert_eq!(
        reported_version("4.7.stable.official.abc extra info\n"),
        Some(ReportedVersion {
            version: "4.7".to_owned(),
            status: "stable".to_owned(),
        })
    );
    let rc = reported_version("4.7.1.rc1.official.x").expect("parse rc1");
    assert_eq!(rc.version, "4.7.1");
    assert_eq!(rc.status, "rc1");
    assert!(!rc.is_stable());
    assert_eq!(rc.status_label(), "rc1");

    let unlabelled = reported_version("4.7.1").expect("parse unlabelled");
    assert_eq!(unlabelled.version, "4.7.1");
    assert_eq!(unlabelled.status, "");
    assert_eq!(unlabelled.status_label(), "with no build status");

    for noise in [
        "",
        "   \n",
        "Godot Engine",
        "4",
        "4.stable.official",
        ".4.7.1",
    ] {
        assert_eq!(
            reported_version(noise),
            None,
            "expected None for noise {noise:?}"
        );
    }
}

#[test]
fn same_version_handles_dot_zero_and_rejects_mismatches_or_malformed_inputs() {
    assert!(same_version("4.7", "4.7.0"));
    assert!(same_version("4.7.0", "4.7"));
    assert!(same_version("4.7.1", "4.7.1"));

    assert!(!same_version("4.7.1", "4.7.2"));
    assert!(!same_version("4.7.1", "4.7.10"));
    assert!(!same_version("4.7.1", "4.6.1"));
    assert!(!same_version("4.7.1", "4.7"));
    assert!(!same_version("4.7.0.1", "4.7.0"));

    // Negative controls: malformed strings must never match as zero-padded triples.
    assert!(!same_version("abc", "0.0.0"));
    assert!(!same_version("", "0.0.0"));
    assert!(!same_version("4", "4.0.0"));
    assert!(!same_version("4.7.x", "4.7.0"));
}
