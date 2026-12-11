//! Pendulum settings: v1 (`version`, lenient, `pack_order`) and the
//! unified v2. The spike models a representative subset of each section.

use reborn_kit::json::{DecodeMode, JsonPointer};
use reborn_kit::{
    Chain, GameSettings, MigrationContext, MigrationError, ModEntry, ModSettings, PackKind,
    Settings,
};
use serde::{Deserialize, Serialize};

/// Graphics section.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Graphics {
    /// Fullscreen.
    pub fullscreen: bool,
    /// Aspect mode name.
    pub aspect_mode: String,
}

/// Audio section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Audio {
    /// Master volume.
    pub master_volume: u8,
}

impl Default for Audio {
    fn default() -> Self {
        Self { master_volume: 80 }
    }
}

/// The unified game block.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct PendulumSettings {
    /// Graphics.
    pub graphics: Graphics,
    /// Audio.
    pub audio: Audio,
}

fn default_pack_order() -> Vec<String> {
    vec!["sandbox".to_owned()]
}

/// v1 file (written without `deny_unknown_fields`, so read leniently).
#[derive(Debug, Clone, Deserialize)]
pub struct V1 {
    /// Version (absent means 1).
    #[serde(default)]
    pub version: u32,
    /// Graphics.
    #[serde(default)]
    pub graphics: Graphics,
    /// Audio.
    #[serde(default)]
    pub audio: Audio,
    /// Root first, then overlays; ids or folder paths.
    #[serde(default = "default_pack_order")]
    pub pack_order: Vec<String>,
}

fn invalid(index: usize, reason: &'static str) -> MigrationError {
    MigrationError::Invalid {
        pointer: JsonPointer::from_tokens(["pack_order", &index.to_string()]),
        reason,
    }
}

/// `pack_order` as a root choice plus explicit entries: listed overlays
/// enabled in order, then every other discovered overlay or total
/// conversion *disabled* (they were not mounted, and "new packs start
/// enabled" must not switch them on). A name that matches no discovered
/// pack fails the migration (the file is kept aside, not guessed at).
pub fn pack_order(order: &[String], cx: &MigrationContext) -> Result<ModSettings, MigrationError> {
    let mut root = None;
    let mut entries: Vec<ModEntry> = Vec::new();
    for (i, raw) in order.iter().enumerate() {
        let pack = cx
            .find(raw)
            .ok_or_else(|| invalid(i, "names no discovered pack"))?;
        if root.as_ref() == Some(&pack.id) || entries.iter().any(|e| e.id == pack.id) {
            return Err(invalid(i, "repeats a pack"));
        }
        match (i, pack.kind) {
            (0, PackKind::Base | PackKind::Sandbox) => root = Some(pack.id.clone()),
            (0, PackKind::Overlay) => return Err(invalid(i, "the first pack must be a root")),
            (0, PackKind::TotalConversion) | (_, PackKind::Overlay) => {
                entries.push(ModEntry {
                    id: pack.id.clone(),
                    enabled: true,
                });
            }
            _ => return Err(invalid(i, "only the first pack may be a root")),
        }
    }
    let mut rest: Vec<&reborn_kit::PackId> = cx
        .packs
        .iter()
        .filter(|p| matches!(p.kind, PackKind::Overlay | PackKind::TotalConversion))
        .map(|p| &p.id)
        .filter(|id| !entries.iter().any(|e| e.id == **id))
        .collect();
    rest.sort();
    entries.extend(rest.into_iter().map(|id| ModEntry {
        id: id.clone(),
        enabled: false,
    }));
    Ok(ModSettings { root, entries })
}

fn v1_to_unified(
    v1: V1,
    cx: &MigrationContext,
) -> Result<Settings<PendulumSettings>, MigrationError> {
    let mods = pack_order(&v1.pack_order, cx)?;
    Ok(Settings::new(
        mods,
        PendulumSettings {
            graphics: v1.graphics,
            audio: v1.audio,
        },
    ))
}

impl GameSettings for PendulumSettings {
    const LEGACY_VERSION_KEY: Option<&'static str> = Some("version");
    const MISSING_VERSION: Option<u32> = Some(1);

    fn migrations() -> Chain<Settings<Self>> {
        Chain::<V1>::start(1, DecodeMode::Lenient)
            .then::<Settings<Self>>(DecodeMode::Strict, v1_to_unified)
    }
}
