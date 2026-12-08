//! Control-layout presets, slot-aware binding helpers, and curated settings presets.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{
    ActionBinding, AspectMode, AudioSourceMode, BattleRngMode, ControlLayoutPreset, FramePacing,
    JoyAxisBinding, PillarboxStyle, PlayerSettings, ScalingMode, ShaderPreset,
};

cycle_enum! {
    /// Curated visual, audio, and gameplay configuration bundles.
    pub enum SettingsPreset {
        /// Faithful CRT presentation, pure black borders, and chip audio.
        #[default]
        RetailPurist => "Retail Purist",
        /// Sharp bilinear widescreen field presentation with Algo starfield borders.
        ModernCrisp => "Modern Crisp",
    }
}

/// Distinguishes Primary vs Secondary binding slots for each action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindingSlot {
    /// First displayed key/button slot (`0`).
    Primary,
    /// Alternate key/button slot (`1`).
    Secondary,
}

impl BindingSlot {
    /// Zero-based index into [`ActionBinding`] vectors.
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::Primary => 0,
            Self::Secondary => 1,
        }
    }

    /// Human-readable slot label for UI controls and status prompts.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Primary => "Primary",
            Self::Secondary => "Secondary",
        }
    }
}

fn set_in_slot<T>(list: &mut Vec<T>, slot: BindingSlot, value: T, same: impl Fn(&T, &T) -> bool) {
    match slot {
        BindingSlot::Primary => {
            if list.is_empty() {
                list.push(value);
            } else if let Some(pos) = list.iter().position(|e| same(e, &value)) {
                if pos != 0 {
                    list.swap(0, pos);
                }
                list[0] = value;
            } else {
                list[0] = value;
            }
        }
        BindingSlot::Secondary => {
            if list.is_empty() {
                list.push(value);
            } else if same(&list[0], &value) {
                list[0] = value;
            } else if let Some(pos) = list.iter().position(|e| same(e, &value)) {
                if pos != 1 {
                    list.swap(1, pos);
                }
                list[1] = value;
            } else if list.len() == 1 {
                list.push(value);
            } else {
                list[1] = value;
            }
        }
    }
}

fn clear_slot<T>(list: &mut Vec<T>, slot: BindingSlot) {
    match slot {
        BindingSlot::Primary => {
            if !list.is_empty() {
                list.remove(0);
            }
        }
        BindingSlot::Secondary => {
            if list.len() > 1 {
                list.remove(1);
            }
        }
    }
}

impl ActionBinding {
    /// Returns the keyboard key token in `slot`, if bound.
    #[must_use]
    pub fn key_in_slot(&self, slot: BindingSlot) -> Option<&str> {
        self.keys.get(slot.index()).map(String::as_str)
    }

    /// Returns the joypad button index in `slot`, if bound.
    #[must_use]
    pub fn joy_button_in_slot(&self, slot: BindingSlot) -> Option<u8> {
        self.joy_buttons.get(slot.index()).copied()
    }

    /// Returns the joypad axis binding in `slot`, if bound.
    #[must_use]
    pub fn joy_axis_in_slot(&self, slot: BindingSlot) -> Option<&JoyAxisBinding> {
        self.joy_axes.get(slot.index())
    }

    /// Assigns a keyboard key token into `slot`, preserving distinct alternate slots.
    pub fn set_key_in_slot(&mut self, slot: BindingSlot, key: String) {
        set_in_slot(&mut self.keys, slot, key, |a, b| a.eq_ignore_ascii_case(b));
    }

    /// Assigns a joypad button index into `slot`, preserving distinct alternate slots.
    pub fn set_joy_button_in_slot(&mut self, slot: BindingSlot, button: u8) {
        set_in_slot(&mut self.joy_buttons, slot, button, |a, b| a == b);
    }

    /// Assigns a joypad axis binding into `slot`, preserving distinct alternate slots.
    pub fn set_joy_axis_in_slot(&mut self, slot: BindingSlot, axis: u8, positive: bool) {
        set_in_slot(
            &mut self.joy_axes,
            slot,
            JoyAxisBinding { axis, positive },
            |a, b| a.axis == b.axis && a.positive == b.positive,
        );
    }

    /// Clears the keyboard key token in `slot` (removing Primary promotes Secondary if present).
    pub fn clear_key_slot(&mut self, slot: BindingSlot) {
        clear_slot(&mut self.keys, slot);
    }

    /// Clears the joypad button in `slot` (removing Primary promotes Secondary if present).
    pub fn clear_joy_button_slot(&mut self, slot: BindingSlot) {
        clear_slot(&mut self.joy_buttons, slot);
    }

    /// Clears the joypad axis binding in `slot` (removing Primary promotes Secondary if present).
    pub fn clear_joy_axis_slot(&mut self, slot: BindingSlot) {
        clear_slot(&mut self.joy_axes, slot);
    }
}

/// Returns the canonical action bindings map for a [`ControlLayoutPreset`].
#[must_use]
pub fn action_bindings_for_preset(preset: ControlLayoutPreset) -> BTreeMap<String, ActionBinding> {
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
    match preset {
        ControlLayoutPreset::Modern => {
            insert("ui_accept", &["Enter", "Space", "Z"], &[0], &[]);
            insert("ui_cancel", &["Escape", "X"], &[1], &[]);
            insert("psiv_camp", &["C"], &[2], &[]);
        }
        ControlLayoutPreset::GenesisAbc => {
            insert("ui_accept", &["C", "Enter", "Space"], &[1], &[]);
            insert("ui_cancel", &["X", "Escape"], &[0], &[]);
            insert("psiv_camp", &["Z"], &[2], &[]);
        }
    }
    insert("psiv_start", &["Tab"], &[6], &[]);
    insert("psiv_turbo", &["QuoteLeft", "F2"], &[10], &[]);
    insert("psiv_options", &["F1"], &[4], &[]);
    map
}

/// Default input bindings matching `godot/project.godot` plus client hotkeys (`psiv_turbo`, `psiv_options`).
#[must_use]
pub fn default_action_bindings() -> BTreeMap<String, ActionBinding> {
    action_bindings_for_preset(ControlLayoutPreset::Modern)
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct PresetValues {
    aspect_mode: AspectMode,
    scaling_mode: ScalingMode,
    shader: ShaderPreset,
    scanline_strength_pct: u8,
    curvature_pct: u8,
    vignette_pct: u8,
    pillarbox_style: PillarboxStyle,
    smart_room_pillarbox: bool,
    frame_pacing: FramePacing,
    source_mode: AudioSourceMode,
    ui_sfx_enabled: bool,
    battle_rng_mode: BattleRngMode,
    show_turbo_badge: bool,
    show_fps_hud: bool,
    pause_on_unfocus: bool,
}

const fn preset_values(preset: SettingsPreset) -> PresetValues {
    match preset {
        SettingsPreset::RetailPurist => PresetValues {
            aspect_mode: AspectMode::Retail4x3,
            scaling_mode: ScalingMode::Fit,
            shader: ShaderPreset::CrtClassic,
            scanline_strength_pct: 45,
            curvature_pct: 18,
            vignette_pct: 15,
            pillarbox_style: PillarboxStyle::Black,
            smart_room_pillarbox: true,
            frame_pacing: FramePacing::Vsync,
            source_mode: AudioSourceMode::ChipOnly,
            ui_sfx_enabled: false,
            battle_rng_mode: BattleRngMode::RetailFeel,
            show_turbo_badge: false,
            show_fps_hud: false,
            pause_on_unfocus: false,
        },
        SettingsPreset::ModernCrisp => PresetValues {
            aspect_mode: AspectMode::WidescreenField,
            scaling_mode: ScalingMode::Fit,
            shader: ShaderPreset::SharpBilinear,
            scanline_strength_pct: 0,
            curvature_pct: 0,
            vignette_pct: 0,
            pillarbox_style: PillarboxStyle::AlgoStarfield,
            smart_room_pillarbox: true,
            frame_pacing: FramePacing::Vsync,
            source_mode: AudioSourceMode::ModThenChip,
            ui_sfx_enabled: true,
            battle_rng_mode: BattleRngMode::RetailFeel,
            show_turbo_badge: true,
            show_fps_hud: false,
            pause_on_unfocus: true,
        },
    }
}

impl PlayerSettings {
    /// Builds default settings with `preset` applied.
    #[must_use]
    pub fn from_preset(preset: SettingsPreset) -> Self {
        let mut settings = Self::default();
        settings.apply_preset(preset);
        settings
    }

    /// Applies curated visual/audio/HUD defaults from `preset`, leaving user window sizing,
    /// accessibility, mixer levels, input bindings, and mods intact.
    pub fn apply_preset(&mut self, preset: SettingsPreset) {
        let p = preset_values(preset);
        self.graphics.aspect_mode = p.aspect_mode;
        self.graphics.scaling_mode = p.scaling_mode;
        self.graphics.shader = p.shader;
        self.graphics.scanline_strength_pct = p.scanline_strength_pct;
        self.graphics.curvature_pct = p.curvature_pct;
        self.graphics.vignette_pct = p.vignette_pct;
        self.graphics.pillarbox_style = p.pillarbox_style;
        self.graphics.smart_room_pillarbox = p.smart_room_pillarbox;
        self.graphics.frame_pacing = p.frame_pacing;
        self.audio.source_mode = p.source_mode;
        self.audio.ui_sfx_enabled = p.ui_sfx_enabled;
        self.gameplay.battle_rng_mode = p.battle_rng_mode;
        self.gameplay.show_turbo_badge = p.show_turbo_badge;
        self.gameplay.show_fps_hud = p.show_fps_hud;
        self.gameplay.pause_on_unfocus = p.pause_on_unfocus;
    }

    /// Returns true if all curated fields match `preset`.
    #[must_use]
    pub fn matches_preset(&self, preset: SettingsPreset) -> bool {
        let p = preset_values(preset);
        self.graphics.aspect_mode == p.aspect_mode
            && self.graphics.scaling_mode == p.scaling_mode
            && self.graphics.shader == p.shader
            && self.graphics.scanline_strength_pct == p.scanline_strength_pct
            && self.graphics.curvature_pct == p.curvature_pct
            && self.graphics.vignette_pct == p.vignette_pct
            && self.graphics.pillarbox_style == p.pillarbox_style
            && self.graphics.smart_room_pillarbox == p.smart_room_pillarbox
            && self.graphics.frame_pacing == p.frame_pacing
            && self.audio.source_mode == p.source_mode
            && self.audio.ui_sfx_enabled == p.ui_sfx_enabled
            && self.gameplay.battle_rng_mode == p.battle_rng_mode
            && self.gameplay.show_turbo_badge == p.show_turbo_badge
            && self.gameplay.show_fps_hud == p.show_fps_hud
            && self.gameplay.pause_on_unfocus == p.pause_on_unfocus
    }
}
