//! PSIV settings: v1 (pre-743c48ac), v2 (today) and the unified v3.
//!
//! The spike models a representative subset of each section (enough to
//! show additive v1 -> v2 defaults and the mod-list conversion); a real
//! port would reuse PSIV's full section structs unchanged.

use reborn_kit::json::{DecodeMode, JsonPointer};
use reborn_kit::{
    Chain, GameSettings, MigrationContext, MigrationError, ModEntry, ModSettings, PackId, PackKind,
    Settings,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Graphics section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Graphics {
    /// Aspect mode name.
    pub aspect_mode: String,
    /// Window scale.
    pub window_scale: u8,
    /// UI scale (v2).
    pub ui_scale_pct: u8,
}

impl Default for Graphics {
    fn default() -> Self {
        Self {
            aspect_mode: "original".into(),
            window_scale: 3,
            ui_scale_pct: 100,
        }
    }
}

/// Audio section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Audio {
    /// Master volume.
    pub master_pct: u8,
    /// Muted.
    pub muted: bool,
    /// Mute when the window loses focus (v2).
    pub mute_on_unfocus: bool,
}

impl Default for Audio {
    fn default() -> Self {
        Self {
            master_pct: 80,
            muted: false,
            mute_on_unfocus: false,
        }
    }
}

/// The unified game block.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct PsivSettings {
    /// Graphics.
    pub graphics: Graphics,
    /// Audio.
    pub audio: Audio,
}

/// v1 graphics (no `ui_scale_pct`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct GraphicsV1 {
    /// Aspect mode name.
    pub aspect_mode: String,
    /// Window scale.
    pub window_scale: u8,
}

impl Default for GraphicsV1 {
    fn default() -> Self {
        let g = Graphics::default();
        Self {
            aspect_mode: g.aspect_mode,
            window_scale: g.window_scale,
        }
    }
}

/// v1 audio (no `mute_on_unfocus`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct AudioV1 {
    /// Master volume.
    pub master_pct: u8,
    /// Muted.
    pub muted: bool,
}

impl Default for AudioV1 {
    fn default() -> Self {
        Self {
            master_pct: Audio::default().master_pct,
            muted: false,
        }
    }
}

/// PSIV's `mods` section in v1 and v2.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct LegacyMods {
    /// Explicitly enabled ids.
    pub enabled: Vec<String>,
    /// Explicitly disabled ids.
    pub disabled: Vec<String>,
    /// Ids loaded first, in this order.
    pub load_order: Vec<String>,
}

/// v1 file.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct V1 {
    /// Always 1.
    pub format_version: u32,
    /// Graphics.
    #[serde(default)]
    pub graphics: GraphicsV1,
    /// Audio.
    #[serde(default)]
    pub audio: AudioV1,
    /// Mods.
    #[serde(default)]
    pub mods: LegacyMods,
}

/// v2 file.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct V2 {
    /// Always 2.
    pub format_version: u32,
    /// Graphics.
    #[serde(default)]
    pub graphics: Graphics,
    /// Audio.
    #[serde(default)]
    pub audio: Audio,
    /// Mods.
    #[serde(default)]
    pub mods: LegacyMods,
}

#[allow(
    clippy::unnecessary_wraps,
    reason = "every chain step may fail; this one cannot"
)]
fn v1_to_v2(v1: V1, _: &MigrationContext) -> Result<V2, MigrationError> {
    Ok(V2 {
        format_version: 2,
        graphics: Graphics {
            aspect_mode: v1.graphics.aspect_mode,
            window_scale: v1.graphics.window_scale,
            ..Graphics::default()
        },
        audio: Audio {
            master_pct: v1.audio.master_pct,
            muted: v1.audio.muted,
            ..Audio::default()
        },
        mods: v1.mods,
    })
}

fn dedup(list: &[String]) -> Vec<&str> {
    let mut seen = BTreeSet::new();
    list.iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty() && seen.insert(*s))
        .collect()
}

fn pack_id(raw: &str, list: &str, index: usize) -> Result<PackId, MigrationError> {
    PackId::new(raw).map_err(|_| MigrationError::Invalid {
        pointer: JsonPointer::from_tokens(["mods", list, &index.to_string()]),
        reason: "not a valid pack id",
    })
}

/// PSIV's `{enabled, disabled, load_order}` as explicit entries: listed ids
/// first in their order, then every other known or named pack by id. A pack
/// is enabled when not disabled and either explicitly enabled or enabled by
/// its (legacy) descriptor, exactly PSIV's activation rule.
pub fn legacy_mods(
    mods: &LegacyMods,
    cx: &MigrationContext,
) -> Result<ModSettings, MigrationError> {
    let enabled = dedup(&mods.enabled);
    let disabled = dedup(&mods.disabled);
    if let Some(index) = disabled.iter().position(|id| enabled.contains(id)) {
        return Err(MigrationError::Invalid {
            pointer: JsonPointer::from_tokens(["mods", "disabled", &index.to_string()]),
            reason: "id is both enabled and disabled",
        });
    }
    let active = |id: &str| {
        !disabled.contains(&id)
            && (enabled.contains(&id) || cx.find(id).is_none_or(|p| p.enabled_by_default))
    };
    let mut entries: Vec<ModEntry> = Vec::new();
    let mut push = |id: PackId| {
        if !entries.iter().any(|e| e.id == id) {
            entries.push(ModEntry {
                enabled: active(id.as_str()),
                id,
            });
        }
    };
    for (i, raw) in dedup(&mods.load_order).into_iter().enumerate() {
        push(pack_id(raw, "load_order", i)?);
    }
    let mut rest: Vec<PackId> = cx
        .packs
        .iter()
        .filter(|p| matches!(p.kind, PackKind::Overlay | PackKind::TotalConversion))
        .map(|p| p.id.clone())
        .collect();
    for (list, ids) in [("enabled", &enabled), ("disabled", &disabled)] {
        for (i, raw) in ids.iter().enumerate() {
            rest.push(pack_id(raw, list, i)?);
        }
    }
    rest.sort();
    rest.into_iter().for_each(push);
    Ok(ModSettings {
        root: None,
        entries,
    })
}

fn v2_to_unified(v2: V2, cx: &MigrationContext) -> Result<Settings<PsivSettings>, MigrationError> {
    let mods = legacy_mods(&v2.mods, cx)?;
    Ok(Settings::new(
        mods,
        PsivSettings {
            graphics: v2.graphics,
            audio: v2.audio,
        },
    ))
}

impl GameSettings for PsivSettings {
    fn migrations() -> Chain<Settings<Self>> {
        Chain::<V1>::start(1, DecodeMode::Strict)
            .then::<V2>(DecodeMode::Strict, v1_to_v2)
            .then::<Settings<Self>>(DecodeMode::Strict, v2_to_unified)
    }
}
