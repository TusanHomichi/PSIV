//! Persisted user configuration (`settings.json`) shared across tools and the Godot client.
//!
//! All numeric settings use integer types and bounded percentages so `psiv-data` remains
//! deterministic and free of floating-point arithmetic.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::io;
use std::ops::RangeInclusive;
use std::path::Path;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Earliest settings `format_version` accepted when reading existing `settings.json` files.
pub const MIN_SUPPORTED_SETTINGS_FORMAT_VERSION: u32 = 1;

/// Format version written to `settings.json`.
pub const SETTINGS_FORMAT_VERSION: u32 = 2;

/// Valid inclusive percentage range for audio/shader sliders (`0..=100`).
pub const PERCENT_RANGE: RangeInclusive<u8> = 0..=100;

/// Valid inclusive integer window scaling multiplier (`1..=8`).
pub const WINDOW_SCALE_RANGE: RangeInclusive<u8> = 1..=8;

/// Valid inclusive target monitor index when overriding display output (`0..=15`).
pub const MONITOR_INDEX_RANGE: RangeInclusive<u8> = 0..=15;

/// Allowed shell menu UI scale percentages (`100`, `125`, `150`).
pub const UI_SCALE_PCT_VALUES: &[u8] = &[100, 125, 150];

/// Valid inclusive Turbo speed multiplier (`2..=4`).
pub const TURBO_MULTIPLIER_RANGE: RangeInclusive<u8> = 2..=4;

/// Valid inclusive analog stick deadzone percentage (`5..=60`).
pub const DEADZONE_PCT_RANGE: RangeInclusive<u8> = 5..=60;

/// Default filename for persisted user settings inside the workspace / user data directory.
pub const SETTINGS_FILE: &str = "settings.json";

/// Relative filename of the published `settings.json` JSON Schema under `docs/schemas/`.
pub const SETTINGS_SCHEMA_FILE: &str = "settings.schema.json";

macro_rules! cycle_enum {
    (
        $(#[$enum_meta:meta])*
        pub enum $name:ident {
            $(
                $(#[$var_meta:meta])*
                $variant:ident => $label:literal,
            )+
        }
    ) => {
        $(#[$enum_meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
        #[serde(rename_all = "snake_case")]
        #[repr(usize)]
        pub enum $name {
            $(
                $(#[$var_meta])*
                $variant,
            )+
        }

        impl $name {
            /// Ordered variants for UI cycling.
            pub const ALL: &'static [Self] = &[$(Self::$variant,)+];

            /// Return the next option in cycle order.
            #[must_use]
            pub const fn next(self) -> Self {
                Self::ALL[(self as usize + 1) % Self::ALL.len()]
            }

            /// Return the previous option in cycle order.
            #[must_use]
            pub const fn prev(self) -> Self {
                Self::ALL[(self as usize + Self::ALL.len() - 1) % Self::ALL.len()]
            }

            /// Human-readable label for menus.
            #[must_use]
            pub const fn label(self) -> &'static str {
                match self {
                    $(Self::$variant => $label,)+
                }
            }
        }
    };
}

const fn clamp_range(value: u8, range: RangeInclusive<u8>) -> u8 {
    if value < *range.start() {
        *range.start()
    } else if value > *range.end() {
        *range.end()
    } else {
        value
    }
}

const fn snap_ui_scale_pct(value: u8) -> u8 {
    match value {
        0..=112 => 100,
        113..=137 => 125,
        _ => 150,
    }
}

fn check_range(
    field: &'static str,
    value: u8,
    range: RangeInclusive<u8>,
) -> Result<(), SettingsError> {
    if !range.contains(&value) {
        let detail = if *range.start() == 0 {
            format!("{value} exceeds {}", range.end())
        } else {
            format!(
                "{value} must be between {} and {}",
                range.start(),
                range.end()
            )
        };
        return Err(SettingsError::OutOfRange { field, detail });
    }
    Ok(())
}

cycle_enum! {
    /// Presentation aspect-ratio policy for the playfield viewport.
    pub enum AspectMode {
        /// Preserve the 4:3 CRT television display aspect (with 320x224 content width-stretched slightly to 4:3).
        #[default]
        Retail4x3 => "4:3 CRT PAR",
        /// Use square 1:1 game pixels (exact 10:7 storage aspect ratio of 320x224).
        SquarePixels => "1:1 Square",
        /// Expand horizontal field presentation to 16:9 when inside full-frame field/title view.
        WidescreenField => "16:9 Field",
        /// Fill the entire window regardless of aspect ratio.
        Stretch => "Stretch",
    }
}

cycle_enum! {
    /// Viewport pixel scaling policy.
    pub enum ScalingMode {
        /// Scale smoothly to fill the largest rectangle allowed by `AspectMode`.
        #[default]
        Fit => "Fit Window",
        /// Lock scale factor to an integer multiple of the native pixel grid when it fits.
        Integer => "Integer Scale",
    }
}

cycle_enum! {
    /// Post-processing shader preset applied by the presentation layer.
    pub enum ShaderPreset {
        /// Raw nearest-neighbor pixels with no shader effects.
        CrispRaw => "Crisp Raw",
        /// Crisp upscaling with fractional subpixel anti-shimmer filtering.
        #[default]
        SharpBilinear => "Sharp Bilinear",
        /// Light scanlines and subtle phosphor warmth.
        CrtSubtle => "CRT Subtle",
        /// Classic CRT scanlines, aperture grille mask, curvature, and corner vignette.
        CrtClassic => "CRT Classic",
        /// Horizontal NTSC/Genesis composite chroma-bleed simulation.
        CompositeDither => "Composite",
    }
}

cycle_enum! {
    /// Native OS window presentation mode.
    pub enum WindowMode {
        /// Resizable OS window.
        #[default]
        Windowed => "Windowed",
        /// Fullscreen borderless desktop window.
        BorderlessFullscreen => "Borderless Full",
    }
}

cycle_enum! {
    /// Frame synchronization preference.
    pub enum FramePacing {
        /// Synchronize display swaps to monitor VSync (60 Hz logic cadence).
        #[default]
        Vsync => "VSync",
        /// Disable OS VSync while keeping simulation timing gated cleanly.
        Uncapped => "Uncapped",
    }
}

cycle_enum! {
    /// Preference between mod-provided external audio overrides and live chip synthesis.
    pub enum AudioSourceMode {
        /// Prefer external `.ogg`/`.wav` mod tracks when present, falling back to YM2612 + SN76489.
        #[default]
        ModThenChip => "Mod + Chip",
        /// Ignore external mod audio files and synthesize exclusively through YM2612 + SN76489.
        ChipOnly => "Chip Only",
    }
}

cycle_enum! {
    /// Selectable battle PRNG strategy.
    pub enum BattleRngMode {
        /// Exact cartridge `Battle_Random` 41-bit LCG stepped by retail battle calls.
        #[default]
        RetailFeel => "Retail LCG",
        /// Bag-shuffled / anti-streak balanced generator over high/low outcome quantiles.
        Fair => "Fair",
        /// Deterministic fixed-seed LCG starting from `battle_rng_seed`.
        Seeded => "Seeded",
    }
}

cycle_enum! {
    /// Dialogue typewriter reveal speed preference.
    pub enum TextSpeed {
        /// Exact cartridge retail character cadence.
        #[default]
        Retail => "Retail",
        /// Reveal two characters per retail character tick.
        Fast => "Fast (2x)",
        /// Reveal each dialogue page immediately while still waiting for confirm to advance.
        Instant => "Instant",
    }
}

cycle_enum! {
    /// Button prompt / badge family displayed in Godot UI hints.
    pub enum ControllerGlyphs {
        /// Detect from the most recently active device or connected joypad name.
        #[default]
        Auto => "Auto",
        /// Keyboard key names (`Z`, `X`, `Arrows`, `F1`).
        Keyboard => "Keyboard",
        /// Xbox face buttons (`A`, `B`, `X`, `Y`).
        Xbox => "Xbox",
        /// PlayStation symbols (`Cross`, `Circle`, `Square`, `Triangle`).
        PlayStation => "PlayStation",
        /// Nintendo layout (`B`, `A`, `Y`, `X`).
        Nintendo => "Nintendo",
    }
}

cycle_enum! {
    /// Pillarbox border appearance when the viewport leaves horizontal margins.
    pub enum PillarboxStyle {
        /// Pure black matte border matching unmodified retail presentation.
        #[default]
        Black => "Pure Black",
        /// Subtle procedural 16-bit Algo starfield framing matching the setup backdrop.
        AlgoStarfield => "Algo Starfield",
        /// Soft ambient palette glow sampled along playfield edges.
        AmbientGlow => "Ambient Glow",
    }
}

cycle_enum! {
    /// Default action layout style applied when switching control presets.
    pub enum ControlLayoutPreset {
        /// Modern PC/console layout (`Z`/South Confirm, `X`/East Cancel, `C`/West Camp).
        #[default]
        Modern => "Modern",
        /// Classic 3-button Genesis left-to-right A/B/C ordering (`Z`=A Camp, `X`=B Cancel, `C`=C Confirm).
        GenesisAbc => "Genesis A/B/C",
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
    /// Pillarbox border style when horizontal margins are visible.
    pub pillarbox_style: PillarboxStyle,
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
    /// Optional target OS display index (`None` = Auto / current display, `Some(0..=15)`).
    pub monitor_index: Option<u8>,
    /// Soften full-screen battle/event flashes for visual comfort.
    pub reduce_flashes: bool,
    /// Shell overlay UI scale percentage (`100`, `125`, or `150`).
    pub ui_scale_pct: u8,
    /// Interpolate field camera presentation smoothly between 60 Hz physics ticks.
    #[serde(default)]
    pub smooth_camera: bool,
}

impl Default for GraphicsSettings {
    fn default() -> Self {
        Self {
            aspect_mode: AspectMode::default(),
            scaling_mode: ScalingMode::default(),
            shader: ShaderPreset::default(),
            pillarbox_style: PillarboxStyle::default(),
            window_mode: WindowMode::default(),
            frame_pacing: FramePacing::default(),
            smart_room_pillarbox: true,
            scanline_strength_pct: 35,
            curvature_pct: 15,
            vignette_pct: 12,
            window_scale: 4,
            monitor_index: None,
            reduce_flashes: false,
            ui_scale_pct: 100,
            smooth_camera: false,
        }
    }
}

impl GraphicsSettings {
    /// Clamp bounded integer percentages into valid ranges.
    #[must_use]
    pub fn sanitized(&self) -> Self {
        let mut out = self.clone();
        out.scanline_strength_pct = clamp_range(out.scanline_strength_pct, PERCENT_RANGE);
        out.curvature_pct = clamp_range(out.curvature_pct, PERCENT_RANGE);
        out.vignette_pct = clamp_range(out.vignette_pct, PERCENT_RANGE);
        out.window_scale = clamp_range(out.window_scale, WINDOW_SCALE_RANGE);
        out.monitor_index = out
            .monitor_index
            .map(|idx| clamp_range(idx, MONITOR_INDEX_RANGE));
        out.ui_scale_pct = snap_ui_scale_pct(out.ui_scale_pct);
        out
    }

    fn validate(&self) -> Result<(), SettingsError> {
        check_range(
            "graphics.scanline_strength_pct",
            self.scanline_strength_pct,
            PERCENT_RANGE,
        )?;
        check_range("graphics.curvature_pct", self.curvature_pct, PERCENT_RANGE)?;
        check_range("graphics.vignette_pct", self.vignette_pct, PERCENT_RANGE)?;
        check_range(
            "graphics.window_scale",
            self.window_scale,
            WINDOW_SCALE_RANGE,
        )?;
        if let Some(monitor_index) = self.monitor_index {
            check_range("graphics.monitor_index", monitor_index, MONITOR_INDEX_RANGE)?;
        }
        if !UI_SCALE_PCT_VALUES.contains(&self.ui_scale_pct) {
            return Err(SettingsError::OutOfRange {
                field: "graphics.ui_scale_pct",
                detail: format!("{} must be one of 100, 125, or 150", self.ui_scale_pct),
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
    /// Enable procedural shell navigation chimes in Options/Pause overlays.
    pub ui_sfx_enabled: bool,
    /// Silence audio output while the desktop window loses focus.
    pub mute_on_unfocus: bool,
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
            ui_sfx_enabled: true,
            mute_on_unfocus: false,
        }
    }
}

impl AudioSettings {
    /// Clamp percentage fields into `0..=100`.
    #[must_use]
    pub fn sanitized(&self) -> Self {
        let mut out = self.clone();
        out.master_pct = clamp_range(out.master_pct, PERCENT_RANGE);
        out.fm_pct = clamp_range(out.fm_pct, PERCENT_RANGE);
        out.psg_pct = clamp_range(out.psg_pct, PERCENT_RANGE);
        out.bgm_pct = clamp_range(out.bgm_pct, PERCENT_RANGE);
        out.sfx_pct = clamp_range(out.sfx_pct, PERCENT_RANGE);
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
            check_range(field, value, PERCENT_RANGE)?;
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
    /// Pause simulation when the desktop window loses focus.
    pub pause_on_unfocus: bool,
    /// Display a compact HUD badge while Turbo fast-forward is engaged.
    pub show_turbo_badge: bool,
    /// Display a compact minimal frame-rate overlay in the corner.
    pub show_fps_hud: bool,
    /// Dialogue typewriter reveal speed (`Retail`, `Fast`, or `Instant`).
    #[serde(default)]
    pub text_speed: TextSpeed,
    /// Show a compact slot summary card (leader, level, location, meseta) on title slot screens.
    #[serde(default)]
    pub show_save_slot_details: bool,
}

impl Default for GameplaySettings {
    fn default() -> Self {
        Self {
            battle_rng_mode: BattleRngMode::default(),
            battle_rng_seed: DEFAULT_BATTLE_RNG_SEED,
            turbo_multiplier: 2,
            always_turbo: false,
            pause_on_unfocus: false,
            show_turbo_badge: true,
            show_fps_hud: false,
            text_speed: TextSpeed::default(),
            show_save_slot_details: false,
        }
    }
}

impl GameplaySettings {
    /// Clamp `turbo_multiplier` into `2..=4`.
    #[must_use]
    pub fn sanitized(&self) -> Self {
        let mut out = self.clone();
        out.turbo_multiplier = clamp_range(out.turbo_multiplier, TURBO_MULTIPLIER_RANGE);
        out
    }

    fn validate(&self) -> Result<(), SettingsError> {
        check_range(
            "gameplay.turbo_multiplier",
            self.turbo_multiplier,
            TURBO_MULTIPLIER_RANGE,
        )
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
    /// Active action-layout preset (`Modern` vs `Genesis A/B/C`).
    pub layout_preset: ControlLayoutPreset,
    /// Analog stick deadzone percentage (`5..=60`).
    pub deadzone_pct: u8,
    /// Action name -> bound keyboard keys and joypad controls.
    pub bindings: BTreeMap<String, ActionBinding>,
}

impl Default for InputSettings {
    fn default() -> Self {
        let layout_preset = ControlLayoutPreset::default();
        Self {
            controller_glyphs: ControllerGlyphs::default(),
            layout_preset,
            deadzone_pct: 20,
            bindings: action_bindings_for_preset(layout_preset),
        }
    }
}

impl InputSettings {
    /// Switches `layout_preset` and replaces action bindings with that preset's canonical mapping.
    pub fn apply_layout_preset(&mut self, preset: ControlLayoutPreset) {
        self.layout_preset = preset;
        self.bindings = action_bindings_for_preset(preset);
    }

    /// Ensure all known actions exist (backfilling any missing default actions) and clamp deadzone.
    #[must_use]
    pub fn sanitized(&self) -> Self {
        let mut out = self.clone();
        out.deadzone_pct = clamp_range(out.deadzone_pct, DEADZONE_PCT_RANGE);
        let defaults = action_bindings_for_preset(out.layout_preset);
        for (action, binding) in defaults {
            out.bindings.entry(action).or_insert(binding);
        }
        out
    }

    fn validate(&self) -> Result<(), SettingsError> {
        check_range("input.deadzone_pct", self.deadzone_pct, DEADZONE_PCT_RANGE)?;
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

    /// The sanitized lists as the mod engine's load-order overrides.
    #[must_use]
    pub fn load_order_overrides(&self) -> kit_pack::LoadOrderOverrides {
        let Self {
            enabled,
            disabled,
            load_order,
        } = self.sanitized();
        kit_pack::LoadOrderOverrides {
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
        if !(MIN_SUPPORTED_SETTINGS_FORMAT_VERSION..=SETTINGS_FORMAT_VERSION)
            .contains(&self.format_version)
        {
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
                "unsupported settings format_version {version}; expected {MIN_SUPPORTED_SETTINGS_FORMAT_VERSION}..={expected}"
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

#[path = "settings_presets.rs"]
mod presets;

pub use presets::{
    BindingSlot, SettingsPreset, action_bindings_for_preset, default_action_bindings,
};

#[cfg(test)]
#[path = "settings_tests.rs"]
mod tests;
