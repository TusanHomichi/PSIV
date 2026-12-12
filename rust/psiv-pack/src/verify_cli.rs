//! ROM-free `psiv-pack verify <pack-dir>` self-check subcommand (#134).
//!
//! Validates a runtime pack (`packs/sandbox/` or any extracted `runtime-pack/`)
//! without requiring a cartridge ROM:
//! - Parses `manifest.json` and checks `format_version` is in the supported
//!   compatibility range (`2..=4`).
//! - Runs full fail-closed loaders: [`GameData::load`], [`BattleFiles::load`],
//!   [`CommandUiArt::load`], and [`DamageDigitArt::load`].
//! - Verifies every referenced asset file exists on disk and is non-empty.
//! - Computes a deterministic SHA-256 digest of `manifest.json` and key pack
//!   tables and prints a concise structured report.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path};
use std::process::ExitCode;

use psiv_data::mods::catalog::root_manifest_at;
use psiv_data::{
    BattleFiles, COMMAND_UI_ART_PATH, CommandUiArt, DAMAGE_DIGIT_ART_PATH, DamageDigitArt,
    FUSION_ART_PATH, FusionArt, GameData, Manifest, PACK_FORMAT_VERSION,
};
use psiv_pack::PackError;
use sha2::{Digest as _, Sha256};

pub const VERIFY_USAGE: &str = "usage: psiv-pack verify <pack-dir>";

const KEY_TABLES: &[&str] = &[
    "manifest.json",
    "game_start.json",
    "guild/guild.json",
    "fifth/fifth.json",
    "shops.json",
    "travel.json",
    "ship_menu/ship_menu.json",
    "presentation/panels.json",
    "presentation/credits.json",
    "title/sound_test.json",
    "title/palette_cycle.json",
    "dialogue/trees.json",
    "dialogue/font.json",
    "dialogue/window.json",
    "dialogue/portraits.json",
    "sprites/party.json",
    "sprites/npcs.json",
    "sprites/vehicles.json",
    "battle/enemies.json",
    "battle/formations.json",
    "battle/levels.json",
    "battle/abilities.json",
    "battle/characters.json",
    "battle/equipment.json",
    "battle/enemy_animations.json",
    "battle/art/backgrounds.json",
    COMMAND_UI_ART_PATH,
    DAMAGE_DIGIT_ART_PATH,
    FUSION_ART_PATH,
];

pub fn run_verify(args: &[String]) -> Result<ExitCode, PackError> {
    let mut positional = Vec::new();
    let mut flags_end = false;
    for arg in args {
        if !flags_end && arg == "--" {
            flags_end = true;
        } else if !flags_end && arg.starts_with("--") {
            return Err(PackError(format!("unknown flag {arg}\n{VERIFY_USAGE}")));
        } else {
            positional.push(arg);
        }
    }
    let [pack_arg] = positional.as_slice() else {
        return Err(PackError(VERIFY_USAGE.into()));
    };
    let pack_dir = Path::new(pack_arg);
    if !pack_dir.is_dir() {
        return Err(PackError(format!(
            "pack directory `{}` does not exist or is not a directory",
            pack_dir.display()
        )));
    }

    // 1. Parse manifest.json and verify format_version is supported (2..=4).
    let manifest_path = pack_dir.join("manifest.json");
    let manifest_text = fs::read_to_string(&manifest_path)
        .map_err(|e| PackError(format!("could not read {}: {e}", manifest_path.display())))?;
    let manifest: Manifest = serde_json::from_str(&manifest_text)
        .map_err(|e| PackError(format!("invalid {}: {e}", manifest_path.display())))?;
    if manifest.format_version != PACK_FORMAT_VERSION {
        return Err(PackError(format!(
            "pack format {} is not this build's {PACK_FORMAT_VERSION}; rebuild the pack with this psiv-pack",
            manifest.format_version
        )));
    }
    root_manifest_at(pack_dir).map_err(|e| PackError(e.to_string()))?;

    // 2. Full fail-closed schema loaders (zero ROM needed).
    let game_data = GameData::load(pack_dir).map_err(|e| PackError(e.to_string()))?;
    let battle = BattleFiles::load(pack_dir).map_err(|e| PackError(e.to_string()))?;
    let _command_ui = CommandUiArt::load(pack_dir).map_err(|e| PackError(e.to_string()))?;
    let _damage_digits = DamageDigitArt::load(pack_dir).map_err(|e| PackError(e.to_string()))?;
    let fusion_art = FusionArt::load(pack_dir).map_err(|e| PackError(e.to_string()))?;

    // 3. Collect and verify all referenced asset files exist on disk and are non-empty.
    let assets = collect_referenced_assets(&game_data, &fusion_art);
    verify_assets_on_disk(pack_dir, &assets)?;

    // 4. Deterministic SHA-256 digest of manifest.json + key tables + map JSONs.
    let digest = compute_pack_digest(pack_dir, &manifest)?;

    let (dialogue_trees, dialogue_entries) = match game_data.dialogue() {
        Some(d) => (d.trees.trees.len(), d.trees.entry_count),
        None => (0, 0),
    };

    println!("verify ok: {}", pack_dir.display());
    println!("  format_version: {}", manifest.format_version);
    println!("  maps:           {}", game_data.len());
    println!("  dialogue_trees: {dialogue_trees} ({dialogue_entries} entries)");
    println!(
        "  battle:         {} enemies, {} formations ({} boss)",
        battle.enemies.enemies.len(),
        battle.formations.formations.len(),
        battle.formations.boss_formations.len(),
    );
    println!("  assets_checked: {} file(s)", assets.len());
    println!("  digest:         {digest}");
    Ok(ExitCode::SUCCESS)
}

fn collect_referenced_assets(game_data: &GameData, fusion_art: &FusionArt) -> BTreeSet<String> {
    let mut assets = BTreeSet::new();

    for entry in &game_data.manifest().maps {
        assets.insert(entry.json.clone());
        assets.insert(entry.png.clone());
    }
    for (_, record) in game_data.maps() {
        assets.insert(record.png.clone());
        if let Some(over) = &record.png_over {
            assets.insert(over.clone());
        }
        for (src, idx) in &record.map_update_images {
            assets.insert(src.clone());
            assets.insert(idx.clone());
        }
        for (base_img, frames) in &record.art_cycle_images {
            assets.insert(base_img.clone());
            for frame in frames {
                assets.insert(frame.clone());
            }
        }
        for variant in &record.layout_variants {
            assets.insert(variant.png.clone());
            if let Some(over) = &variant.png_over {
                assets.insert(over.clone());
            }
        }
        if let Some(patch_tiles) = &record.patch_tiles {
            assets.insert(patch_tiles.png.clone());
            if let Some(over) = &patch_tiles.png_over {
                assets.insert(over.clone());
            }
        }
    }
    for sheet in game_data.sheets().values() {
        assets.insert(sheet.png.clone());
    }
    if let Some(dialogue) = game_data.dialogue() {
        assets.insert(dialogue.font.png.clone());
        assets.insert(dialogue.window.png.clone());
        for portrait in &dialogue.portraits.portraits {
            assets.insert(portrait.png.clone());
        }
    }
    if let Some(shops) = game_data.shops() {
        for portrait in &shops.portraits {
            assets.insert(portrait.png.clone());
        }
    }
    if let Some(travel) = game_data.travel() {
        for world_map in &travel.world_maps {
            assets.insert(world_map.png.clone());
        }
    }
    for frame in &fusion_art.frames {
        assets.insert(frame.png.clone());
    }

    assets
}

fn verify_assets_on_disk(pack_dir: &Path, assets: &BTreeSet<String>) -> Result<(), PackError> {
    let mut missing = Vec::new();
    for rel in assets {
        if !is_safe_rel_path(rel) {
            return Err(PackError(format!(
                "invalid pack-relative asset path `{rel}` (absolute or parent traversal)"
            )));
        }
        let full = pack_dir.join(rel);
        match fs::metadata(&full) {
            Ok(meta) if meta.is_file() && meta.len() > 0 => {}
            Ok(meta) if meta.is_file() => missing.push(format!("{rel} (empty file)")),
            Ok(_) => missing.push(format!("{rel} (not a regular file)")),
            Err(_) => missing.push(format!("{rel} (missing)")),
        }
    }
    if !missing.is_empty() {
        let preview: Vec<&str> = missing.iter().take(10).map(String::as_str).collect();
        let extra = missing.len().saturating_sub(preview.len());
        let suffix = if extra > 0 {
            format!(" (+ {extra} more)")
        } else {
            String::new()
        };
        return Err(PackError(format!(
            "{} referenced asset file(s) missing or invalid: {}{suffix}",
            missing.len(),
            preview.join(", ")
        )));
    }
    Ok(())
}

fn is_safe_rel_path(rel: &str) -> bool {
    if rel.is_empty() {
        return false;
    }
    let path = Path::new(rel);
    !path.is_absolute() && path.components().all(|c| matches!(c, Component::Normal(_)))
}

fn compute_pack_digest(pack_dir: &Path, manifest: &Manifest) -> Result<String, PackError> {
    let mut rel_paths = BTreeSet::new();
    for &table in KEY_TABLES {
        if pack_dir.join(table).is_file() {
            rel_paths.insert(table.to_owned());
        }
    }
    for entry in &manifest.maps {
        rel_paths.insert(entry.json.clone());
    }

    let mut hasher = Sha256::new();
    for rel in rel_paths {
        let full = pack_dir.join(&rel);
        let bytes = fs::read(&full)
            .map_err(|e| PackError(format!("could not hash {}: {e}", full.display())))?;
        hasher.update(rel.as_bytes());
        hasher.update([0_u8]);
        hasher.update((bytes.len() as u64).to_le_bytes());
        hasher.update(&bytes);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    Ok(hex)
}
