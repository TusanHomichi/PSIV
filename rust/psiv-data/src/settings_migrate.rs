//! `settings.json` versions 1 and 2 to the unified layout (version 3).
//!
//! Versions 1 and 2 share one layout: the four option sections at the top
//! level beside `mods: {enabled, disabled, load_order}`, which overrode each
//! mod's own `mod.json` `enabled` and listed mods to load first. Version 2
//! only added options, which decode to their defaults from a version 1
//! file.
//!
//! Version 3 keeps the options under `game` and replaces the three lists
//! with the kit's ordered entries ([`ModSettings`]): the ids `load_order`
//! named, in that order, then every other id the file or this machine
//! knows, by id. Unlisted overlays start enabled. The pre-kit descriptor's
//! `enabled` and `order` are not part of the settings file.

use super::{
    AudioSettings, GameplaySettings, GraphicsSettings, InputSettings, ModSettings, PlayerSettings,
    PlayerSettingsWire,
};
use kit_diag::{DecodeMode, JsonPointer};
use kit_pack::manifest::PackId;
use kit_pack::resolver::ModEntry;
use kit_settings::{Chain, MigrationContext, MigrationError, Settings};
use serde::Deserialize;
use std::collections::BTreeSet;

/// The version 1 and 2 layout.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub(super) struct Legacy {
    /// Read by the chain before decoding; present in every legacy file.
    #[serde(rename = "format_version")]
    _version: u32,
    graphics: GraphicsSettings,
    audio: AudioSettings,
    gameplay: GameplaySettings,
    input: InputSettings,
    mods: LegacyMods,
}

/// The version 1 and 2 mod lists.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct LegacyMods {
    enabled: Vec<String>,
    disabled: Vec<String>,
    load_order: Vec<String>,
}

/// Every layout `settings.json` has had, oldest first.
pub(super) fn chain() -> Chain<Settings<PlayerSettings>> {
    Chain::<Legacy>::start(1, DecodeMode::Strict)
        .then::<Legacy>(DecodeMode::Strict, |v1, _| Ok(v1))
        .then::<Settings<PlayerSettings>>(DecodeMode::Strict, unify)
}

fn invalid(pointer: JsonPointer, reason: &'static str) -> MigrationError {
    MigrationError::Invalid { pointer, reason }
}

/// Version 2 to version 3.
fn unify(v2: Legacy, cx: &MigrationContext) -> Result<Settings<PlayerSettings>, MigrationError> {
    let game = PlayerSettings::try_from(PlayerSettingsWire {
        graphics: v2.graphics,
        audio: v2.audio,
        gameplay: v2.gameplay,
        input: v2.input,
    })
    .map_err(|e| invalid(e.pointer(), e.reason()))?;
    Ok(Settings::new(legacy_mods(&v2.mods, cx)?, game))
}

/// One legacy list's ids, trimmed, blanks and repeats dropped.
fn ids(list: &[String], key: &str) -> Result<Vec<PackId>, MigrationError> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for (i, raw) in list.iter().enumerate() {
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        // 1.0.x allowed a leading dash or underscore. No kit pack can have
        // that id. Leave it in the migration backup without guessing a rename.
        if raw.starts_with(['-', '_'])
            && raw.len() <= 64
            && raw
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
        {
            eprintln!("settings: skipping obsolete mod id `{raw}` at /mods/{key}/{i}");
            continue;
        }
        let id = PackId::new(raw).map_err(|_| {
            invalid(
                JsonPointer::from_tokens(["mods", key, &i.to_string()]),
                "not a valid mod id",
            )
        })?;
        if seen.insert(id.clone()) {
            out.push(id);
        }
    }
    Ok(out)
}

fn legacy_mods(mods: &LegacyMods, cx: &MigrationContext) -> Result<ModSettings, MigrationError> {
    let enabled = ids(&mods.enabled, "enabled")?;
    let disabled = ids(&mods.disabled, "disabled")?;
    let load_order = ids(&mods.load_order, "load_order")?;
    if let Some(i) = disabled.iter().position(|id| enabled.contains(id)) {
        return Err(invalid(
            JsonPointer::from_tokens(["mods", "disabled", &i.to_string()]),
            "a mod both enabled and disabled",
        ));
    }
    let overlays = cx
        .packs
        .iter()
        .filter(|p| !p.kind.is_root())
        .map(|p| p.id.clone());
    let rest: BTreeSet<PackId> = enabled
        .iter()
        .chain(&disabled)
        .cloned()
        .chain(overlays)
        .filter(|id| !load_order.contains(id))
        .collect();
    let entries = load_order
        .into_iter()
        .chain(rest)
        .map(|id| {
            let on = !disabled.contains(&id)
                && (enabled.contains(&id)
                    || cx
                        .packs
                        .iter()
                        .find(|p| p.id == id)
                        .is_none_or(|p| p.enabled_by_default));
            ModEntry { id, enabled: on }
        })
        .collect();
    Ok(ModSettings {
        root: None,
        entries,
    })
}
