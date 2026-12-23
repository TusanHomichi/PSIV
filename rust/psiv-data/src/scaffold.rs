//! Mod folder scaffolding, starter templates, and VS Code JSON Schema wiring.
//!
//! Creates a ready-to-edit PSIV mod directory with `mod.json`, `patches/`,
//! `assets/`, `scenes/`, `.vscode/settings.json` (mapping every patch file
//! and scene JSON path to its generated `*.schema.json`,
//! [`crate::mods::schema_gen::editor_schema_mappings`]), and optional
//! `--example` starter scene script + sparse enemy patch.

use std::fs;
use std::path::{Component, Path, PathBuf};

use serde_json::json;

use crate::mods::schema_gen::editor_schema_mappings;
use crate::mods::{
    MOD_ASSETS_DIR, MOD_MANIFEST_FILE, MOD_PATCHES_DIR, MOD_SCENES_DIR, MOD_SCHEMA_FILE, ModError,
    PsivManifest,
};

/// Default fallback relative path to PSIV's generated schemas when no ancestor
/// `docs/schemas/` or `schemas/` directory is found.
pub const DEFAULT_SCHEMAS_REL_PATH: &str = "../../docs/schemas";

/// Starter content template written by [`scaffold_mod_dir`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ScaffoldTemplate {
    /// Empty mod skeleton (`mod.json`, directories, `.vscode/settings.json`).
    #[default]
    Empty,
    /// Single starter scene + sparse enemy patch (`--example` / `--template example`).
    Example,
    /// Multi-scene symbolic story mod with custom dialogue tree and mod-namespaced
    /// flags/counters (`--template story`), passing `mod check` & `mod test` out of the box.
    Story,
}

/// Options controlling [`scaffold_mod_dir`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModScaffoldOptions {
    /// Validated manifest written to `<out-dir>/mod.json`.
    pub manifest: PsivManifest,
    /// Starter content template to generate inside the mod folder.
    pub template: ScaffoldTemplate,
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
    let mod_id = opts.manifest.id.as_str();
    if opts.template == ScaffoldTemplate::Story {
        if opts.manifest.kind == crate::mods::PackKind::TotalConversion {
            return Err(ModError::new(
                mod_id,
                MOD_MANIFEST_FILE,
                "`--template story` generates an overlay and cannot be combined with `--total-conversion`",
            ));
        }
        if opts.manifest.game.entry_map().is_some() {
            return Err(ModError::new(
                mod_id,
                MOD_MANIFEST_FILE,
                "`--template story` wires New Game via `patches/game_start.json` and cannot be combined with `--entry-map` (which bypasses the opening scene)",
            ));
        }
    }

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

    match opts.template {
        ScaffoldTemplate::Empty => {}
        ScaffoldTemplate::Example => {
            let target_map = opts.manifest.game.entry_map().unwrap_or(0x0010);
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
        ScaffoldTemplate::Story => {
            let game_start_patch = starter_story_game_start_patch_json();
            write_file(
                &out_dir.join(MOD_PATCHES_DIR).join("game_start.json"),
                &game_start_patch,
                mod_id,
                "patches/game_start.json",
                &mut written,
            )?;
            let tree_patch = starter_story_dialogue_patch_json(&opts.manifest.name);
            write_file(
                &out_dir.join(MOD_PATCHES_DIR).join("dialogue/trees.json"),
                &tree_patch,
                mod_id,
                "patches/dialogue/trees.json",
                &mut written,
            )?;
            let map_patch = starter_story_plaza_map_json(mod_id);
            write_file(
                &out_dir
                    .join(MOD_PATCHES_DIR)
                    .join("maps/1000_StoryPlaza.json"),
                &map_patch,
                mod_id,
                "patches/maps/1000_StoryPlaza.json",
                &mut written,
            )?;
            let map_png = starter_story_plaza_png();
            write_bytes(
                &out_dir
                    .join(MOD_ASSETS_DIR)
                    .join("maps/1000_StoryPlaza.png"),
                &map_png,
                mod_id,
                "assets/maps/1000_StoryPlaza.png",
                &mut written,
            )?;
            let intro = starter_story_intro_script(mod_id, &opts.manifest.name);
            write_file(
                &out_dir.join(MOD_SCENES_DIR).join("01_intro.script"),
                &intro,
                mod_id,
                "scenes/01_intro.script",
                &mut written,
            )?;
            let epilogue = starter_story_epilogue_script(mod_id, &opts.manifest.name);
            write_file(
                &out_dir.join(MOD_SCENES_DIR).join("02_epilogue.script"),
                &epilogue,
                mod_id,
                "scenes/02_epilogue.script",
                &mut written,
            )?;
        }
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
    let entries: Vec<serde_json::Value> = editor_schema_mappings()
        .into_iter()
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

fn starter_story_dialogue_patch_json(mod_name: &str) -> String {
    let label = format!("{} Story", mod_name.replace(['"', '\n', '\r'], "'"));
    let intro_line = if label.len() <= 32 {
        label
    } else {
        "A new story begins!".to_owned()
    };
    let make_entry = |id: u16, line1: &str, line2: &str| {
        json!({
            "id": id,
            "text": format!("{line1}\n{line2}"),
            "segments": [
                {"text": line1},
                {"ctrl": "newline", "code": "0xFC", "operands": []},
                {"text": line2}
            ],
            "pages": [{
                "lines": [line1, line2],
                "end": "end"
            }]
        })
    };
    let doc = json!({
        "trees": {
            "$add": {
                "50": {
                    "label": "StoryModTree",
                    "is_talk_tree": false,
                    "portrait_operand_bytes": 1,
                    "entries": [
                        make_entry(0, &intro_line, "Step onward into adventure!"),
                        make_entry(1, "Welcome back, traveler.", "Your journey continues."),
                        make_entry(2, "You reached the milestone!", "Progress saved cleanly.")
                    ]
                }
            }
        }
    });
    let mut out = serde_json::to_string_pretty(&doc).expect("static json serialization succeeds");
    out.push('\n');
    out
}

fn starter_story_game_start_patch_json() -> String {
    let doc = json!({
        "title_handoff": {
            "event_index": {
                "value": 0x4000
            }
        }
    });
    let mut out = serde_json::to_string_pretty(&doc).expect("static json serialization succeeds");
    out.push('\n');
    out
}

fn starter_story_plaza_map_json(mod_id: &str) -> String {
    let wall = vec![8_u8; 12];
    let floor = vec![8_u8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 8];
    let rows = vec![
        wall.clone(),
        floor.clone(),
        floor.clone(),
        floor.clone(),
        floor.clone(),
        floor.clone(),
        floor.clone(),
        floor.clone(),
        floor,
        wall,
    ];
    let doc = json!({
        "id": 0x1000,
        "symbol": "StoryPlaza",
        "png": "maps/1000_StoryPlaza.png",
        "dimensions": {
            "cell_pixels": 16,
            "width_cells": 12,
            "height_cells": 10,
            "width_chunks": 6,
            "height_chunks": 5,
            "width_pixels": 192,
            "height_pixels": 160
        },
        "collision": {
            "plane": "bg",
            "plane_byte": 1,
            "width_cells": 12,
            "height_cells": 10,
            "rows": rows
        },
        "music": {
            "changes_music": false,
            "id": 0,
            "symbol": null
        },
        "flags": {
            "dungeon_teleport_index": 0,
            "poison": 0,
            "random_battles": 0,
            "town_teleport": 0
        },
        "dialogue_tree": 50,
        "suppress_retail_triggers": true,
        "custom_triggers": [
            {
                "id": 1,
                "rect": {"x": 5, "y": 4, "width": 1, "height": 1},
                "require_mod_flag": format!("{mod_id}:intro_seen"),
                "forbid_mod_flag": format!("{mod_id}:epilogue_seen"),
                "event_index": 0x4001,
                "once": true,
                "set_mod_flag": format!("{mod_id}:epilogue_seen")
            }
        ],
        "warps": [],
        "npcs": [],
        "treasure_chests": []
    });
    let mut out = serde_json::to_string_pretty(&doc).expect("static json serialization succeeds");
    out.push('\n');
    out
}

/// Generates a minimal, valid 192x160 RGB PNG (clean dark-blue plaza floor with
/// border) using uncompressed DEFLATE blocks so the scaffolded story mod needs
/// no external asset tool or cartridge pixels.
fn starter_story_plaza_png() -> Vec<u8> {
    const W: u32 = 192;
    const H: u32 = 160;
    let mut raw = Vec::with_capacity((H as usize) * (1 + (W as usize) * 3));
    for y in 0..H {
        raw.push(0); // PNG filter type 0 (None)
        let border_y = !(16..H - 16).contains(&y);
        for x in 0..W {
            let border_x = !(16..W - 16).contains(&x);
            let trigger_tile = (80..96).contains(&x) && (64..80).contains(&y);
            let (r, g, b) = if border_x || border_y {
                (28_u8, 42_u8, 72_u8)
            } else if trigger_tile {
                (92_u8, 164_u8, 224_u8)
            } else if ((x / 16) + (y / 16)) % 2 == 0 {
                (44_u8, 66_u8, 108_u8)
            } else {
                (52_u8, 76_u8, 122_u8)
            };
            raw.extend_from_slice(&[r, g, b]);
        }
    }

    // Wrap raw scanlines in a valid zlib stream of stored (uncompressed) blocks.
    let mut zlib = Vec::with_capacity(raw.len() + 64);
    zlib.extend_from_slice(&[0x78, 0x01]); // zlib header (DEFLATE, 32K window)
    let chunks: Vec<&[u8]> = raw.chunks(65_535).collect();
    for (i, chunk) in chunks.iter().enumerate() {
        let is_final = u8::from(i + 1 == chunks.len());
        let len = u16::try_from(chunk.len()).expect("chunk <= 65535");
        zlib.push(is_final);
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(chunk);
    }
    let mut s1: u32 = 1;
    let mut s2: u32 = 0;
    for &byte in &raw {
        s1 = (s1 + u32::from(byte)) % 65_521;
        s2 = (s2 + s1) % 65_521;
    }
    zlib.extend_from_slice(&((s2 << 16) | s1).to_be_bytes());

    let mut out = Vec::with_capacity(zlib.len() + 64);
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&W.to_be_bytes());
    ihdr.extend_from_slice(&H.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // 8-bit RGB
    push_png_chunk(&mut out, *b"IHDR", &ihdr);
    push_png_chunk(&mut out, *b"IDAT", &zlib);
    push_png_chunk(&mut out, *b"IEND", &[]);
    out
}

fn push_png_chunk(out: &mut Vec<u8>, kind: [u8; 4], data: &[u8]) {
    let len = u32::try_from(data.len()).expect("PNG chunk fits u32");
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(&kind);
    out.extend_from_slice(data);
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in kind.iter().chain(data.iter()) {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if (crc & 1) != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    out.extend_from_slice(&(!crc).to_be_bytes());
}

fn starter_story_intro_script(mod_id: &str, mod_name: &str) -> String {
    let clean_name = mod_name.replace(['"', '\n', '\r'], "'");
    format!(
        "# Multi-scene story starter for {clean_name}\n\
         # Wired to New Game via patches/game_start.json -> warps to StoryPlaza (0x1000).\n\
         # Walk one step north onto (5, 4) in StoryPlaza to trigger 02_epilogue.script.\n\
         # Validate with: psiv-pack mod check <pack-dir> <this-mod-dir>\n\
         # Smoke-test with: psiv-pack mod test <pack-dir> <this-mod-dir>\n\
         scene 0x4000\n\
         name \"{clean_name} Intro\"\n\
         \n\
         set_dialogue_tree StoryModTree\n\
         if not mod_flag({mod_id}:intro_seen) {{\n\
             dialogue 0\n\
             set_mod_flag {mod_id}:intro_seen\n\
             set_mod_var {mod_id}:visits 1\n\
         }} else {{\n\
             add_mod_var {mod_id}:visits 1\n\
             dialogue 1\n\
         }}\n\
         # Load StoryPlaza at 8px start coords (10, 8) -> standing cell (5, 5), one tile south of (5, 4).\n\
         load_map StoryPlaza 0x0010 10 8 up\n\
         face leader up\n\
         end\n"
    )
}

fn starter_story_epilogue_script(mod_id: &str, mod_name: &str) -> String {
    let clean_name = mod_name.replace(['"', '\n', '\r'], "'");
    format!(
        "# Follow-up story scene for {clean_name}\n\
         # Triggered by stepping onto (5, 4) in patches/maps/1000_StoryPlaza.json.\n\
         scene 0x4001\n\
         name \"{clean_name} Epilogue\"\n\
         target_map StoryPlaza\n\
         \n\
         set_dialogue_tree StoryModTree\n\
         add_mod_var {mod_id}:visits 1\n\
         if mod_var({mod_id}:visits >= 2) {{\n\
             dialogue 2\n\
         }} else {{\n\
             dialogue 1\n\
         }}\n\
         end\n"
    )
}

fn write_file(
    path: &Path,
    content: &str,
    mod_id: &str,
    rel_label: &str,
    written: &mut Vec<PathBuf>,
) -> Result<(), ModError> {
    write_bytes(path, content.as_bytes(), mod_id, rel_label, written)
}

fn write_bytes(
    path: &Path,
    content: &[u8],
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
    use crate::mods::test_fixtures::overlay_json;
    use crate::mods::{audit_mod_shareability, generate_mod_schemas, load_paths, parse_manifest};
    use crate::scene_script::parse_scene_script;

    fn manifest(id: &str, extra: &serde_json::Value) -> PsivManifest {
        parse_manifest(&overlay_json(id, extra)).expect("valid manifest")
    }

    #[test]
    fn vscode_settings_covers_every_generated_patch_schema() {
        let generated = generate_mod_schemas();
        let mappings = editor_schema_mappings();
        let mapped: std::collections::BTreeSet<&str> =
            mappings.iter().map(|(schema, _)| schema.as_str()).collect();

        assert!(mapped.contains(MOD_SCHEMA_FILE));
        assert!(mapped.contains("scene.schema.json"));
        for schema_rel in generated.keys() {
            if schema_rel.starts_with("patches/") {
                assert!(
                    mapped.contains(schema_rel.as_str()),
                    "the editor mappings miss generated schema `{schema_rel}`"
                );
            }
        }

        let settings: serde_json::Value =
            serde_json::from_str(&vscode_settings_json("../../docs/schemas")).unwrap();
        let schemas = settings["json.schemas"].as_array().unwrap();
        assert_eq!(schemas.len(), mappings.len());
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

        let manifest = manifest(
            "my-campaign",
            &json!({"game": {"psiv": {"entry_map": 0x0010, "entry_spawn": 0}}}),
        );

        let outcome = scaffold_mod_dir(
            &mod_dir,
            &ModScaffoldOptions {
                manifest,
                template: ScaffoldTemplate::Example,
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
        let (overlay, validated) =
            load_paths(&sandbox, std::slice::from_ref(&mod_dir)).expect("overlay validates");
        assert_eq!(overlay.active_packs().len(), 1);
        assert_eq!(overlay.entry_override(), Some((0x0010, 0)));
        assert_eq!(overlay.mod_scenes().len(), 1);
        let battle = validated.battle_files.expect("sandbox has battle files");
        let enemy10 = battle
            .enemies
            .enemies
            .iter()
            .find(|e| e.id == 10)
            .expect("enemy 10");
        assert_eq!(enemy10.hp, 30);

        let notices = audit_mod_shareability(&sandbox, &mod_dir).expect("audit shareability");
        assert!(notices.is_empty(), "expected zero notices, got {notices:?}");
    }

    #[test]
    fn a_scaffolded_total_conversion_must_supply_complete_documents() {
        let scratch = psiv_testkit::scratch_dir("scaffold-tc");
        let mod_dir = scratch.join("standalone-tc");

        let manifest = manifest(
            "standalone-tc",
            &json!({"kind": "total_conversion", "game": {"psiv": {"entry_map": 0x0010}}}),
        );

        scaffold_mod_dir(
            &mod_dir,
            &ModScaffoldOptions {
                manifest,
                template: ScaffoldTemplate::Empty,
                schemas_dir: None,
            },
        )
        .expect("scaffold TC mod dir");

        let sandbox = psiv_testkit::sandbox_pack();
        // The conversion replaces the sandbox as the root, so it must ship
        // every document itself; an empty one names what it lacks.
        let err = load_paths(&sandbox, std::slice::from_ref(&mod_dir))
            .expect_err("an empty total conversion cannot load");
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
                manifest: manifest("demo", &json!({})),
                template: ScaffoldTemplate::Empty,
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
    fn a_spawn_without_a_map_is_refused_before_anything_is_written() {
        assert!(crate::mods::PsivExt::new(None, Some(0)).is_err());
        let err = parse_manifest(&overlay_json(
            "bad-mod",
            &json!({"game": {"psiv": {"entry_spawn": 0}}}),
        ))
        .expect_err("a spawn needs a map");
        assert!(err.detail.contains("entry_spawn"), "{err}");
        assert!(err.detail.contains("/game/psiv"), "{err}");
    }

    #[test]
    fn scaffold_story_template_passes_symbolic_overlay_and_shareability_on_sandbox() {
        let scratch = psiv_testkit::scratch_dir("scaffold-story");
        let mod_dir = scratch.join("echoes-of-algo");
        let manifest = manifest("echoes-of-algo", &json!({"name": "Echoes of Algo"}));

        let outcome = scaffold_mod_dir(
            &mod_dir,
            &ModScaffoldOptions {
                manifest,
                template: ScaffoldTemplate::Story,
                schemas_dir: None,
            },
        )
        .expect("scaffold story mod");

        assert!(mod_dir.join("patches/game_start.json").is_file());
        assert!(mod_dir.join("patches/dialogue/trees.json").is_file());
        assert!(mod_dir.join("patches/maps/1000_StoryPlaza.json").is_file());
        assert!(mod_dir.join("assets/maps/1000_StoryPlaza.png").is_file());
        assert!(mod_dir.join("scenes/01_intro.script").is_file());
        assert!(mod_dir.join("scenes/02_epilogue.script").is_file());
        assert!(!outcome.files.is_empty());

        let sandbox = psiv_testkit::sandbox_pack();
        let (overlay, validated) =
            load_paths(&sandbox, std::slice::from_ref(&mod_dir)).expect("story overlay validates");
        assert_eq!(overlay.mod_scenes().len(), 2);
        assert!(overlay.mod_scenes().contains_key(&0x4000));
        assert!(overlay.mod_scenes().contains_key(&0x4001));
        assert!(validated.game_data.dialogue().unwrap().tree(50).is_some());
        assert!(validated.game_data.map(crate::MapId(0x1000)).is_some());
        assert_eq!(validated.game_data.new_game().unwrap().event_index, 0x4000);

        let notices = audit_mod_shareability(&sandbox, &mod_dir).expect("audit shareability");
        assert!(notices.is_empty(), "expected zero notices, got {notices:?}");
    }
}
