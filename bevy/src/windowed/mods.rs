//! Explicit read-only mod overlay resolution and directory pinning for `psiv-bevy-window`.
//!
//! `psiv-bevy-window` never discovers or loads ambient `PSIV_MODS` or user
//! `mods/` folders on its own. Callers must pass explicit `--mod <DIR>` or
//! `--mods-dir <DIR>` sources, each of which is validated against symlinks,
//! pack/scratch overlaps, and duplicates before any scratch directory is
//! created, then re-hashed after exit so read-only mod trees cannot be altered.

use std::fs;
use std::path::{Path, PathBuf};

use psiv_data::mods::{MigrationScan, ModCatalog, ModError, Selection, plan_problem};
use psiv_data::{ModSettings, PackOverlay, ValidatedPack};
use psiv_shell::install::ModSourceMode;

use crate::isolation::MountedPack;
use crate::windowed::settings::SettingsModPolicy;

/// Explicit mod overlay source configured for one windowed launch.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum WindowMods {
    /// Unmodified base or sandbox pack (no overlays mounted).
    #[default]
    None,
    /// Explicit ordered mod directories (`--mod <DIR>`), all enabled in order.
    Paths(Vec<PathBuf>),
    /// Explicit mods directory (`--mods-dir <DIR>`), filtered/ordered by `--settings`.
    Folder(PathBuf),
}

/// Canonical read-only mod or mods directory pinned with a pre-run tree digest.
#[derive(Debug, Clone)]
pub(crate) struct PinnedModDir {
    label: &'static str,
    mount: MountedPack,
}

impl PinnedModDir {
    fn pin(
        path: &Path,
        label: &'static str,
        base_mount: &MountedPack,
        scratch_dir: &Path,
    ) -> Result<Self, String> {
        let raw = path.as_os_str();
        if raw.is_empty() {
            return Err(format!("{label} must not be empty"));
        }
        if raw.as_encoded_bytes().contains(&0) {
            return Err(format!("{label} must not contain NUL bytes"));
        }
        let normalized: PathBuf = path.components().collect();
        let meta = fs::symlink_metadata(&normalized)
            .map_err(|e| format!("cannot inspect {label} {}: {e}", path.display()))?;
        if meta.file_type().is_symlink() {
            return Err(format!("{label} must not be a symlink: {}", path.display()));
        }
        if !meta.file_type().is_dir() {
            return Err(format!("{label} must be a directory: {}", path.display()));
        }

        let mount = MountedPack::open(&normalized, label)?;
        base_mount.reject_overlap(mount.canonical(), label, "mounted pack")?;
        mount.reject_overlap(base_mount.canonical(), "mounted pack", label)?;
        let _ = mount.check_fresh_dir(scratch_dir, "scratch directory", label)?;

        Ok(Self { label, mount })
    }

    pub(crate) fn canonical(&self) -> &Path {
        self.mount.canonical()
    }

    pub(crate) fn reject_file_overlap(&self, file_path: &Path, label: &str) -> Result<(), String> {
        self.mount.reject_overlap(file_path, label, self.label)
    }

    pub(crate) fn reject_scratch_overlap(&self, canonical_scratch: &Path) -> Result<(), String> {
        self.mount
            .reject_overlap(canonical_scratch, "scratch directory", self.label)
    }

    pub(crate) fn verify_untouched(&self) -> Result<(), String> {
        self.mount.verify_untouched_labeled(self.label)
    }
}

/// Scanned mod catalog and migration context built before `--settings` and
/// scratch creation.
pub(crate) struct PreparedWindowMods {
    source: ModSourceMode,
    policy: SettingsModPolicy,
    pins: Vec<PinnedModDir>,
    catalog: Option<ModCatalog>,
    migration_scan: MigrationScan,
}

impl PreparedWindowMods {
    pub(crate) fn prepare(
        base_pack: &Path,
        mods: &WindowMods,
        scratch_dir: &Path,
    ) -> Result<Self, String> {
        match mods {
            WindowMods::None => {
                // An installed total-conversion root may ship its own `scenes/`;
                // mount it alone (with zero overlays) so its scenes stay active
                // when launched without mod flags, while keeping ordinary
                // `base`/`sandbox` roots on the direct `PackOverlay::base` path.
                // Inspect `mod.json` without following symlinks so a present
                // but damaged or symlinked descriptor fails closed rather than
                // silently falling back to `PackOverlay::base`.
                let manifest_path = base_pack.join(psiv_data::mods::MOD_MANIFEST_FILE);
                let root_has_extra = ["rules", "themes", "audio_cues", "shaders"]
                    .iter()
                    .any(|dir| fs::symlink_metadata(base_pack.join(dir)).is_ok());
                let catalog = match fs::symlink_metadata(&manifest_path) {
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                        if root_has_extra {
                            let cat = ModCatalog::scan(base_pack, &Selection::Paths(Vec::new()))
                                .map_err(|e| format!("failed to scan pack descriptor: {e}"))?;
                            Some(cat)
                        } else {
                            None
                        }
                    }
                    Err(err) => {
                        return Err(format!(
                            "cannot inspect pack descriptor {}: {err}",
                            manifest_path.display()
                        ));
                    }
                    Ok(_) => {
                        let cat = ModCatalog::scan(base_pack, &Selection::Paths(Vec::new()))
                            .map_err(|e| format!("failed to scan pack descriptor: {e}"))?;
                        (cat.root().kind == psiv_data::mods::PackKind::TotalConversion
                            || root_has_extra)
                            .then_some(cat)
                    }
                };
                Ok(Self {
                    source: ModSourceMode::Unconfigured,
                    policy: SettingsModPolicy::RefuseEnabled,
                    pins: Vec::new(),
                    catalog,
                    migration_scan: MigrationScan::default(),
                })
            }
            WindowMods::Paths(dirs) => {
                if dirs.is_empty() {
                    return Err("explicit --mod list must not be empty".to_owned());
                }
                let base_mount = MountedPack::open(base_pack, "pack directory")?;
                let mut pins: Vec<PinnedModDir> = Vec::with_capacity(dirs.len());
                for dir in dirs {
                    let pinned =
                        PinnedModDir::pin(dir, "--mod directory", &base_mount, scratch_dir)?;
                    for prev in &pins {
                        if prev.canonical() == pinned.canonical() {
                            return Err(format!("duplicate --mod directory: {}", dir.display()));
                        }
                        prev.mount.reject_overlap(
                            pinned.canonical(),
                            "--mod directory",
                            prev.label,
                        )?;
                        pinned.mount.reject_overlap(
                            prev.canonical(),
                            prev.label,
                            "--mod directory",
                        )?;
                    }
                    pins.push(pinned);
                }
                let paths: Vec<PathBuf> =
                    pins.iter().map(|p| p.canonical().to_path_buf()).collect();
                let catalog =
                    ModCatalog::scan(base_mount.canonical(), &Selection::Paths(paths.clone()))
                        .map_err(|e| format!("failed to scan --mod overlays: {e}"))?;
                if let Some(bad) = catalog.unreadable().first() {
                    return Err(bad.error.to_string());
                }
                // Explicit --mod lists ignore ModSettings ordering/toggles, so leave
                // migration_scan empty to prevent mod-free v1/v2 settings from
                // synthesizing enabled_by_default entries during in-memory migration.
                Ok(Self {
                    source: ModSourceMode::ExplicitPaths { paths },
                    policy: SettingsModPolicy::RefuseEnabledConflictWithExplicitPaths,
                    pins,
                    catalog: Some(catalog),
                    migration_scan: MigrationScan::default(),
                })
            }
            WindowMods::Folder(dir) => {
                let base_mount = MountedPack::open(base_pack, "pack directory")?;
                let pinned =
                    PinnedModDir::pin(dir, "--mods-dir directory", &base_mount, scratch_dir)?;
                let mods_dir = pinned.canonical().to_path_buf();
                let catalog =
                    ModCatalog::scan(base_mount.canonical(), &Selection::Folder(mods_dir.clone()))
                        .map_err(|e| format!("failed to scan --mods-dir directory: {e}"))?;
                let migration_scan = catalog.migration_scan();
                Ok(Self {
                    source: ModSourceMode::Directory { mods_dir },
                    policy: SettingsModPolicy::AllowEntries,
                    pins: vec![pinned],
                    catalog: Some(catalog),
                    migration_scan,
                })
            }
        }
    }

    pub(crate) const fn settings_mod_policy(&self) -> SettingsModPolicy {
        self.policy
    }

    pub(crate) const fn migration_scan(&self) -> &MigrationScan {
        &self.migration_scan
    }

    pub(crate) fn reject_file_overlap(&self, file_path: &Path, label: &str) -> Result<(), String> {
        for pin in &self.pins {
            pin.reject_file_overlap(file_path, label)?;
        }
        Ok(())
    }

    pub(crate) fn reject_symlink_inside(
        &self,
        symlink_path: &Path,
        label: &str,
    ) -> Result<(), String> {
        for pin in &self.pins {
            if symlink_path.starts_with(pin.canonical()) {
                return Err(format!(
                    "{label} traverses symlink {} inside {} {}",
                    symlink_path.display(),
                    pin.label,
                    pin.canonical().display()
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn resolve(
        self,
        base_pack: &Path,
        mod_settings: &ModSettings,
    ) -> Result<ResolvedWindowMods, String> {
        let Some(catalog) = self.catalog else {
            return Ok(ResolvedWindowMods {
                source: self.source,
                overlay: PackOverlay::base(base_pack),
                validated: None,
                pinned_dirs: Vec::new(),
                active_mod_ids: Vec::new(),
            });
        };

        let plan = catalog.plan(mod_settings);
        if let Some(problem) = plan_problem(&plan) {
            return Err(problem.to_string());
        }
        let (overlay, validated) = catalog.load_validated(&plan).map_err(|e| e.to_string())?;
        compile_mod_scenes(&overlay, &validated)?;
        let active_mod_ids = active_mod_ids_from_overlay(&overlay);

        Ok(ResolvedWindowMods {
            source: self.source,
            overlay,
            validated: Some(validated),
            pinned_dirs: self.pins,
            active_mod_ids,
        })
    }
}

pub(crate) fn active_mod_ids_from_overlay(overlay: &PackOverlay) -> Vec<String> {
    let mut ids = Vec::new();
    if overlay.has_total_conversion()
        && let Some(root) = overlay.root()
    {
        ids.push(root.id.as_str().to_owned());
    }
    ids.extend(
        overlay
            .active_packs()
            .iter()
            .map(|p| p.id.as_str().to_owned()),
    );
    ids
}

/// Resolved read-only overlay, validated records, and pinned mod directories.
pub(crate) struct ResolvedWindowMods {
    pub(crate) source: ModSourceMode,
    pub(crate) overlay: PackOverlay,
    pub(crate) validated: Option<ValidatedPack>,
    pub(crate) pinned_dirs: Vec<PinnedModDir>,
    pub(crate) active_mod_ids: Vec<String>,
}

fn compile_mod_scenes(overlay: &PackOverlay, validated: &ValidatedPack) -> Result<(), String> {
    for (&event_id, program) in overlay.mod_scenes() {
        if let Err(err) = psiv_runtime::compile_data_scene(program, &validated.game_data) {
            let (mod_id, file) = overlay
                .mod_scene_source(event_id)
                .unwrap_or(("unknown", "scenes"));
            return Err(ModError::new(
                mod_id,
                file,
                format!("scene 0x{event_id:04X} ({}): {err}", program.name),
            )
            .to_string());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controls::default_sandbox_pack;
    use serde_json::json;

    fn unique_temp(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "psiv-window-mods-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system clock")
                .as_nanos()
        ))
    }

    fn write_overlay(dir: &Path, id: &str, extra: &serde_json::Value) {
        let mut manifest = json!({
            "schema_version": 1,
            "id": id,
            "name": id,
            "version": "1.0.0",
            "kind": "overlay"
        });
        if let (Some(out), Some(more)) = (manifest.as_object_mut(), extra.as_object()) {
            out.extend(more.clone());
        }
        fs::create_dir_all(dir).unwrap();
        fs::write(
            dir.join("mod.json"),
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn explicit_paths_and_folder_validate_pin_compile_and_reject_violations() {
        let root = unique_temp("resolve");
        fs::create_dir_all(&root).unwrap();
        let pack = default_sandbox_pack();
        let scratch = root.join("scratch");

        // Data-patching mod with a compilable scene over the sandbox pack.
        let mod_a = root.join("mods-src/alpha");
        write_overlay(&mod_a, "alpha", &json!({}));
        fs::create_dir_all(mod_a.join("patches/battle")).unwrap();
        fs::write(
            mod_a.join("patches/battle/enemies.json"),
            serde_json::to_vec(&json!({"enemies": {"10": {"hp": 77}}})).unwrap(),
        )
        .unwrap();
        fs::create_dir_all(mod_a.join("scenes")).unwrap();
        fs::write(
            mod_a.join("scenes/0001_hello.script"),
            b"scene 0x0001\nname \"alpha_scene\"\nend\n",
        )
        .unwrap();

        let prepared =
            PreparedWindowMods::prepare(&pack, &WindowMods::Paths(vec![mod_a.clone()]), &scratch)
                .expect("prepare alpha");
        assert_eq!(
            prepared.settings_mod_policy(),
            SettingsModPolicy::RefuseEnabledConflictWithExplicitPaths
        );
        let resolved = prepared
            .resolve(&pack, &ModSettings::default())
            .expect("resolve alpha");
        assert_eq!(resolved.active_mod_ids, vec!["alpha".to_owned()]);
        let validated = resolved.validated.as_ref().unwrap();
        assert_eq!(
            validated
                .battle_files
                .as_ref()
                .unwrap()
                .enemies
                .enemies
                .iter()
                .find(|e| e.id == 10)
                .unwrap()
                .hp,
            77
        );
        assert!(resolved.overlay.mod_scenes().contains_key(&0x0001));
        assert!(
            resolved
                .pinned_dirs
                .iter()
                .all(|p| p.verify_untouched().is_ok())
        );

        // Duplicate --mod directory is refused before resolve.
        let dup = PreparedWindowMods::prepare(
            &pack,
            &WindowMods::Paths(vec![mod_a.clone(), mod_a.clone()]),
            &scratch,
        );
        assert!(matches!(dup, Err(e) if e.contains("duplicate --mod directory")));

        // Overlap with base pack and overlap with scratch are refused.
        let overlap_pack =
            PreparedWindowMods::prepare(&pack, &WindowMods::Paths(vec![pack.clone()]), &scratch);
        assert!(matches!(overlap_pack, Err(e) if e.contains("overlaps")));

        let scratch_inside_mod = mod_a.join("inside-scratch");
        let overlap_scratch = PreparedWindowMods::prepare(
            &pack,
            &WindowMods::Paths(vec![mod_a.clone()]),
            &scratch_inside_mod,
        );
        assert!(matches!(overlap_scratch, Err(e) if e.contains("overlaps")));

        // Post-pin mutation of a mod file fails verify_untouched.
        let mutable_mod = root.join("mods-src/mutable");
        write_overlay(&mutable_mod, "mutable-mod", &json!({}));
        let mut_prepared = PreparedWindowMods::prepare(
            &pack,
            &WindowMods::Paths(vec![mutable_mod.clone()]),
            &scratch,
        )
        .unwrap();
        let mut_resolved = mut_prepared
            .resolve(&pack, &ModSettings::default())
            .unwrap();
        fs::write(mutable_mod.join("extra.txt"), b"tampered").unwrap();
        let tamper_err = mut_resolved
            .pinned_dirs
            .iter()
            .find_map(|pin| pin.verify_untouched().err())
            .expect("mutated mod directory must fail tamper check");
        assert!(tamper_err.contains("--mod directory"), "{tamper_err}");

        // Broken mod scene fails compile with pack/file details.
        let bad_scene = root.join("mods-src/bad-scene");
        write_overlay(&bad_scene, "bad-scene", &json!({}));
        fs::create_dir_all(bad_scene.join("scenes")).unwrap();
        fs::write(
            bad_scene.join("scenes/bad.script"),
            b"scene 0x0001\nname \"bad_npc\"\ntarget_map 0x010\nset_npc_dialogue 99 0\nend\n",
        )
        .unwrap();
        let bad_prepared =
            PreparedWindowMods::prepare(&pack, &WindowMods::Paths(vec![bad_scene]), &scratch)
                .unwrap();
        let bad_err = bad_prepared
            .resolve(&pack, &ModSettings::default())
            .err()
            .expect("bad mod scene must fail");
        assert!(bad_err.contains("bad-scene"), "{bad_err}");
        assert!(bad_err.contains("bad.script"), "{bad_err}");

        // Broken dependency order under --mod fails plan_problem.
        let dep_mod = root.join("mods-src/dep");
        write_overlay(
            &dep_mod,
            "dep",
            &json!({"requires": {"missing-base": "^1"}}),
        );
        let dep_prepared =
            PreparedWindowMods::prepare(&pack, &WindowMods::Paths(vec![dep_mod]), &scratch)
                .unwrap();
        let dep_err = dep_prepared
            .resolve(&pack, &ModSettings::default())
            .err()
            .expect("missing dependency must fail");
        assert!(dep_err.contains("missing-base"), "{dep_err}");

        #[cfg(unix)]
        {
            let link_mod = root.join("mods-src/link");
            std::os::unix::fs::symlink(&mod_a, &link_mod).unwrap();
            let link_err = PreparedWindowMods::prepare(
                &pack,
                &WindowMods::Paths(vec![link_mod.clone()]),
                &scratch,
            );
            assert!(matches!(link_err, Err(e) if e.contains("must not be a symlink")));

            let trailing_link = PathBuf::from(format!("{}/", link_mod.display()));
            let trailing_err = PreparedWindowMods::prepare(
                &pack,
                &WindowMods::Paths(vec![trailing_link]),
                &scratch,
            );
            assert!(matches!(trailing_err, Err(e) if e.contains("must not be a symlink")));

            let escaping_mod = root.join("mods-src/escaping");
            let outside_secret = root.join("outside-secret.txt");
            fs::write(&outside_secret, b"outside").unwrap();
            write_overlay(&escaping_mod, "escaping-mod", &json!({}));
            fs::create_dir_all(escaping_mod.join("assets")).unwrap();
            std::os::unix::fs::symlink(&outside_secret, escaping_mod.join("assets/escape.txt"))
                .unwrap();
            let escape_err = PreparedWindowMods::prepare(
                &pack,
                &WindowMods::Paths(vec![escaping_mod]),
                &scratch,
            );
            assert!(matches!(escape_err, Err(e) if e.contains("symlink leaves mounted pack")));
        }

        // Empty list / empty directory path are refused before resolve.
        assert!(matches!(
            PreparedWindowMods::prepare(&pack, &WindowMods::Paths(vec![]), &scratch),
            Err(e) if e.contains("must not be empty")
        ));
        assert!(matches!(
            PreparedWindowMods::prepare(&pack, &WindowMods::Paths(vec![PathBuf::new()]), &scratch),
            Err(e) if e.contains("must not be empty")
        ));
        assert!(matches!(
            PreparedWindowMods::prepare(&pack, &WindowMods::Folder(PathBuf::new()), &scratch),
            Err(e) if e.contains("must not be empty")
        ));

        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn shared_ancestor_symlink_allows_sibling_overlays_but_still_rejects_nested_mount_links() {
        let root = unique_temp("shared-ancestor-link");
        let real = root.join("real");
        let base_pack = real.join("base-pack");
        let mod_a = real.join("mod-a");
        let mod_b = real.join("mod-b");
        let mods_folder = real.join("mods-folder");
        let mod_c = mods_folder.join("mod-c");
        fs::create_dir_all(&base_pack).unwrap();
        let sandbox = default_sandbox_pack();
        fs::copy(
            sandbox.join("manifest.json"),
            base_pack.join("manifest.json"),
        )
        .unwrap();
        fs::copy(sandbox.join("mod.json"), base_pack.join("mod.json")).unwrap();
        write_overlay(&mod_a, "mod-a", &json!({}));
        write_overlay(&mod_b, "mod-b", &json!({}));
        write_overlay(&mod_c, "mod-c", &json!({}));

        let alias = root.join("alias");
        std::os::unix::fs::symlink(&real, &alias).unwrap();

        let alias_base = alias.join("base-pack");
        let alias_a = alias.join("mod-a");
        let alias_b = alias.join("mod-b");
        let alias_folder = alias.join("mods-folder");
        let scratch = alias.join("scratch");

        let prepared = PreparedWindowMods::prepare(
            &alias_base,
            &WindowMods::Paths(vec![alias_a.clone(), alias_b.clone()]),
            &scratch,
        )
        .expect("sibling paths under shared ancestor symlink should succeed");
        assert_eq!(prepared.pins.len(), 2);

        PreparedWindowMods::prepare(&alias_base, &WindowMods::Folder(alias_folder), &scratch)
            .expect("mods folder under shared ancestor symlink should succeed");

        let nested_in_base = base_pack.join("nested-mod");
        write_overlay(&nested_in_base, "nested-mod", &json!({}));
        let err = PreparedWindowMods::prepare(
            &alias_base,
            &WindowMods::Paths(vec![alias_base.join("nested-mod")]),
            &scratch,
        )
        .err()
        .expect("mod nested inside base pack via shared ancestor symlink must fail");
        assert!(err.contains("overlaps"), "{err}");

        let nested_in_mod = mod_a.join("child");
        write_overlay(&nested_in_mod, "child-mod", &json!({}));
        let err = PreparedWindowMods::prepare(
            &alias_base,
            &WindowMods::Paths(vec![alias_a.clone(), alias_a.join("child")]),
            &scratch,
        )
        .err()
        .expect("nested mod inside sibling --mod via shared ancestor symlink must fail");
        assert!(err.contains("overlaps"), "{err}");

        let err = PreparedWindowMods::prepare(
            &alias_base,
            &WindowMods::Paths(vec![alias_a.clone(), mod_a.clone()]),
            &scratch,
        )
        .err()
        .expect("duplicate --mod across alias and canonical path must fail");
        assert!(err.contains("duplicate --mod directory"), "{err}");

        let err = PreparedWindowMods::prepare(
            &alias_base,
            &WindowMods::Paths(vec![alias_a.clone()]),
            &alias_a.join("scratch"),
        )
        .err()
        .expect("scratch inside --mod via shared ancestor symlink must fail");
        assert!(err.contains("overlaps"), "{err}");

        fs::remove_dir_all(&root).unwrap();
    }

    fn copy_dir_all(src: &Path, dst: &Path) {
        fs::create_dir_all(dst).unwrap();
        for entry in fs::read_dir(src).unwrap() {
            let entry = entry.unwrap();
            let from = entry.path();
            let to = dst.join(entry.file_name());
            if from.is_dir() {
                copy_dir_all(&from, &to);
            } else {
                fs::copy(&from, &to).unwrap();
            }
        }
    }

    #[test]
    fn window_mods_none_mounts_installed_total_conversion_scenes_and_rejects_malformed_scenes() {
        let root = unique_temp("window-none-installed-tc");
        let tc_pack = root.join("tc-pack");
        let scratch = root.join("scratch");
        copy_dir_all(&default_sandbox_pack(), &tc_pack);

        let mut manifest: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(tc_pack.join("mod.json")).unwrap()).unwrap();
        manifest["id"] = json!("window-tc");
        manifest["kind"] = json!("total_conversion");
        fs::write(
            tc_pack.join("mod.json"),
            serde_json::to_string_pretty(&manifest).unwrap(),
        )
        .unwrap();
        fs::create_dir_all(tc_pack.join("scenes")).unwrap();
        fs::write(
            tc_pack.join("scenes/tc_welcome.script"),
            b"scene 0x0260\nname tc_welcome\nset_mod_flag window-tc:seen true\nend\n",
        )
        .unwrap();

        let prepared = PreparedWindowMods::prepare(&tc_pack, &WindowMods::None, &scratch)
            .expect("WindowMods::None with installed TC must prepare");
        let resolved = prepared
            .resolve(&tc_pack, &ModSettings::default())
            .expect("WindowMods::None with installed TC must resolve");
        assert!(resolved.overlay.has_total_conversion());
        assert!(resolved.validated.is_some());
        assert_eq!(resolved.active_mod_ids, vec!["window-tc"]);
        assert_eq!(
            resolved.overlay.mod_scene_source(0x0260),
            Some(("window-tc", "scenes/tc_welcome.script"))
        );

        // Adding a malformed scene alongside the valid TC scene must fail resolve loudly.
        fs::write(
            tc_pack.join("scenes/tc_bad.script"),
            b"not valid scene syntax\n",
        )
        .unwrap();
        let bad_prepared = PreparedWindowMods::prepare(&tc_pack, &WindowMods::None, &scratch)
            .expect("prepare succeeds before scene parse");
        let err = bad_prepared
            .resolve(&tc_pack, &ModSettings::default())
            .err()
            .expect("malformed TC scene under WindowMods::None must fail resolve");
        assert!(
            err.contains("window-tc") && err.contains("scenes/tc_bad.script"),
            "{err}"
        );

        // A syntactically valid scene that fails runtime compilation must also fail resolve.
        fs::write(
            tc_pack.join("scenes/tc_bad.script"),
            b"scene 0x0261\nname bad_npc\ntarget_map 0x010\nset_npc_dialogue 99 0\nend\n",
        )
        .unwrap();
        let uncompilable = PreparedWindowMods::prepare(&tc_pack, &WindowMods::None, &scratch)
            .expect("prepare succeeds before scene compile");
        let compile_err = uncompilable
            .resolve(&tc_pack, &ModSettings::default())
            .err()
            .expect("uncompilable TC scene under WindowMods::None must fail resolve");
        assert!(
            compile_err.contains("window-tc") && compile_err.contains("scenes/tc_bad.script"),
            "{compile_err}"
        );

        // Ordinary sandbox root stays on the direct PackOverlay::base path.
        let sandbox = default_sandbox_pack();
        let ordinary = PreparedWindowMods::prepare(&sandbox, &WindowMods::None, &scratch)
            .expect("WindowMods::None with sandbox root must prepare");
        let ordinary_resolved = ordinary
            .resolve(&sandbox, &ModSettings::default())
            .expect("WindowMods::None with sandbox root must resolve");
        assert!(!ordinary_resolved.overlay.has_total_conversion());
        assert!(ordinary_resolved.validated.is_none());
        assert!(ordinary_resolved.active_mod_ids.is_empty());

        // Damaged/malformed mod.json under WindowMods::None must fail closed rather
        // than silently falling back to PackOverlay::base.
        let damaged_pack = root.join("damaged-pack");
        copy_dir_all(&default_sandbox_pack(), &damaged_pack);
        fs::write(damaged_pack.join("mod.json"), b"{ not valid json").unwrap();
        let damaged_err = PreparedWindowMods::prepare(&damaged_pack, &WindowMods::None, &scratch)
            .err()
            .expect("damaged mod.json under WindowMods::None must fail prepare");
        assert!(
            damaged_err.contains("mod.json") || damaged_err.contains("invalid JSON"),
            "{damaged_err}"
        );

        #[cfg(unix)]
        {
            // Symlinked mod.json under WindowMods::None must also fail closed.
            let symlinked_pack = root.join("symlinked-pack");
            copy_dir_all(&default_sandbox_pack(), &symlinked_pack);
            let outside_manifest = root.join("outside-mod.json");
            fs::copy(symlinked_pack.join("mod.json"), &outside_manifest).unwrap();
            fs::remove_file(symlinked_pack.join("mod.json")).unwrap();
            std::os::unix::fs::symlink(&outside_manifest, symlinked_pack.join("mod.json")).unwrap();
            let symlink_err =
                PreparedWindowMods::prepare(&symlinked_pack, &WindowMods::None, &scratch)
                    .err()
                    .expect("symlinked mod.json under WindowMods::None must fail prepare");
            assert!(symlink_err.contains("symlink"), "{symlink_err}");
        }

        // A standalone `base` root with executable `rules/*.json` must fail
        // closed under `WindowMods::None` rather than bypassing validation.
        let base_rules_pack = root.join("base-rules-pack");
        copy_dir_all(&default_sandbox_pack(), &base_rules_pack);
        fs::write(
            base_rules_pack.join("mod.json"),
            r#"{"schema_version":1,"id":"psiv-base","name":"PSIV Base","version":"1.0.0","kind":"base"}"#,
        )
        .unwrap();
        fs::create_dir_all(base_rules_pack.join("rules")).unwrap();
        fs::write(
            base_rules_pack.join("rules/bad.json"),
            r#"{"formulas":{"battle.physical_damage":"default_damage + 1"}}"#,
        )
        .unwrap();
        let base_rules_prepared =
            PreparedWindowMods::prepare(&base_rules_pack, &WindowMods::None, &scratch)
                .expect("prepare succeeds before rule compilation");
        let base_rules_err = base_rules_prepared
            .resolve(&base_rules_pack, &ModSettings::default())
            .err()
            .expect("standalone base root with rules under WindowMods::None must fail closed");
        assert!(base_rules_err.contains("base root"), "{base_rules_err}");

        // A standalone `sandbox` root with valid `rules/*.json` compiles and loads.
        let sandbox_rules_pack = root.join("sandbox-rules-pack");
        copy_dir_all(&default_sandbox_pack(), &sandbox_rules_pack);
        fs::write(
            sandbox_rules_pack.join("mod.json"),
            r#"{"schema_version":1,"id":"psiv-sandbox","name":"PSIV Sandbox","version":"1.0.0","kind":"sandbox","capabilities":["sim.battle"]}"#,
        )
        .unwrap();
        fs::create_dir_all(sandbox_rules_pack.join("rules")).unwrap();
        fs::write(
            sandbox_rules_pack.join("rules/good.json"),
            r#"{"formulas":{"battle.physical_damage":"default_damage + 2"}}"#,
        )
        .unwrap();
        let sandbox_rules_prepared =
            PreparedWindowMods::prepare(&sandbox_rules_pack, &WindowMods::None, &scratch)
                .expect("prepare succeeds for sandbox root with rules");
        let sandbox_rules_resolved = sandbox_rules_prepared
            .resolve(&sandbox_rules_pack, &ModSettings::default())
            .expect("sandbox root with valid rules must resolve");
        assert!(!sandbox_rules_resolved.overlay.compiled_rules().is_empty());

        fs::remove_dir_all(&root).unwrap();
    }
}
