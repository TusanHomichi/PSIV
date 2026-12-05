use super::pack_load_problem;
use psiv_data::{DataError, GameData};
use std::path::Path;

fn retained_error(pack: &Path) -> DataError {
    let error = GameData::load(pack).expect_err("defective pack");
    let original = error.to_string();
    // Both the Godot log and setup screen receive this unmodified diagnostic.
    assert_eq!(pack_load_problem(pack, &error), Some(original));
    error
}

#[test]
fn absent_pack_is_quiet() {
    let scratch = psiv_testkit::scratch_dir("pack-load-absent");
    let pack = scratch.join("runtime-pack");
    let error = GameData::load(&pack).unwrap_err();
    assert!(matches!(&error, DataError::Io { source, .. }
        if source.kind() == std::io::ErrorKind::NotFound));
    assert_eq!(pack_load_problem(&pack, &error), None);
}

#[test]
fn existing_pack_without_manifest_reports_the_missing_file() {
    let scratch = psiv_testkit::scratch_dir("pack-load-manifest-missing");
    let error = retained_error(&scratch);
    assert_eq!(error.path(), Some(scratch.join("manifest.json").as_path()));
}

#[test]
fn malformed_manifest_reports_the_parse_error() {
    let scratch = psiv_testkit::scratch_dir("pack-load-malformed");
    std::fs::write(scratch.join("manifest.json"), "{").unwrap();
    assert!(matches!(retained_error(&scratch), DataError::Json { .. }));
}

#[test]
fn missing_pack_content_reports_the_missing_file() {
    let scratch = psiv_testkit::scratch_dir("pack-load-content-missing");
    let manifest = serde_json::json!({
        "format_version": psiv_data::PACK_FORMAT_VERSION,
        "rom": {"sha256": "0".repeat(64), "size_bytes": 3145728},
        "maps": [{"id": 16, "json": "maps/missing.json", "png": "maps/missing.png",
                  "width_cells": 1, "height_cells": 1, "width_pixels": 16, "height_pixels": 16}],
        "skipped": [],
        "unpacked_warp_targets": []
    });
    std::fs::write(scratch.join("manifest.json"), manifest.to_string()).unwrap();
    let error = retained_error(&scratch);
    assert_eq!(
        error.path(),
        Some(scratch.join("maps/missing.json").as_path())
    );
    assert!(matches!(error, DataError::Io { source, .. }
        if source.kind() == std::io::ErrorKind::NotFound));
}

#[cfg(unix)]
#[test]
fn permission_probe_failure_retains_the_original_error() {
    use std::os::unix::fs::PermissionsExt;

    let scratch = psiv_testkit::scratch_dir("pack-load-permission");
    let parent = scratch.join("blocked");
    let pack = parent.join("runtime-pack");
    std::fs::create_dir_all(&pack).unwrap();
    std::fs::write(pack.join("manifest.json"), "{}").unwrap();
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o000)).unwrap();
    let probe = std::fs::symlink_metadata(&pack);
    let error = GameData::load(&pack).unwrap_err();
    let problem = pack_load_problem(&pack, &error);
    // Restore traversal before assertions so a failing test can still clean up.
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(
        probe.unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
    assert!(matches!(&error, DataError::Io { source, .. }
        if source.kind() == std::io::ErrorKind::PermissionDenied));
    assert_eq!(problem, Some(error.to_string()));
}

#[cfg(unix)]
#[test]
fn symlink_loop_probe_failure_retains_the_original_error() {
    let scratch = psiv_testkit::scratch_dir("pack-load-loop");
    let parent = scratch.join("loop");
    std::os::unix::fs::symlink("loop", &parent).unwrap();
    let pack = parent.join("runtime-pack");
    let probe = std::fs::symlink_metadata(&pack).unwrap_err();
    let error = retained_error(&pack);
    assert!(matches!(error, DataError::Io { source, .. }
        if source.raw_os_error() == probe.raw_os_error()));
}

#[cfg(unix)]
#[test]
fn dangling_pack_link_reports_the_original_error() {
    let scratch = psiv_testkit::scratch_dir("pack-load-dangling");
    let pack = scratch.join("runtime-pack");
    std::os::unix::fs::symlink("gone", &pack).unwrap();
    retained_error(&pack);
}
