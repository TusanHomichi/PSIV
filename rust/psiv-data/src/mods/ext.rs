//! PSIV's block of `mod.json` (`"game": {"psiv": {...}}`) and the
//! migration hints for the pre-kit `mod.json` layout.

use kit_diag::DecodeErrorKind;
use kit_pack::manifest::{GameExt, PackKind, PackManifest};
use kit_pack::{KitPackError, KitPackErrorKind};
use schemars::JsonSchema;
use schemars::generate::SchemaSettings;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A PSIV pack's `mod.json`.
pub type PsivManifest = PackManifest<PsivExt>;

fn is_false(value: &bool) -> bool {
    !*value
}

/// `"game": {"psiv": {...}}` in `mod.json`. Decoding refuses a spawn
/// without a map, so a pack that opens always has a coherent entry.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(try_from = "PsivExtWire")]
pub struct PsivExt {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    entry_map: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    entry_spawn: Option<u16>,
    #[serde(default, skip_serializing_if = "is_false")]
    suppress_retail_triggers: bool,
}

/// The `game.psiv` block as written.
#[derive(Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(extend(
    "if" = {"required": ["entry_spawn"], "properties": {"entry_spawn": {"type": "integer"}}},
    "then" = {"required": ["entry_map"], "properties": {"entry_map": {"type": "integer"}}}
))]
struct PsivExtWire {
    /// Map a new game starts on while this pack is active.
    #[serde(default)]
    entry_map: Option<u16>,
    /// Entrance index on `entry_map` (needs `entry_map`; default 0).
    #[serde(default)]
    entry_spawn: Option<u16>,
    /// Campaign mode: suppress compiled retail field triggers across all maps.
    #[serde(default)]
    suppress_retail_triggers: bool,
}

impl TryFrom<PsivExtWire> for PsivExt {
    type Error = &'static str;

    fn try_from(wire: PsivExtWire) -> Result<Self, Self::Error> {
        let mut ext = Self::new(wire.entry_map, wire.entry_spawn)?;
        ext.suppress_retail_triggers = wire.suppress_retail_triggers;
        Ok(ext)
    }
}

impl PsivExt {
    /// The block for a new-game entry point.
    ///
    /// # Errors
    ///
    /// `entry_spawn` without `entry_map`.
    pub const fn new(
        entry_map: Option<u16>,
        entry_spawn: Option<u16>,
    ) -> Result<Self, &'static str> {
        if entry_spawn.is_some() && entry_map.is_none() {
            return Err("`entry_spawn` needs `entry_map`");
        }
        Ok(Self {
            entry_map,
            entry_spawn,
            suppress_retail_triggers: false,
        })
    }

    /// Sets campaign-mode retail trigger suppression.
    #[must_use]
    pub const fn with_suppress_retail_triggers(mut self, suppress: bool) -> Self {
        self.suppress_retail_triggers = suppress;
        self
    }

    /// Whether this pack suppresses compiled retail field triggers globally.
    #[must_use]
    pub const fn suppress_retail_triggers(&self) -> bool {
        self.suppress_retail_triggers
    }

    /// The map a new game starts on, when this pack sets one.
    #[must_use]
    pub const fn entry_map(&self) -> Option<u16> {
        self.entry_map
    }

    /// The entrance on [`Self::entry_map`], when written.
    #[must_use]
    pub const fn entry_spawn(&self) -> Option<u16> {
        self.entry_spawn
    }

    /// The new-game entry point `(map, spawn)`, when this pack sets one.
    #[must_use]
    pub fn entry(&self) -> Option<(u16, u16)> {
        self.entry_map
            .map(|map| (map, self.entry_spawn.unwrap_or(0)))
    }
}

impl GameExt for PsivExt {
    const NAMESPACE: &'static str = "psiv";

    /// A new entry point changes where saves begin, so even an art-only
    /// overlay that sets one plays in its own save folder. The base pack's
    /// entry is the game's own.
    fn affects_saves(&self, kind: PackKind) -> bool {
        (self.entry_map.is_some() || self.suppress_retail_triggers) && kind != PackKind::Base
    }

    fn schema() -> Value {
        let generator = SchemaSettings::draft2020_12().into_generator();
        let mut schema = generator.into_root_schema_for::<Self>().to_value();
        if let Some(object) = schema.as_object_mut() {
            object.remove("$schema");
            object.remove("title");
        }
        schema
    }
}

/// A key of the pre-kit `mod.json` layout and what replaces it.
const LEGACY_KEYS: &[(&str, &str)] = &[
    (
        "format_version",
        "write `\"schema_version\": 1` instead of `format_version`",
    ),
    (
        "author",
        "write the credit as a list: `\"authors\": [\"...\"]`",
    ),
    (
        "pack_format_version",
        "remove it: every patch is checked against the pack this build reads",
    ),
    (
        "order",
        "remove it: the Mods screen keeps the load order, and `load_after` or \
         `load_before` state what this pack must follow or precede",
    ),
    (
        "enabled",
        "remove it: new mods start enabled, and the Mods screen turns them on and off",
    ),
    (
        "dependencies",
        "rename it to `requires`, an object of id to version range: \
         `\"requires\": {\"other-mod\": \"*\"}`",
    ),
    (
        "replaces_base",
        "remove it and set `\"kind\": \"total_conversion\"` on a pack that \
         supplies complete tables",
    ),
    (
        "entry_map",
        "move it into the game block: `\"game\": {\"psiv\": {\"entry_map\": ...}}`",
    ),
    (
        "entry_spawn",
        "move it into the game block: `\"game\": {\"psiv\": {\"entry_spawn\": ...}}`",
    ),
];

/// How to update a `mod.json` written for the pre-kit layout, when `error`
/// is one of its keys refused at the top level.
#[must_use]
pub fn legacy_manifest_hint(error: &KitPackError) -> Option<&'static str> {
    let KitPackErrorKind::Decode(DecodeErrorKind::UnknownField { field, .. }) = &*error.kind else {
        return None;
    };
    let at_top = error
        .at
        .as_ref()
        .is_none_or(|at| at.pointer.tokens().len() <= 1);
    if !at_top {
        return None;
    }
    LEGACY_KEYS
        .iter()
        .find(|(key, _)| key == field)
        .map(|(_, hint)| *hint)
}

/// The `mod.json` `psiv-pack` writes into a root pack it builds: `Base` for
/// the pack built from the cartridge, `Sandbox` for the zero-ROM starter.
///
/// # Panics
///
/// On a kind that `psiv-pack` never builds (`Overlay`, `TotalConversion`).
#[must_use]
pub fn root_manifest(kind: PackKind) -> Value {
    let (id, name, description) = match kind {
        PackKind::Base => (
            "psiv",
            "PSIV",
            "The game's data, built on this machine from the cartridge.",
        ),
        PackKind::Sandbox => (
            "sandbox",
            "PSIV sandbox",
            "An original zero-ROM starter pack: two maps, one hero, procedural art.",
        ),
        other => panic!("psiv-pack builds no {} root", other.as_str()),
    };
    serde_json::json!({
        "schema_version": 1,
        "id": id,
        "name": name,
        "version": "1.0.0",
        "kind": kind,
        "description": description,
    })
}

/// Parses `value` as a `mod.json` exactly as discovery would.
///
/// # Errors
///
/// The located decode error (with the pre-kit hint).
pub fn parse_manifest(value: &Value) -> Result<PsivManifest, super::ModError> {
    let owner = value
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("mod")
        .to_owned();
    let text = serde_json::to_vec_pretty(value).map_err(|e| {
        super::ModError::new(
            &owner,
            super::MOD_MANIFEST_FILE,
            format!("encode failed: {e}"),
        )
    })?;
    let mut sources = kit_diag::SourceMap::new();
    let (file, node) = sources
        .parse("mod.json", super::MOD_MANIFEST_FILE, text)
        .map_err(|(_, e)| super::ModError::new(&owner, super::MOD_MANIFEST_FILE, e.to_string()))?;
    PsivManifest::from_node(file, &node)
        .map_err(|e| super::ModError::from_kit(&e, &owner, &sources))
}
