//! Persisted user configuration (`settings.json`) shared across tools and the Godot client.
//!
//! The file is the kit's unified layout ([`PsivSettings`]): the shared mod
//! list beside PSIV's own block, [`PlayerSettings`]. Loading, migration from
//! the version 1 and 2 layouts ([`migrate`]), locking a newer file and
//! moving a damaged one aside are `kit_settings`'.
//!
//! All numeric settings use integer types and bounded percentages so `psiv-data` remains
//! deterministic and free of floating-point arithmetic.

use std::collections::BTreeMap;
use std::fmt;
use std::ops::RangeInclusive;

use kit_diag::JsonPointer;
use kit_settings::{Chain, GameSettings, Settings};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub use kit_settings::{ModSettings, SETTINGS_FILE};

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
    #[schemars(range(min = *PERCENT_RANGE.start(), max = *PERCENT_RANGE.end()))]
    pub scanline_strength_pct: u8,
    /// CRT barrel curvature percentage (`0..=100`).
    #[schemars(range(min = *PERCENT_RANGE.start(), max = *PERCENT_RANGE.end()))]
    pub curvature_pct: u8,
    /// CRT corner vignette percentage (`0..=100`).
    #[schemars(range(min = *PERCENT_RANGE.start(), max = *PERCENT_RANGE.end()))]
    pub vignette_pct: u8,
    /// Default integer window multiplier (`1..=8`) over 320x224 when resizing to a preset scale.
    #[schemars(range(min = *WINDOW_SCALE_RANGE.start(), max = *WINDOW_SCALE_RANGE.end()))]
    pub window_scale: u8,
    /// Optional target OS display index (`None` = Auto / current display, `Some(0..=15)`).
    #[schemars(range(min = *MONITOR_INDEX_RANGE.start(), max = *MONITOR_INDEX_RANGE.end()))]
    pub monitor_index: Option<u8>,
    /// Soften full-screen battle/event flashes for visual comfort.
    pub reduce_flashes: bool,
    /// Shell overlay UI scale percentage (`100`, `125`, or `150`).
    #[schemars(extend("enum" = UI_SCALE_PCT_VALUES))]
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
    #[schemars(range(min = *PERCENT_RANGE.start(), max = *PERCENT_RANGE.end()))]
    pub master_pct: u8,
    /// YM2612 FM synthesizer gain percentage (`0..=100`).
    #[schemars(range(min = *PERCENT_RANGE.start(), max = *PERCENT_RANGE.end()))]
    pub fm_pct: u8,
    /// SN76489 PSG synthesizer gain percentage (`0..=100`).
    #[schemars(range(min = *PERCENT_RANGE.start(), max = *PERCENT_RANGE.end()))]
    pub psg_pct: u8,
    /// External mod BGM override volume percentage (`0..=100`).
    #[schemars(range(min = *PERCENT_RANGE.start(), max = *PERCENT_RANGE.end()))]
    pub bgm_pct: u8,
    /// External mod SFX override volume percentage (`0..=100`).
    #[schemars(range(min = *PERCENT_RANGE.start(), max = *PERCENT_RANGE.end()))]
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
    #[schemars(range(min = *TURBO_MULTIPLIER_RANGE.start(), max = *TURBO_MULTIPLIER_RANGE.end()))]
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
    #[schemars(range(min = *DEADZONE_PCT_RANGE.start(), max = *DEADZONE_PCT_RANGE.end()))]
    pub deadzone_pct: u8,
    /// Action name -> bound keyboard keys and joypad controls.
    #[schemars(extend("propertyNames" = {"enum": KNOWN_INPUT_ACTIONS}))]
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

/// The game block of `settings.json` (`"game": {...}`): every option the
/// player sets. The mod list beside it is the kit's ([`ModSettings`]).
///
/// Decoding validates (a value out of its documented bounds is an error,
/// never silently rewritten) and then sanitizes (backfilled bindings), so a
/// decoded value is always valid.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(try_from = "PlayerSettingsWire")]
pub struct PlayerSettings {
    /// Display, viewport, and shader settings.
    pub graphics: GraphicsSettings,
    /// Chip & mod audio mixer settings.
    pub audio: AudioSettings,
    /// Battle RNG and turbo simulation settings.
    pub gameplay: GameplaySettings,
    /// Keyboard and gamepad remapping settings.
    pub input: InputSettings,
}

/// [`PlayerSettings`] as written, before validation.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, default)]
struct PlayerSettingsWire {
    graphics: GraphicsSettings,
    audio: AudioSettings,
    gameplay: GameplaySettings,
    input: InputSettings,
}

impl TryFrom<PlayerSettingsWire> for PlayerSettings {
    type Error = SettingsError;

    fn try_from(wire: PlayerSettingsWire) -> Result<Self, SettingsError> {
        let settings = Self {
            graphics: wire.graphics,
            audio: wire.audio,
            gameplay: wire.gameplay,
            input: wire.input,
        };
        settings.validate()?;
        Ok(settings.sanitized())
    }
}

impl PlayerSettings {
    /// Normalize clamped ranges and backfilled default bindings.
    #[must_use]
    pub fn sanitized(&self) -> Self {
        Self {
            graphics: self.graphics.sanitized(),
            audio: self.audio.sanitized(),
            gameplay: self.gameplay.sanitized(),
            input: self.input.sanitized(),
        }
    }

    /// Validate invariants without silently rewriting out-of-range values.
    ///
    /// # Errors
    ///
    /// The first value outside its documented bounds, or an unknown input
    /// action.
    pub fn validate(&self) -> Result<(), SettingsError> {
        self.graphics.validate()?;
        self.audio.validate()?;
        self.gameplay.validate()?;
        self.input.validate()
    }
}

/// The whole `settings.json`: `{format_version, mods: {root, entries},
/// game}` ([`PlayerSettings`] is `game`).
pub type PsivSettings = Settings<PlayerSettings>;

impl GameSettings for PlayerSettings {
    /// Version 2 and earlier wrote `format_version`, which every layout
    /// shares. A file with none was read as the version-2 layout.
    const MISSING_VERSION: Option<u32> = Some(2);

    fn migrations() -> Chain<Settings<Self>> {
        migrate::chain()
    }

    fn schema() -> serde_json::Value {
        let generator = schemars::generate::SchemaSettings::draft2020_12()
            .with(|s| s.inline_subschemas = true)
            .into_generator();
        let mut schema = generator.into_root_schema_for::<Self>().to_value();
        if let Some(object) = schema.as_object_mut() {
            object.remove("$schema");
            object.remove("title");
        }
        schema
    }
}

/// A [`PlayerSettings`] value outside its documented bounds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsError {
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
}

impl SettingsError {
    /// Where in the game block the bad value is.
    #[must_use]
    pub fn pointer(&self) -> JsonPointer {
        match self {
            Self::OutOfRange { field, .. } => JsonPointer::from_tokens(field.split('.')),
            Self::UnknownInputAction { action } => {
                JsonPointer::from_tokens(["input", "bindings", action.as_str()])
            }
        }
    }

    /// What is wrong, without the value.
    #[must_use]
    pub const fn reason(&self) -> &'static str {
        match self {
            Self::OutOfRange { .. } => "value outside its documented range",
            Self::UnknownInputAction { .. } => "unknown input action",
        }
    }
}

impl fmt::Display for SettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OutOfRange { field, detail } => {
                write!(f, "settings field `{field}` out of range: {detail}")
            }
            Self::UnknownInputAction { action } => {
                write!(
                    f,
                    "unknown input action `{action}` in settings.input.bindings"
                )
            }
        }
    }
}

impl std::error::Error for SettingsError {}

#[path = "settings_presets.rs"]
mod presets;

#[path = "settings_migrate.rs"]
mod migrate;

pub use presets::{
    BindingSlot, SettingsPreset, action_bindings_for_preset, default_action_bindings,
};

#[cfg(test)]
#[path = "settings_tests.rs"]
mod tests;
