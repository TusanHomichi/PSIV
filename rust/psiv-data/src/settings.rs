//! Persisted user configuration (`settings.json`) shared across tools and the Godot client.
//!
//! All numeric settings use integer types and bounded percentages so `psiv-data` remains
//! deterministic and free of floating-point arithmetic.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::io;
use std::path::Path;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Format version written to `settings.json`.
pub const SETTINGS_FORMAT_VERSION: u32 = 1;

/// Default filename for persisted user settings inside the workspace / user data directory.
pub const SETTINGS_FILE: &str = "settings.json";

/// Relative filename of the published `settings.json` JSON Schema under `docs/schemas/`.
pub const SETTINGS_SCHEMA_FILE: &str = "settings.schema.json";

/// Presentation aspect-ratio policy for the playfield viewport.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AspectMode {
    /// Preserve the 4:3 CRT television display aspect (with 320x224 content width-stretched slightly to 4:3).
    #[default]
    Retail4x3,
    /// Use square 1:1 game pixels (exact 10:7 storage aspect ratio of 320x224).
    SquarePixels,
    /// Expand horizontal field presentation to 16:9 when inside full-frame field/title view.
    WidescreenField,
    /// Fill the entire window regardless of aspect ratio.
    Stretch,
}

impl AspectMode {
    /// Ordered variants for UI cycling.
    pub const ALL: &'static [Self] = &[
        Self::Retail4x3,
        Self::SquarePixels,
        Self::WidescreenField,
        Self::Stretch,
    ];

    /// Return the next mode in cycle order.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Retail4x3 => Self::SquarePixels,
            Self::SquarePixels => Self::WidescreenField,
            Self::WidescreenField => Self::Stretch,
            Self::Stretch => Self::Retail4x3,
        }
    }

    /// Return the previous mode in cycle order.
    #[must_use]
    pub const fn prev(self) -> Self {
        match self {
            Self::Retail4x3 => Self::Stretch,
            Self::SquarePixels => Self::Retail4x3,
            Self::WidescreenField => Self::SquarePixels,
            Self::Stretch => Self::WidescreenField,
        }
    }

    /// Human-readable label for menus.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Retail4x3 => "4:3 CRT PAR",
            Self::SquarePixels => "1:1 Square",
            Self::WidescreenField => "16:9 Field",
            Self::Stretch => "Stretch",
        }
    }
}

/// Viewport pixel scaling policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ScalingMode {
    /// Scale smoothly to fill the largest rectangle allowed by `AspectMode`.
    #[default]
    Fit,
    /// Lock scale factor to an integer multiple of the native pixel grid when it fits.
    Integer,
}

impl ScalingMode {
    /// Ordered variants for UI cycling.
    pub const ALL: &'static [Self] = &[Self::Fit, Self::Integer];

    /// Return the next mode in cycle order.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Fit => Self::Integer,
            Self::Integer => Self::Fit,
        }
    }

    /// Return the previous mode in cycle order.
    #[must_use]
    pub const fn prev(self) -> Self {
        self.next()
    }

    /// Human-readable label for menus.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Fit => "Fit Window",
            Self::Integer => "Integer Scale",
        }
    }
}

/// Post-processing shader preset applied by the presentation layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ShaderPreset {
    /// Raw nearest-neighbor pixels with no shader effects.
    CrispRaw,
    /// Crisp upscaling with fractional subpixel anti-shimmer filtering.
    #[default]
    SharpBilinear,
    /// Light scanlines and subtle phosphor warmth.
    CrtSubtle,
    /// Classic CRT scanlines, aperture grille mask, curvature, and corner vignette.
    CrtClassic,
    /// Horizontal NTSC/Genesis composite chroma-bleed simulation.
    CompositeDither,
}

impl ShaderPreset {
    /// Ordered variants for UI cycling.
    pub const ALL: &'static [Self] = &[
        Self::CrispRaw,
        Self::SharpBilinear,
        Self::CrtSubtle,
        Self::CrtClassic,
        Self::CompositeDither,
    ];

    /// Return the next preset in cycle order.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::CrispRaw => Self::SharpBilinear,
            Self::SharpBilinear => Self::CrtSubtle,
            Self::CrtSubtle => Self::CrtClassic,
            Self::CrtClassic => Self::CompositeDither,
            Self::CompositeDither => Self::CrispRaw,
        }
    }

    /// Return the previous preset in cycle order.
    #[must_use]
    pub const fn prev(self) -> Self {
        match self {
            Self::CrispRaw => Self::CompositeDither,
            Self::SharpBilinear => Self::CrispRaw,
            Self::CrtSubtle => Self::SharpBilinear,
            Self::CrtClassic => Self::CrtSubtle,
            Self::CompositeDither => Self::CrtClassic,
        }
    }

    /// Human-readable label for menus.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::CrispRaw => "Crisp Raw",
            Self::SharpBilinear => "Sharp Bilinear",
            Self::CrtSubtle => "CRT Subtle",
            Self::CrtClassic => "CRT Classic",
            Self::CompositeDither => "Composite",
        }
    }
}

/// Native OS window presentation mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WindowMode {
    /// Resizable OS window.
    #[default]
    Windowed,
    /// Fullscreen borderless desktop window.
    BorderlessFullscreen,
}

impl WindowMode {
    /// Ordered variants for UI cycling.
    pub const ALL: &'static [Self] = &[Self::Windowed, Self::BorderlessFullscreen];

    /// Return the next window mode in cycle order.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Windowed => Self::BorderlessFullscreen,
            Self::BorderlessFullscreen => Self::Windowed,
        }
    }

    /// Return the previous window mode in cycle order.
    #[must_use]
    pub const fn prev(self) -> Self {
        self.next()
    }

    /// Human-readable label for menus.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Windowed => "Windowed",
            Self::BorderlessFullscreen => "Borderless Full",
        }
    }
}

/// Frame synchronization preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FramePacing {
    /// Synchronize display swaps to monitor VSync (60 Hz logic cadence).
    #[default]
    Vsync,
    /// Disable OS VSync while keeping simulation timing gated cleanly.
    Uncapped,
}

impl FramePacing {
    /// Ordered variants for UI cycling.
    pub const ALL: &'static [Self] = &[Self::Vsync, Self::Uncapped];

    /// Return the next frame pacing option.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Vsync => Self::Uncapped,
            Self::Uncapped => Self::Vsync,
        }
    }

    /// Return the previous frame pacing option.
    #[must_use]
    pub const fn prev(self) -> Self {
        self.next()
    }

    /// Human-readable label for menus.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Vsync => "VSync",
            Self::Uncapped => "Uncapped",
        }
    }
}

/// Preference between mod-provided external audio overrides and live chip synthesis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AudioSourceMode {
    /// Prefer external `.ogg`/`.wav` mod tracks when present, falling back to YM2612 + SN76489.
    #[default]
    ModThenChip,
    /// Ignore external mod audio files and synthesize exclusively through YM2612 + SN76489.
    ChipOnly,
}

impl AudioSourceMode {
    /// Ordered variants for UI cycling.
    pub const ALL: &'static [Self] = &[Self::ModThenChip, Self::ChipOnly];

    /// Return the next source mode in cycle order.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::ModThenChip => Self::ChipOnly,
            Self::ChipOnly => Self::ModThenChip,
        }
    }

    /// Return the previous source mode in cycle order.
    #[must_use]
    pub const fn prev(self) -> Self {
        self.next()
    }

    /// Human-readable label for menus.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::ModThenChip => "Mod + Chip",
            Self::ChipOnly => "Chip Only",
        }
    }
}

/// Selectable battle PRNG strategy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BattleRngMode {
    /// Exact cartridge `Battle_Random` 41-bit LCG stepped by retail battle calls.
    #[default]
    RetailFeel,
    /// Bag-shuffled / anti-streak balanced generator over high/low outcome quantiles.
    Fair,
    /// Deterministic fixed-seed LCG starting from `battle_rng_seed`.
    Seeded,
}

impl BattleRngMode {
    /// Ordered variants for UI cycling.
    pub const ALL: &'static [Self] = &[Self::RetailFeel, Self::Fair, Self::Seeded];

    /// Return the next battle RNG mode in cycle order.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::RetailFeel => Self::Fair,
            Self::Fair => Self::Seeded,
            Self::Seeded => Self::RetailFeel,
        }
    }

    /// Return the previous battle RNG mode in cycle order.
    #[must_use]
    pub const fn prev(self) -> Self {
        match self {
            Self::RetailFeel => Self::Seeded,
            Self::Fair => Self::RetailFeel,
            Self::Seeded => Self::Fair,
        }
    }

    /// Human-readable label for menus.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::RetailFeel => "Retail LCG",
            Self::Fair => "Fair",
            Self::Seeded => "Seeded",
        }
    }
}

/// Button prompt / badge family displayed in Godot UI hints.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ControllerGlyphs {
    /// Detect from the most recently active device or connected joypad name.
    #[default]
    Auto,
    /// Keyboard key names (`Z`, `X`, `Arrows`, `F1`).
    Keyboard,
    /// Xbox face buttons (`A`, `B`, `X`, `Y`).
    Xbox,
    /// PlayStation symbols (`Cross`, `Circle`, `Square`, `Triangle`).
    PlayStation,
    /// Nintendo layout (`B`, `A`, `Y`, `X`).
    Nintendo,
}

impl ControllerGlyphs {
    /// Ordered variants for UI cycling.
    pub const ALL: &'static [Self] = &[
        Self::Auto,
        Self::Keyboard,
        Self::Xbox,
        Self::PlayStation,
        Self::Nintendo,
    ];

    /// Return the next glyph family in cycle order.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Auto => Self::Keyboard,
            Self::Keyboard => Self::Xbox,
            Self::Xbox => Self::PlayStation,
            Self::PlayStation => Self::Nintendo,
            Self::Nintendo => Self::Auto,
        }
    }

    /// Return the previous glyph family in cycle order.
    #[must_use]
    pub const fn prev(self) -> Self {
        match self {
            Self::Auto => Self::Nintendo,
            Self::Keyboard => Self::Auto,
            Self::Xbox => Self::Keyboard,
            Self::PlayStation => Self::Xbox,
            Self::Nintendo => Self::PlayStation,
        }
    }

    /// Human-readable label for menus.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Keyboard => "Keyboard",
            Self::Xbox => "Xbox",
            Self::PlayStation => "PlayStation",
            Self::Nintendo => "Nintendo",
        }
    }
}

/// Graphics and display configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(default)]
pub struct GraphicsSettings {
    /// Playfield display aspect policy.
    pub aspect_mode: AspectMode,
    /// Fit vs integer scaling policy.
    pub scaling_mode: ScalingMode,
    /// Post-processing shader preset.
    pub shader: ShaderPreset,
    /// Native window mode.
    pub window_mode: WindowMode,
    /// Display VSync vs uncapped pacing.
    pub frame_pacing: FramePacing,
    /// Pillar-box small interior rooms nicely when using widescreen field mode.
    pub smart_room_pillarbox: bool,
    /// Scanline darkness percentage (`0..=100`).
    pub scanline_strength_pct: u8,
    /// CRT barrel curvature percentage (`0..=100`).
    pub curvature_pct: u8,
    /// CRT corner vignette percentage (`0..=100`).
    pub vignette_pct: u8,
    /// Default integer window multiplier (`1..=8`) over 320x224 when resizing to a preset scale.
    pub window_scale: u8,
}

impl Default for GraphicsSettings {
    fn default() -> Self {
        Self {
            aspect_mode: AspectMode::default(),
            scaling_mode: ScalingMode::default(),
            shader: ShaderPreset::default(),
            window_mode: WindowMode::default(),
            frame_pacing: FramePacing::default(),
            smart_room_pillarbox: true,
            scanline_strength_pct: 35,
            curvature_pct: 15,
            vignette_pct: 12,
            window_scale: 4,
        }
    }
}

impl GraphicsSettings {
    /// Clamp bounded integer percentages into valid ranges.
    #[must_use]
    pub fn sanitized(&self) -> Self {
        let mut out = self.clone();
        out.scanline_strength_pct = out.scanline_strength_pct.min(100);
        out.curvature_pct = out.curvature_pct.min(100);
        out.vignette_pct = out.vignette_pct.min(100);
        out.window_scale = out.window_scale.clamp(1, 8);
        out
    }

    fn validate(&self) -> Result<(), SettingsError> {
        if self.scanline_strength_pct > 100 {
            return Err(SettingsError::OutOfRange {
                field: "graphics.scanline_strength_pct",
                detail: format!("{} exceeds 100", self.scanline_strength_pct),
            });
        }
        if self.curvature_pct > 100 {
            return Err(SettingsError::OutOfRange {
                field: "graphics.curvature_pct",
                detail: format!("{} exceeds 100", self.curvature_pct),
            });
        }
        if self.vignette_pct > 100 {
            return Err(SettingsError::OutOfRange {
                field: "graphics.vignette_pct",
                detail: format!("{} exceeds 100", self.vignette_pct),
            });
        }
        if !(1..=8).contains(&self.window_scale) {
            return Err(SettingsError::OutOfRange {
                field: "graphics.window_scale",
                detail: format!("{} must be between 1 and 8", self.window_scale),
            });
        }
        Ok(())
    }
}

/// Audio mixer and mod-audio source configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(default)]
pub struct AudioSettings {
    /// Whether mod-provided `.ogg`/`.wav` replacements take precedence over chip audio.
    pub source_mode: AudioSourceMode,
    /// Master volume percentage (`0..=100`).
    pub master_pct: u8,
    /// YM2612 FM synthesizer gain percentage (`0..=100`).
    pub fm_pct: u8,
    /// SN76489 PSG synthesizer gain percentage (`0..=100`).
    pub psg_pct: u8,
    /// External mod BGM override volume percentage (`0..=100`).
    pub bgm_pct: u8,
    /// External mod SFX override volume percentage (`0..=100`).
    pub sfx_pct: u8,
    /// Mute all audio output while keeping chip timing advancing.
    pub muted: bool,
    /// Downmix stereo output to dual-mono.
    pub mono: bool,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            source_mode: AudioSourceMode::default(),
            master_pct: 100,
            fm_pct: 100,
            psg_pct: 100,
            bgm_pct: 100,
            sfx_pct: 100,
            muted: false,
            mono: false,
        }
    }
}

impl AudioSettings {
    /// Clamp percentage fields into `0..=100`.
    #[must_use]
    pub fn sanitized(&self) -> Self {
        let mut out = self.clone();
        out.master_pct = out.master_pct.min(100);
        out.fm_pct = out.fm_pct.min(100);
        out.psg_pct = out.psg_pct.min(100);
        out.bgm_pct = out.bgm_pct.min(100);
        out.sfx_pct = out.sfx_pct.min(100);
        out
    }

    fn validate(&self) -> Result<(), SettingsError> {
        for (field, value) in [
            ("audio.master_pct", self.master_pct),
            ("audio.fm_pct", self.fm_pct),
            ("audio.psg_pct", self.psg_pct),
            ("audio.bgm_pct", self.bgm_pct),
            ("audio.sfx_pct", self.sfx_pct),
        ] {
            if value > 100 {
                return Err(SettingsError::OutOfRange {
                    field,
                    detail: format!("{value} exceeds 100"),
                });
            }
        }
        Ok(())
    }
}

/// Default seed matching cartridge initial `Battle_Random` LCG seed (`RESEED`).
pub const DEFAULT_BATTLE_RNG_SEED: u32 = 0x2A6D_365B;

/// Gameplay and simulation options.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(default)]
pub struct GameplaySettings {
    /// Battle PRNG strategy applied to battle outcomes.
    pub battle_rng_mode: BattleRngMode,
    /// Fixed seed used when `battle_rng_mode` is `Seeded`.
    pub battle_rng_seed: u32,
    /// Simulation frame multiplier (`2..=4`) while Turbo is active.
    pub turbo_multiplier: u8,
    /// Keep Turbo active continuously without holding the Turbo key.
    pub always_turbo: bool,
}

impl Default for GameplaySettings {
    fn default() -> Self {
        Self {
            battle_rng_mode: BattleRngMode::default(),
            battle_rng_seed: DEFAULT_BATTLE_RNG_SEED,
            turbo_multiplier: 2,
            always_turbo: false,
        }
    }
}

impl GameplaySettings {
    /// Clamp `turbo_multiplier` into `2..=4`.
    #[must_use]
    pub fn sanitized(&self) -> Self {
        let mut out = self.clone();
        out.turbo_multiplier = out.turbo_multiplier.clamp(2, 4);
        out
    }

    fn validate(&self) -> Result<(), SettingsError> {
        if !(2..=4).contains(&self.turbo_multiplier) {
            return Err(SettingsError::OutOfRange {
                field: "gameplay.turbo_multiplier",
                detail: format!("{} must be between 2 and 4", self.turbo_multiplier),
            });
        }
        Ok(())
    }
}

/// Analog joypad axis + polarity binding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JoyAxisBinding {
    /// Joypad axis index (0 = Left X, 1 = Left Y, 2 = Right X, 3 = Right Y, etc.).
    pub axis: u8,
    /// True when triggering on positive axis deflection, false on negative.
    pub positive: bool,
}

/// Bound keyboard keys, joypad buttons, and joypad axes for one input action.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(default)]
pub struct ActionBinding {
    /// Symbolic keyboard key names (matching Godot `OS.get_keycode_string` tokens).
    pub keys: Vec<String>,
    /// Godot `JoyButton` indices.
    pub joy_buttons: Vec<u8>,
    /// Godot `JoyAxis` directional bindings.
    pub joy_axes: Vec<JoyAxisBinding>,
}

/// Ordered action names recognized by the input remapper and Godot client.
pub const KNOWN_INPUT_ACTIONS: &[&str] = &[
    "ui_up",
    "ui_down",
    "ui_left",
    "ui_right",
    "ui_accept",
    "ui_cancel",
    "psiv_camp",
    "psiv_start",
    "psiv_turbo",
    "psiv_options",
];

/// Input remapping, analog deadzone, and controller prompt preferences.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(default)]
pub struct InputSettings {
    /// Prompt glyph family displayed in UI bars.
    pub controller_glyphs: ControllerGlyphs,
    /// Analog stick deadzone percentage (`5..=60`).
    pub deadzone_pct: u8,
    /// Action name -> bound keyboard keys and joypad controls.
    pub bindings: BTreeMap<String, ActionBinding>,
}

impl Default for InputSettings {
    fn default() -> Self {
        Self {
            controller_glyphs: ControllerGlyphs::default(),
            deadzone_pct: 20,
            bindings: default_action_bindings(),
        }
    }
}

impl InputSettings {
    /// Ensure all known actions exist (backfilling any missing default actions) and clamp deadzone.
    #[must_use]
    pub fn sanitized(&self) -> Self {
        let mut out = self.clone();
        out.deadzone_pct = out.deadzone_pct.clamp(5, 60);
        let defaults = default_action_bindings();
        for (action, binding) in defaults {
            out.bindings.entry(action).or_insert(binding);
        }
        out
    }

    fn validate(&self) -> Result<(), SettingsError> {
        if !(5..=60).contains(&self.deadzone_pct) {
            return Err(SettingsError::OutOfRange {
                field: "input.deadzone_pct",
                detail: format!("{} must be between 5 and 60", self.deadzone_pct),
            });
        }
        for action in self.bindings.keys() {
            if !KNOWN_INPUT_ACTIONS.contains(&action.as_str()) {
                return Err(SettingsError::UnknownInputAction {
                    action: action.clone(),
                });
            }
        }
        Ok(())
    }
}

/// Default input bindings matching `godot/project.godot` plus client hotkeys (`psiv_turbo`, `psiv_options`).
#[must_use]
pub fn default_action_bindings() -> BTreeMap<String, ActionBinding> {
    let mut map = BTreeMap::new();
    let mut insert = |name: &str, keys: &[&str], buttons: &[u8], axes: &[(u8, bool)]| {
        map.insert(
            name.to_owned(),
            ActionBinding {
                keys: keys.iter().map(|s| (*s).to_owned()).collect(),
                joy_buttons: buttons.to_vec(),
                joy_axes: axes
                    .iter()
                    .map(|&(axis, positive)| JoyAxisBinding { axis, positive })
                    .collect(),
            },
        );
    };

    insert("ui_up", &["Up", "W"], &[11], &[(1, false)]);
    insert("ui_down", &["Down", "S"], &[12], &[(1, true)]);
    insert("ui_left", &["Left", "A"], &[13], &[(0, false)]);
    insert("ui_right", &["Right", "D"], &[14], &[(0, true)]);
    insert("ui_accept", &["Enter", "Space", "Z"], &[0], &[]);
    insert("ui_cancel", &["Escape", "X"], &[1], &[]);
    insert("psiv_camp", &["C"], &[2], &[]);
    insert("psiv_start", &["Tab"], &[6], &[]);
    insert("psiv_turbo", &["QuoteLeft", "F2"], &[10], &[]);
    insert("psiv_options", &["F1"], &[4], &[]);
    map
}

/// Persisted user mod enable/disable overrides and explicit load order.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(default)]
pub struct ModUserSettings {
    /// Mod IDs explicitly enabled by the user (overrides `mod.json` `enabled: false`).
    pub enabled: Vec<String>,
    /// Mod IDs explicitly disabled by the user (overrides `mod.json` `enabled: true`).
    pub disabled: Vec<String>,
    /// Explicit mod load order (mod IDs listed here load first in this order).
    pub load_order: Vec<String>,
}

impl ModUserSettings {
    /// Deduplicate lists while preserving order, keeping `enabled` and `disabled` disjoint.
    #[must_use]
    pub fn sanitized(&self) -> Self {
        let disabled = dedup_preserve_order(&self.disabled);
        let disabled_set: BTreeSet<&str> = disabled.iter().map(String::as_str).collect();
        let enabled = dedup_preserve_order(&self.enabled)
            .into_iter()
            .filter(|id| !disabled_set.contains(id.as_str()))
            .collect();
        let load_order = dedup_preserve_order(&self.load_order);
        Self {
            enabled,
            disabled,
            load_order,
        }
    }

    fn validate(&self) -> Result<(), SettingsError> {
        let enabled: BTreeSet<&str> = self.enabled.iter().map(String::as_str).collect();
        for id in &self.disabled {
            if enabled.contains(id.as_str()) {
                return Err(SettingsError::ModConflict { id: id.clone() });
            }
        }
        Ok(())
    }
}

fn dedup_preserve_order(items: &[String]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for item in items {
        let trimmed = item.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_owned()) {
            out.push(trimmed.to_owned());
        }
    }
    out
}

/// Root structure persisted to `settings.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(default)]
pub struct PlayerSettings {
    /// Schema format version (`SETTINGS_FORMAT_VERSION`).
    pub format_version: u32,
    /// Display, viewport, and shader settings.
    pub graphics: GraphicsSettings,
    /// Chip & mod audio mixer settings.
    pub audio: AudioSettings,
    /// Battle RNG and turbo simulation settings.
    pub gameplay: GameplaySettings,
    /// Keyboard and gamepad remapping settings.
    pub input: InputSettings,
    /// Mod activation and load-order preferences.
    pub mods: ModUserSettings,
}

impl Default for PlayerSettings {
    fn default() -> Self {
        Self {
            format_version: SETTINGS_FORMAT_VERSION,
            graphics: GraphicsSettings::default(),
            audio: AudioSettings::default(),
            gameplay: GameplaySettings::default(),
            input: InputSettings::default(),
            mods: ModUserSettings::default(),
        }
    }
}

impl PlayerSettings {
    /// Parse and validate settings from a JSON string.
    pub fn from_json(text: &str) -> Result<Self, SettingsError> {
        let parsed: Self = serde_json::from_str(text)?;
        parsed.validate()?;
        Ok(parsed.sanitized())
    }

    /// Serialize settings as formatted JSON ending with a newline.
    pub fn to_json_pretty(&self) -> Result<String, SettingsError> {
        let mut out = serde_json::to_string_pretty(&self.sanitized())?;
        out.push('\n');
        Ok(out)
    }

    /// Read settings from disk, returning `Default` when `path` does not exist.
    pub fn load_or_default(path: &Path) -> Result<Self, SettingsError> {
        match fs::read_to_string(path) {
            Ok(text) => Self::from_json(&text),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(source) => Err(SettingsError::Io {
                path: path.display().to_string(),
                source,
            }),
        }
    }

    /// Atomically write settings to `path`.
    pub fn save_to_path(&self, path: &Path) -> Result<(), SettingsError> {
        self.validate()?;
        let body = self.to_json_pretty()?;
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|source| SettingsError::Io {
                path: parent.display().to_string(),
                source,
            })?;
        }
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, body.as_bytes()).map_err(|source| SettingsError::Io {
            path: tmp.display().to_string(),
            source,
        })?;
        fs::rename(&tmp, path).map_err(|source| SettingsError::Io {
            path: path.display().to_string(),
            source,
        })?;
        Ok(())
    }

    /// Normalize clamped ranges and backfilled default bindings.
    #[must_use]
    pub fn sanitized(&self) -> Self {
        Self {
            format_version: SETTINGS_FORMAT_VERSION,
            graphics: self.graphics.sanitized(),
            audio: self.audio.sanitized(),
            gameplay: self.gameplay.sanitized(),
            input: self.input.sanitized(),
            mods: self.mods.sanitized(),
        }
    }

    /// Validate invariants without silently rewriting out-of-range values.
    pub fn validate(&self) -> Result<(), SettingsError> {
        if self.format_version != SETTINGS_FORMAT_VERSION {
            return Err(SettingsError::UnsupportedFormatVersion {
                version: self.format_version,
                expected: SETTINGS_FORMAT_VERSION,
            });
        }
        self.graphics.validate()?;
        self.audio.validate()?;
        self.gameplay.validate()?;
        self.input.validate()?;
        self.mods.validate()?;
        Ok(())
    }
}

/// Errors returned when loading, validating, or saving [`PlayerSettings`].
#[derive(Debug)]
pub enum SettingsError {
    /// I/O error reading or writing `settings.json`.
    Io {
        /// Path that failed.
        path: String,
        /// Underlying OS error.
        source: io::Error,
    },
    /// JSON syntax or schema error.
    Json(serde_json::Error),
    /// Unknown `format_version`.
    UnsupportedFormatVersion {
        /// Version found in JSON.
        version: u32,
        /// Expected version constant.
        expected: u32,
    },
    /// Numeric field exceeded its documented bounds.
    OutOfRange {
        /// Dotted field name.
        field: &'static str,
        /// Human-readable reason.
        detail: String,
    },
    /// Binding map contained an unknown input action key.
    UnknownInputAction {
        /// Unrecognized action key.
        action: String,
    },
    /// A mod ID appeared in both `mods.enabled` and `mods.disabled`.
    ModConflict {
        /// Conflicting mod ID.
        id: String,
    },
}

impl fmt::Display for SettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(f, "settings I/O error at {path}: {source}"),
            Self::Json(err) => write!(f, "invalid settings JSON: {err}"),
            Self::UnsupportedFormatVersion { version, expected } => write!(
                f,
                "unsupported settings format_version {version}; expected {expected}"
            ),
            Self::OutOfRange { field, detail } => {
                write!(f, "settings field `{field}` out of range: {detail}")
            }
            Self::UnknownInputAction { action } => {
                write!(
                    f,
                    "unknown input action `{action}` in settings.input.bindings"
                )
            }
            Self::ModConflict { id } => write!(
                f,
                "mod `{id}` appears in both settings.mods.enabled and settings.mods.disabled"
            ),
        }
    }
}

impl std::error::Error for SettingsError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Json(err) => Some(err),
            _ => None,
        }
    }
}

impl From<serde_json::Error> for SettingsError {
    fn from(value: serde_json::Error) -> Self {
        Self::Json(value)
    }
}

#[cfg(test)]
#[path = "settings_tests.rs"]
mod tests;
