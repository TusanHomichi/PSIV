//! Mod folder scaffolding, starter templates, and VS Code JSON Schema wiring.
//!
//! Creates a ready-to-edit PSIV mod directory with `mod.json`, `patches/`,
//! `assets/`, `scenes/`, `.vscode/settings.json` (mapping every patchable pack
//! table and scene JSON path to its generated `*.schema.json`), and optional
//! `--example` starter scene script + sparse enemy patch.

use std::fs;
use std::path::{Component, Path, PathBuf};

use serde_json::json;

use crate::mods::{MOD_SCENES_DIR, MOD_SCHEMA_FILE, ModManifest};
use kit_pack::{MOD_ASSETS_DIR, MOD_MANIFEST_FILE, MOD_PATCHES_DIR, ModError};

/// Default fallback relative path to PSIV's generated schemas when no ancestor
/// `docs/schemas/` or `schemas/` directory is found.
pub const DEFAULT_SCHEMAS_REL_PATH: &str = "../../docs/schemas";

/// Mapping from `(schema_rel_path, vscode_file_match)` written into
/// `<mod-dir>/.vscode/settings.json`.
pub const VSCODE_SCHEMA_MAPPINGS: &[(&str, &str)] = &[
    (MOD_SCHEMA_FILE, "/mod.json"),
    ("patches/map.schema.json", "/patches/maps/*.json"),
    ("patches/sprite.schema.json", "/patches/sprites/*.json"),
    ("scene.schema.json", "/scenes/*.json"),
    (
        "patches/battle/enemies.schema.json",
        "/patches/battle/enemies.json",
    ),
    (
        "patches/battle/equipment.schema.json",
        "/patches/battle/equipment.json",
    ),
    (
        "patches/battle/characters.schema.json",
        "/patches/battle/characters.json",
    ),
    (
        "patches/battle/abilities.schema.json",
        "/patches/battle/abilities.json",
    ),
    (
        "patches/battle/formations.schema.json",
        "/patches/battle/formations.json",
    ),
    (
        "patches/battle/levels.schema.json",
        "/patches/battle/levels.json",
    ),
    (
        "patches/battle/enemy_animations.schema.json",
        "/patches/battle/enemy_animations.json",
    ),
    (
        "patches/battle/art/backgrounds.schema.json",
        "/patches/battle/art/backgrounds.json",
    ),
    (
        "patches/battle/art/characters.schema.json",
        "/patches/battle/art/characters.json",
    ),
    (
        "patches/battle/art/command_ui.schema.json",
        "/patches/battle/art/command_ui.json",
    ),
    (
        "patches/battle/art/damage_digits.schema.json",
        "/patches/battle/art/damage_digits.json",
    ),
    (
        "patches/battle/art/enemies.schema.json",
        "/patches/battle/art/enemies.json",
    ),
    (
        "patches/battle/art/enemy_attacks.schema.json",
        "/patches/battle/art/enemy_attacks.json",
    ),
    (
        "patches/battle/art/enemy_overlays.schema.json",
        "/patches/battle/art/enemy_overlays.json",
    ),
    (
        "patches/battle/art/fusion.schema.json",
        "/patches/battle/art/fusion.json",
    ),
    (
        "patches/dialogue/trees.schema.json",
        "/patches/dialogue/trees.json",
    ),
    (
        "patches/dialogue/font.schema.json",
        "/patches/dialogue/font.json",
    ),
    (
        "patches/dialogue/portraits.schema.json",
        "/patches/dialogue/portraits.json",
    ),
    (
        "patches/dialogue/window.schema.json",
        "/patches/dialogue/window.json",
    ),
    ("patches/shops.schema.json", "/patches/shops.json"),
    (
        "patches/sound/index.schema.json",
        "/patches/sound/index.json",
    ),
    (
        "patches/sound/driver.schema.json",
        "/patches/sound/driver.json",
    ),
    (
        "patches/sound/music.schema.json",
        "/patches/sound/music.json",
    ),
    ("patches/sound/sfx.schema.json", "/patches/sound/sfx.json"),
    ("patches/game_start.schema.json", "/patches/game_start.json"),
    (
        "patches/guild/guild.schema.json",
        "/patches/guild/guild.json",
    ),
    (
        "patches/fifth/fifth.schema.json",
        "/patches/fifth/fifth.json",
    ),
    ("patches/travel.schema.json", "/patches/travel.json"),
    (
        "patches/ship_menu/ship_menu.schema.json",
        "/patches/ship_menu/ship_menu.json",
    ),
    (
        "patches/title/sound_test.schema.json",
        "/patches/title/sound_test.json",
    ),
    (
        "patches/title/palette_cycle.schema.json",
        "/patches/title/palette_cycle.json",
    ),
    (
        "patches/presentation/panels.schema.json",
        "/patches/presentation/panels.json",
    ),
    (
        "patches/presentation/credits.schema.json",
        "/patches/presentation/credits.json",
    ),
];

/// Options controlling [`scaffold_mod_dir`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModScaffoldOptions {
    /// Validated manifest written to `<out-dir>/mod.json`.
    pub manifest: ModManifest,
    /// When `true`, writes a runnable `scenes/welcome.script` and starter
    /// sparse patch `patches/battle/enemies.json`.
    pub example: bool,
    /// Optional explicit directory containing `mod.schema.json` and `patches/*.schema.json`.
    pub schemas_dir: Option<PathBuf>,
}

/// Summary returned after scaffolding a mod directory on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModScaffoldOutcome {
    /// Root mod directory.
    pub root: PathBuf,
    /// All files written during scaffolding.
    pub files: Vec<PathBuf>,
    /// Base URL / relative POSIX path written into `.vscode/settings.json`.
    pub schemas_url_base: String,
}

/// Scaffolds a PSIV mod folder with `mod.json`, `patches/`, `assets/`,
/// `scenes/`, `.vscode/settings.json`, and optional starter examples.
pub fn scaffold_mod_dir(
    out_dir: &Path,
    opts: &ModScaffoldOptions,
) -> Result<ModScaffoldOutcome, ModError> {
    let mod_id = &opts.manifest.id;
    opts.manifest.validate(&out_dir.join(MOD_MANIFEST_FILE))?;

    for subdir in [MOD_PATCHES_DIR, MOD_ASSETS_DIR, MOD_SCENES_DIR, ".vscode"] {
        fs::create_dir_all(out_dir.join(subdir))
            .map_err(|error| ModError::new(mod_id, subdir, format!("mkdir failed: {error}")))?;
    }

    let mut written = Vec::new();

    let mut manifest_json = serde_json::to_string_pretty(&opts.manifest).map_err(|error| {
        ModError::new(mod_id, MOD_MANIFEST_FILE, format!("encode failed: {error}"))
    })?;
    manifest_json.push('\n');
    write_file(
        &out_dir.join(MOD_MANIFEST_FILE),
        &manifest_json,
        mod_id,
        MOD_MANIFEST_FILE,
        &mut written,
    )?;

    let schemas_rel = resolve_schemas_path(out_dir, opts.schemas_dir.as_deref());
    let settings_text = vscode_settings_json(&schemas_rel);
    write_file(
        &out_dir.join(".vscode/settings.json"),
        &settings_text,
        mod_id,
        ".vscode/settings.json",
        &mut written,
    )?;

    if opts.example {
        let target_map = opts.manifest.entry_map.unwrap_or(0x0010);
        let script = starter_welcome_script(&opts.manifest.name, target_map);
        write_file(
            &out_dir.join(MOD_SCENES_DIR).join("welcome.script"),
            &script,
            mod_id,
            "scenes/welcome.script",
            &mut written,
        )?;

        let example_patch_rel = "battle/enemies.json";
        let example_patch_path = out_dir.join(MOD_PATCHES_DIR).join(example_patch_rel);
        let example_patch_json = starter_enemy_patch_json();
        write_file(
            &example_patch_path,
            &example_patch_json,
            mod_id,
            "patches/battle/enemies.json",
            &mut written,
        )?;
    }

    Ok(ModScaffoldOutcome {
        root: out_dir.to_path_buf(),
        files: written,
        schemas_url_base: schemas_rel,
    })
}

/// Renders `.vscode/settings.json` mapping mod files to generated JSON Schemas.
#[must_use]
pub fn vscode_settings_json(schemas_rel_path: &str) -> String {
    let base = schemas_rel_path.trim_end_matches(['/', '\\']);
    let entries: Vec<serde_json::Value> = VSCODE_SCHEMA_MAPPINGS
        .iter()
        .map(|(schema, pattern)| {
            json!({
                "fileMatch": [pattern],
                "url": format!("{base}/{schema}")
            })
        })
        .collect();

    let doc = json!({
        "json.schemas": entries
    });
    let mut out = serde_json::to_string_pretty(&doc).expect("static json serialization succeeds");
    out.push('\n');
    out
}

/// Resolves the relative POSIX path from `mod_dir` to PSIV's schemas directory.
#[must_use]
pub fn resolve_schemas_path(mod_dir: &Path, explicit: Option<&Path>) -> String {
    let canonical_mod = fs::canonicalize(mod_dir).ok();
    if let Some(dir) = explicit {
        if let (Some(from), Ok(to)) = (&canonical_mod, fs::canonicalize(dir)) {
            return relative_posix_path(from, &to);
        }
        return dir.to_string_lossy().replace('\\', "/");
    }

    let Some(canonical_mod) = canonical_mod else {
        return DEFAULT_SCHEMAS_REL_PATH.to_owned();
    };
    let cwd_canonical = std::env::current_dir()
        .ok()
        .and_then(|dir| fs::canonicalize(dir).ok());

    let found_schemas = canonical_mod
        .ancestors()
        .chain(cwd_canonical.iter().flat_map(|dir| dir.ancestors()))
        .flat_map(|ancestor| [ancestor.join("docs/schemas"), ancestor.join("schemas")])
        .find(|candidate| candidate.join(MOD_SCHEMA_FILE).is_file())
        .and_then(|candidate| fs::canonicalize(candidate).ok());

    match found_schemas {
        Some(schemas_dir) => relative_posix_path(&canonical_mod, &schemas_dir),
        None => DEFAULT_SCHEMAS_REL_PATH.to_owned(),
    }
}

fn relative_posix_path(from: &Path, to: &Path) -> String {
    let from_comps: Vec<_> = from.components().collect();
    let to_comps: Vec<_> = to.components().collect();
    let common = from_comps
        .iter()
        .zip(&to_comps)
        .take_while(|(a, b)| a == b)
        .count();
    if common == 0 {
        return to.to_string_lossy().replace('\\', "/");
    }

    let mut segments: Vec<String> = Vec::new();
    for comp in &from_comps[common..] {
        if matches!(comp, Component::Normal(_)) {
            segments.push("..".to_owned());
        }
    }
    for comp in &to_comps[common..] {
        if let Component::Normal(part) = comp {
            segments.push(part.to_string_lossy().into_owned());
        }
    }
    if segments.is_empty() {
        ".".to_owned()
    } else {
        segments.join("/")
    }
}

fn starter_welcome_script(mod_name: &str, target_map: u16) -> String {
    let clean_name = mod_name.replace(['"', '\n', '\r'], "'");
    format!(
        "# Starter PSIV scene script for {clean_name}\n\
         # Validate with: psiv-pack mod check <pack-dir> <this-mod-dir>\n\
         scene 0x01F0\n\
         name \"{clean_name} Welcome\"\n\
         target_map 0x{target_map:04X}\n\
         \n\
         if flag(event:0x10) {{\n\
             dialogue 0\n\
         }} else {{\n\
             fade_out\n\
             dialogue 0 cutscene\n\
             set_flag event:0x10\n\
             fade_in\n\
         }}\n\
         face leader down\n\
         end\n"
    )
}

fn starter_enemy_patch_json() -> String {
    let doc = json!({
        "enemies": {
            "10": {
                "hp": 30
            }
        }
    });
    let mut out = serde_json::to_string_pretty(&doc).expect("static json serialization succeeds");
    out.push('\n');
    out
}

fn write_file(
    path: &Path,
    content: &str,
    mod_id: &str,
    rel_label: &str,
    written: &mut Vec<PathBuf>,
) -> Result<(), ModError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|error| ModError::new(mod_id, rel_label, format!("mkdir failed: {error}")))?;
    }
    fs::write(path, content)
        .map_err(|error| ModError::new(mod_id, rel_label, format!("write failed: {error}")))?;
    written.push(path.to_path_buf());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mods::test_prelude::{audit_mod_shareability, load_mod};
    use crate::mods::{PackOverlay, generate_mod_schemas};
    use crate::scene_script::parse_scene_script;

    #[test]
    fn vscode_settings_covers_every_generated_patch_schema() {
        let generated = generate_mod_schemas();
        let mapped: std::collections::BTreeSet<&str> = VSCODE_SCHEMA_MAPPINGS
            .iter()
            .map(|(schema, _)| *schema)
            .collect();

        assert!(mapped.contains(MOD_SCHEMA_FILE));
        assert!(mapped.contains("scene.schema.json"));
        for schema_rel in generated.keys() {
            if schema_rel.starts_with("patches/") {
                assert!(
                    mapped.contains(schema_rel.as_str()),
                    "VSCODE_SCHEMA_MAPPINGS is missing generated schema `{schema_rel}`"
                );
            }
        }

        let settings: serde_json::Value =
            serde_json::from_str(&vscode_settings_json("../../docs/schemas")).unwrap();
        let schemas = settings["json.schemas"].as_array().unwrap();
        assert_eq!(schemas.len(), VSCODE_SCHEMA_MAPPINGS.len());
        assert_eq!(schemas[0]["fileMatch"], json!(["/mod.json"]));
        assert_eq!(
            schemas[0]["url"],
            json!("../../docs/schemas/mod.schema.json")
        );
    }

    #[test]
    fn scaffold_with_example_passes_overlay_and_shareability_audit_on_sandbox() {
        let scratch = psiv_testkit::scratch_dir("scaffold-example");
        let mod_dir = scratch.join("my-campaign");

        let mut manifest = ModManifest::new("my-campaign", "My Campaign", "0.1.0");
        manifest.entry_map = Some(0x0010);
        manifest.entry_spawn = Some(0);

        let outcome = scaffold_mod_dir(
            &mod_dir,
            &ModScaffoldOptions {
                manifest,
                example: true,
                schemas_dir: None,
            },
        )
        .expect("scaffold mod dir");

        assert!(mod_dir.join("mod.json").is_file());
        assert!(mod_dir.join("patches").is_dir());
        assert!(mod_dir.join("assets").is_dir());
        assert!(mod_dir.join("scenes").is_dir());
        assert!(mod_dir.join(".vscode/settings.json").is_file());
        assert!(mod_dir.join("scenes/welcome.script").is_file());
        assert!(mod_dir.join("patches/battle/enemies.json").is_file());
        assert!(!outcome.files.is_empty());

        // Welcome script compiles cleanly.
        let script_src = fs::read_to_string(mod_dir.join("scenes/welcome.script")).unwrap();
        let program = parse_scene_script(&script_src).expect("parse starter script");
        assert_eq!(program.event_id, 0x01F0);
        assert_eq!(program.target_map, Some(0x0010));

        // Full overlay validation + zero shareability warnings on sandbox pack.
        let sandbox = psiv_testkit::sandbox_pack();
        let loaded = load_mod(&mod_dir).expect("load scaffolded mod");
        assert!(!loaded.manifest.replaces_base);
        assert_eq!(loaded.manifest.entry_map, Some(0x0010));
        assert_eq!(loaded.manifest.entry_spawn, Some(0));

        let (overlay, validated) =
            PackOverlay::load_validated(&sandbox, std::slice::from_ref(&loaded))
                .expect("overlay validates");
        assert_eq!(overlay.mod_scenes().len(), 1);
        let battle = validated.battle_files.expect("sandbox has battle files");
        let enemy10 = battle
            .enemies
            .enemies
            .iter()
            .find(|e| e.id == 10)
            .expect("enemy 10");
        assert_eq!(enemy10.hp, 30);

        let notices = audit_mod_shareability(&sandbox, &loaded).expect("audit shareability");
        assert!(notices.is_empty(), "expected zero notices, got {notices:?}");
    }

    #[test]
    fn scaffold_total_conversion_sets_replaces_base_and_enforces_isolation() {
        let scratch = psiv_testkit::scratch_dir("scaffold-tc");
        let mod_dir = scratch.join("standalone-tc");

        let mut manifest = ModManifest::new("standalone-tc", "Standalone TC", "0.1.0");
        manifest.replaces_base = true;
        manifest.entry_map = Some(0x0010);
        manifest.entry_spawn = Some(0);

        scaffold_mod_dir(
            &mod_dir,
            &ModScaffoldOptions {
                manifest,
                example: false,
                schemas_dir: None,
            },
        )
        .expect("scaffold TC mod dir");

        let sandbox = psiv_testkit::sandbox_pack();
        let loaded = load_mod(&mod_dir).expect("load scaffolded TC mod");
        assert!(loaded.manifest.replaces_base);
        assert_eq!(loaded.manifest.entry_map, Some(0x0010));
        assert_eq!(loaded.manifest.entry_spawn, Some(0));

        let err = PackOverlay::load_validated(&sandbox, std::slice::from_ref(&loaded))
            .expect_err("isolated TC without standalone manifest.json must be rejected");
        assert!(err.detail.contains("manifest.json"), "{err:?}");
    }

    #[test]
    fn explicit_schemas_dir_resolves_relative_posix_path() {
        let scratch = psiv_testkit::scratch_dir("scaffold-schemas");
        let schemas = scratch.join("custom/schemas");
        fs::create_dir_all(&schemas).unwrap();
        fs::write(schemas.join(MOD_SCHEMA_FILE), "{}\n").unwrap();

        let mod_dir = scratch.join("mods/demo");
        let outcome = scaffold_mod_dir(
            &mod_dir,
            &ModScaffoldOptions {
                manifest: ModManifest::new("demo", "Demo", "1.0.0"),
                example: false,
                schemas_dir: Some(schemas),
            },
        )
        .expect("scaffold");
        let expected_base = ["..", "..", "custom", "schemas"].join("/");
        assert_eq!(outcome.schemas_url_base, expected_base);

        let settings: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(mod_dir.join(".vscode/settings.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            settings["json.schemas"][0]["url"],
            json!(format!("{expected_base}/{MOD_SCHEMA_FILE}"))
        );
    }

    #[test]
    fn invalid_manifest_writes_nothing() {
        let scratch = psiv_testkit::scratch_dir("scaffold-invalid");
        let mod_dir = scratch.join("bad-mod");
        let mut manifest = ModManifest::new("bad-mod", "Bad Mod", "1.0.0");
        manifest.entry_spawn = Some(0); // invalid without entry_map

        let err = scaffold_mod_dir(
            &mod_dir,
            &ModScaffoldOptions {
                manifest,
                example: true,
                schemas_dir: None,
            },
        )
        .expect_err("must reject entry_spawn without entry_map");
        assert!(err.to_string().contains("entry_spawn"), "{err}");
        assert!(!mod_dir.exists(), "invalid scaffold must not create dir");
    }
}
