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

/// Packs an older build wrote, made from the checkout's pack by linking it
/// and editing a few files, so these run only where it has been built.
#[cfg(unix)]
mod stale {
    use super::boot_folder;
    use super::{DataError, GameData, Path, pack_load_problem};
    use crate::install::{Install, ModSourceMode, StartupPack};
    use crate::test_support::{overlay_manifest, runtime_pack as real_pack};
    use psiv_data::mods::init_mod_dir;

    type Edit = fn(&mut serde_json::Value);

    /// `pack` linked into `dest` entry by entry, except the JSON files `edits`
    /// names (paths relative to the pack), which are copied with the edit
    /// applied: a pack another build wrote, without copying the whole pack.
    fn edited_copy(pack: &Path, dest: &Path, edits: &[(&str, Edit)]) {
        std::fs::create_dir_all(dest).unwrap();
        for entry in std::fs::read_dir(pack).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name().into_string().unwrap();
            let (from, to) = (entry.path(), dest.join(&name));
            let nested: Vec<(&str, Edit)> = edits
                .iter()
                .filter_map(|(path, edit)| {
                    Some((path.strip_prefix(&name)?.strip_prefix('/')?, *edit))
                })
                .collect();
            if let Some((_, edit)) = edits.iter().find(|(path, _)| *path == name) {
                let mut value: serde_json::Value =
                    serde_json::from_slice(&std::fs::read(&from).unwrap()).unwrap();
                edit(&mut value);
                std::fs::write(&to, value.to_string()).unwrap();
            } else if nested.is_empty() {
                std::os::unix::fs::symlink(&from, &to).unwrap();
            } else {
                edited_copy(&from, &to, &nested);
            }
        }
    }

    /// Command art as a build before the mounted battle art wrote it.
    fn without_mounted_art(art: &mut serde_json::Value) {
        let art = art.as_object_mut().unwrap();
        assert!(art.remove("mounted_window").is_some());
        assert!(art.remove("vehicle_panels").is_some());
    }

    /// The shape a v1.1.0 install's pack has: pack format 2, and command art
    /// without the mounted battle's window art and vehicle panels.
    const V1_1_0: [(&str, Edit); 2] = [
        ("manifest.json", |manifest| {
            manifest["format_version"] = 2.into()
        }),
        ("battle/art/command_ui.json", |art| {
            art["format_version"] = 2.into();
            without_mounted_art(art);
        }),
    ];

    /// A current-format pack whose command art lacks the mounted battle art.
    const NO_MOUNTED_ART: [(&str, Edit); 1] = [("battle/art/command_ui.json", without_mounted_art)];

    /// The startup load's error for `pack`, which setup shows the player.
    fn startup_problem(pack: &Path) -> (DataError, String) {
        let error = StartupPack::load(&psiv_data::PackOverlay::base(pack), None)
            .err()
            .expect("the startup load refuses a stale pack");
        let problem = pack_load_problem(pack, &error).expect("a present pack's problem is shown");
        assert!(problem.contains("ebuild the pack"), "{problem}");
        (error, problem)
    }

    #[test]
    fn a_pack_an_older_release_built_goes_to_setup_before_the_title() {
        let Some(real) = real_pack() else {
            return;
        };
        let scratch = psiv_testkit::scratch_dir("pack-load-stale");
        let v1_1_0 = scratch.join("v1.1.0");
        edited_copy(&real, &v1_1_0, &V1_1_0);
        let (error, _) = startup_problem(&v1_1_0);
        assert!(
            matches!(
                error,
                DataError::FormatVersion {
                    found: 2,
                    expected: psiv_data::PACK_FORMAT_VERSION,
                }
            ),
            "{error}"
        );

        // Its game data alone loads: the check that used to be the whole startup
        // load passes, and the run quit later, when battles were configured.
        let partial = scratch.join("partial");
        edited_copy(&real, &partial, &NO_MOUNTED_ART);
        GameData::load(&partial).expect("game data without command art loads");
        let (error, problem) = startup_problem(&partial);
        assert!(
            matches!(
                error,
                DataError::ManifestMismatch {
                    field: "mounted_window",
                    ..
                }
            ),
            "{error}"
        );
        assert!(problem.contains("battle/art/command_ui.json"), "{problem}");
    }

    /// A mod in `install`'s mods folder, as `mod init` writes one, with
    /// `patches` (paths relative to `patches/`) as its edits.
    fn install_mod(install: &Install, id: &str, patches: &[(&str, &str)]) {
        let root = install.mods_dir().join(id);
        init_mod_dir(&root, &overlay_manifest(id, &serde_json::json!({}))).unwrap();
        for (path, text) in patches {
            let path = root.join("patches").join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
    }

    #[test]
    fn a_stale_base_pack_with_mods_goes_to_setup_and_a_good_one_blames_the_mod() {
        let Some(real) = real_pack() else {
            return;
        };
        // An enabled mod a v1.1.0 player already had: nothing wrong with it.
        let scratch = psiv_testkit::scratch_dir("pack-load-stale-mods");
        let install = Install::Checkout {
            root: scratch.to_path_buf(),
        };
        install_mod(&install, "fine", &[]);
        for (name, edits) in [("v1.1.0", &V1_1_0[..]), ("partial", &NO_MOUNTED_ART[..])] {
            let base = scratch.join(name);
            edited_copy(&real, &base, edits);
            let boot = boot_folder(&install, &base).unwrap_or_else(|failure| {
                panic!("{name}: the base, not the mod, is stale: {}", failure.error)
            });
            assert!(boot.validated.is_none(), "{name}");
            assert!(boot.overlay.active_packs().is_empty(), "{name}");
            assert_eq!(boot.overlay.base_pack(), base.as_path(), "{name}");
            assert_eq!(
                boot.source,
                ModSourceMode::Directory {
                    mods_dir: install.mods_dir()
                }
            );
        }

        // Over a pack the run can start from, a mod that breaks the command art
        // is still the mod's error, for the mod error screen to name.
        let scratch = psiv_testkit::scratch_dir("pack-load-broken-mod");
        let install = Install::Checkout {
            root: scratch.to_path_buf(),
        };
        install_mod(
            &install,
            "broken-art",
            &[(
                "battle/art/command_ui.json",
                r#"{"mounted_window": {"line_2_fill": 65535}}"#,
            )],
        );
        let error = boot_folder(&install, &real)
            .expect_err("a mod breaking a good pack's command art is refused")
            .error;
        assert_eq!(error.mod_id, "broken-art", "{error}");
        assert!(error.to_string().contains("mounted_window"), "{error}");
    }

    #[test]
    fn current_version_mod_over_stale_base_pack_goes_to_setup_not_mod_error() {
        let Some(real) = real_pack() else {
            return;
        };
        // A valid current-version mod passes manifest discovery and fails inside
        // PackOverlay::load_validated when the base pack is stale; the fallback
        // base-pack probe must still attribute the failure to the base pack.
        let scratch = psiv_testkit::scratch_dir("pack-load-current-mod-stale-base");
        let install = Install::Checkout {
            root: scratch.to_path_buf(),
        };
        install_mod(
            &install,
            "current-mod",
            &[("battle/enemies.json", r#"{"enemies": {"10": {"hp": 99}}}"#)],
        );
        let partial = scratch.join("partial");
        edited_copy(&real, &partial, &NO_MOUNTED_ART);
        let boot = boot_folder(&install, &partial).unwrap_or_else(|failure| {
            panic!("stale base must not blame current mod: {}", failure.error)
        });
        assert!(boot.validated.is_none());
        assert!(boot.overlay.active_packs().is_empty());

        // Same valid mod over the healthy base pack succeeds in a single pass.
        let ok_boot = boot_folder(&install, &real).unwrap_or_else(|failure| {
            panic!("valid mod over healthy base must load: {}", failure.error)
        });
        assert!(ok_boot.validated.is_some());
        assert_eq!(ok_boot.overlay.active_packs().len(), 1);
        assert_eq!(ok_boot.overlay.active_packs()[0].id.as_str(), "current-mod");
    }
}

#[test]
fn broken_base_pack_attribution_works_without_real_pack() {
    let scratch = psiv_testkit::scratch_dir("pack-load-broken-base-synthetic");
    let install = crate::install::Install::Checkout {
        root: scratch.to_path_buf(),
    };
    crate::test_support::install_mod(&install.mods_dir(), "valid-mod", &[]);
    let broken_base = scratch.join("broken-base");
    std::fs::create_dir_all(&broken_base).unwrap();
    std::fs::write(broken_base.join("manifest.json"), "{broken").unwrap();

    let boot = boot_folder(&install, &broken_base).unwrap_or_else(|failure| {
        panic!(
            "broken base pack must not blame valid mod: {}",
            failure.error
        )
    });
    assert!(boot.validated.is_none());
    assert!(boot.overlay.active_packs().is_empty());
}

/// Boots `install`'s mods folder over `base` with no saved entries.
fn boot_folder(
    install: &crate::install::Install,
    base: &Path,
) -> Result<crate::mod_boot::ModBoot, Box<crate::mod_boot::ModBootFailure>> {
    let source = crate::install::ModSourceMode::Directory {
        mods_dir: install.mods_dir(),
    };
    let folder = crate::mod_boot::folder_catalog(install, base);
    crate::mod_boot::boot(source, folder, base, &psiv_data::ModSettings::default())
}
