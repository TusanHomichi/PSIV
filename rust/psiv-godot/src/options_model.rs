//! Pure 4-tab view model and row-stepping state transitions for the live `F1`
//! Options overlay (`options_ui.rs`). Zero Godot dependencies so every tab and
//! setting mutation is covered by fast unit tests.

use psiv_data::settings::{
    AspectMode, AudioSourceMode, BattleRngMode, ControllerGlyphs, FramePacing, InputSettings,
    KNOWN_INPUT_ACTIONS, PlayerSettings, ScalingMode, ShaderPreset, WindowMode,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OptionsTab {
    Graphics,
    Audio,
    Gameplay,
    Controls,
}

impl OptionsTab {
    pub(crate) const ALL: &'static [Self] =
        &[Self::Graphics, Self::Audio, Self::Gameplay, Self::Controls];

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Graphics => "Graphics",
            Self::Audio => "Audio",
            Self::Gameplay => "Gameplay",
            Self::Controls => "Controls",
        }
    }

    pub(crate) const fn next(self) -> Self {
        match self {
            Self::Graphics => Self::Audio,
            Self::Audio => Self::Gameplay,
            Self::Gameplay => Self::Controls,
            Self::Controls => Self::Graphics,
        }
    }

    pub(crate) const fn prev(self) -> Self {
        match self {
            Self::Graphics => Self::Controls,
            Self::Audio => Self::Graphics,
            Self::Gameplay => Self::Audio,
            Self::Controls => Self::Gameplay,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RowControl {
    Step,
    ActionTrigger,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OptionRow {
    pub(crate) label: String,
    pub(crate) value: String,
    pub(crate) control: RowControl,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RowEffect {
    GraphicsChanged,
    WindowLayoutChanged,
    VsyncChanged,
    AudioChanged,
    GameplayChanged,
    InputChanged,
    StartRebind(String),
}

pub(crate) fn action_display_name(action: &str) -> &'static str {
    match action {
        "ui_up" => "D-Pad Up",
        "ui_down" => "D-Pad Down",
        "ui_left" => "D-Pad Left",
        "ui_right" => "D-Pad Right",
        "ui_accept" => "Confirm / C Button",
        "ui_cancel" => "Cancel / B Button",
        "psiv_camp" => "Camp Menu / A Button",
        "psiv_start" => "Start / Pause",
        "psiv_turbo" => "Turbo Hold",
        "psiv_options" => "Options Menu",
        _ => "Action",
    }
}

pub(crate) fn format_binding(settings: &PlayerSettings, action: &str) -> String {
    let Some(binding) = settings.input.bindings.get(action) else {
        return "(Unbound)".to_owned();
    };
    let mut parts = Vec::new();
    if !binding.keys.is_empty() {
        parts.push(binding.keys.join(" / "));
    }
    if !binding.joy_buttons.is_empty() {
        let pads: Vec<String> = binding
            .joy_buttons
            .iter()
            .map(|&btn| format_joy_button_label(settings.input.controller_glyphs, btn))
            .collect();
        parts.push(format!("[{}]", pads.join(", ")));
    }
    if !binding.joy_axes.is_empty() {
        let axes: Vec<String> = binding
            .joy_axes
            .iter()
            .map(|axis| {
                let dir = if axis.positive { "+" } else { "-" };
                format!("[Axis{}{}]", axis.axis, dir)
            })
            .collect();
        parts.push(axes.join(" "));
    }
    if parts.is_empty() {
        "(Unbound)".to_owned()
    } else {
        parts.join("  ")
    }
}

pub(crate) fn format_joy_button_label(glyphs: ControllerGlyphs, btn: u8) -> String {
    match (glyphs, btn) {
        (ControllerGlyphs::PlayStation, 0) => "Cross".to_owned(),
        (ControllerGlyphs::PlayStation, 1) => "Circle".to_owned(),
        (ControllerGlyphs::PlayStation, 2) => "Square".to_owned(),
        (ControllerGlyphs::PlayStation, 3) => "Triangle".to_owned(),
        (ControllerGlyphs::Nintendo, 0) => "B".to_owned(),
        (ControllerGlyphs::Nintendo, 1) => "A".to_owned(),
        (ControllerGlyphs::Nintendo, 2) => "Y".to_owned(),
        (ControllerGlyphs::Nintendo, 3) => "X".to_owned(),
        (_, 0) => "A".to_owned(),
        (_, 1) => "B".to_owned(),
        (_, 2) => "X".to_owned(),
        (_, 3) => "Y".to_owned(),
        (_, 4) => "Back".to_owned(),
        (_, 5) => "Guide".to_owned(),
        (_, 6) => "Start".to_owned(),
        (_, 7) => "L3".to_owned(),
        (_, 8) => "R3".to_owned(),
        (_, 9) => "LB".to_owned(),
        (_, 10) => "RB".to_owned(),
        (_, 11) => "D-Up".to_owned(),
        (_, 12) => "D-Down".to_owned(),
        (_, 13) => "D-Left".to_owned(),
        (_, 14) => "D-Right".to_owned(),
        (_, n) => format!("Btn {n}"),
    }
}

fn on_off(val: bool) -> String {
    if val {
        "On".to_owned()
    } else {
        "Off".to_owned()
    }
}

fn step_u8(val: &mut u8, delta: i32, min: u8, max: u8, step: i32) {
    let next = (i32::from(*val) + delta * step).clamp(i32::from(min), i32::from(max));
    *val = next as u8;
}

trait Cycle: Copy {
    fn next(self) -> Self;
    fn prev(self) -> Self;
}

macro_rules! impl_cycle {
    ($($ty:ty),* $(,)?) => {
        $(
            impl Cycle for $ty {
                fn next(self) -> Self {
                    self.next()
                }
                fn prev(self) -> Self {
                    self.prev()
                }
            }
        )*
    };
}

impl_cycle!(
    AspectMode,
    ScalingMode,
    ShaderPreset,
    WindowMode,
    FramePacing,
    AudioSourceMode,
    BattleRngMode,
    ControllerGlyphs,
);

fn cycle<T: Cycle>(v: T, d: i32) -> T {
    if d >= 0 { v.next() } else { v.prev() }
}

struct RowSpec {
    label: &'static str,
    control: RowControl,
    value: fn(&PlayerSettings) -> String,
    activate: fn(&mut PlayerSettings, i32) -> RowEffect,
}

const GRAPHICS_ROWS: &[RowSpec] = &[
    RowSpec {
        label: "Aspect Mode",
        control: RowControl::Step,
        value: |s| s.graphics.aspect_mode.label().into(),
        activate: |s, d| {
            s.graphics.aspect_mode = cycle(s.graphics.aspect_mode, d);
            RowEffect::GraphicsChanged
        },
    },
    RowSpec {
        label: "Pixel Scaling",
        control: RowControl::Step,
        value: |s| s.graphics.scaling_mode.label().into(),
        activate: |s, d| {
            s.graphics.scaling_mode = cycle(s.graphics.scaling_mode, d);
            RowEffect::GraphicsChanged
        },
    },
    RowSpec {
        label: "Shader Preset",
        control: RowControl::Step,
        value: |s| s.graphics.shader.label().into(),
        activate: |s, d| {
            s.graphics.shader = cycle(s.graphics.shader, d);
            RowEffect::GraphicsChanged
        },
    },
    RowSpec {
        label: "Scanlines",
        control: RowControl::Step,
        value: |s| format!("{}%", s.graphics.scanline_strength_pct),
        activate: |s, d| {
            step_u8(&mut s.graphics.scanline_strength_pct, d, 0, 100, 5);
            RowEffect::GraphicsChanged
        },
    },
    RowSpec {
        label: "CRT Curvature",
        control: RowControl::Step,
        value: |s| format!("{}%", s.graphics.curvature_pct),
        activate: |s, d| {
            step_u8(&mut s.graphics.curvature_pct, d, 0, 100, 5);
            RowEffect::GraphicsChanged
        },
    },
    RowSpec {
        label: "Corner Vignette",
        control: RowControl::Step,
        value: |s| format!("{}%", s.graphics.vignette_pct),
        activate: |s, d| {
            step_u8(&mut s.graphics.vignette_pct, d, 0, 100, 5);
            RowEffect::GraphicsChanged
        },
    },
    RowSpec {
        label: "Window Mode",
        control: RowControl::Step,
        value: |s| s.graphics.window_mode.label().into(),
        activate: |s, d| {
            s.graphics.window_mode = cycle(s.graphics.window_mode, d);
            RowEffect::WindowLayoutChanged
        },
    },
    RowSpec {
        label: "Window Scale",
        control: RowControl::Step,
        value: |s| {
            format!(
                "{}x ({}x{})",
                s.graphics.window_scale,
                320 * u16::from(s.graphics.window_scale),
                224 * u16::from(s.graphics.window_scale)
            )
        },
        activate: |s, d| {
            step_u8(&mut s.graphics.window_scale, d, 1, 8, 1);
            RowEffect::WindowLayoutChanged
        },
    },
    RowSpec {
        label: "Frame Pacing",
        control: RowControl::Step,
        value: |s| s.graphics.frame_pacing.label().into(),
        activate: |s, d| {
            s.graphics.frame_pacing = cycle(s.graphics.frame_pacing, d);
            RowEffect::VsyncChanged
        },
    },
    RowSpec {
        label: "Smart Room Pillarbox",
        control: RowControl::Step,
        value: |s| on_off(s.graphics.smart_room_pillarbox),
        activate: |s, _| {
            s.graphics.smart_room_pillarbox = !s.graphics.smart_room_pillarbox;
            RowEffect::GraphicsChanged
        },
    },
];

const AUDIO_ROWS: &[RowSpec] = &[
    RowSpec {
        label: "Master Volume",
        control: RowControl::Step,
        value: |s| format!("{}%", s.audio.master_pct),
        activate: |s, d| {
            step_u8(&mut s.audio.master_pct, d, 0, 100, 5);
            RowEffect::AudioChanged
        },
    },
    RowSpec {
        label: "FM Synth Balance",
        control: RowControl::Step,
        value: |s| format!("{}%", s.audio.fm_pct),
        activate: |s, d| {
            step_u8(&mut s.audio.fm_pct, d, 0, 100, 5);
            RowEffect::AudioChanged
        },
    },
    RowSpec {
        label: "PSG Chiptune Balance",
        control: RowControl::Step,
        value: |s| format!("{}%", s.audio.psg_pct),
        activate: |s, d| {
            step_u8(&mut s.audio.psg_pct, d, 0, 100, 5);
            RowEffect::AudioChanged
        },
    },
    RowSpec {
        label: "Mod BGM Volume",
        control: RowControl::Step,
        value: |s| format!("{}%", s.audio.bgm_pct),
        activate: |s, d| {
            step_u8(&mut s.audio.bgm_pct, d, 0, 100, 5);
            RowEffect::AudioChanged
        },
    },
    RowSpec {
        label: "Mod SFX Volume",
        control: RowControl::Step,
        value: |s| format!("{}%", s.audio.sfx_pct),
        activate: |s, d| {
            step_u8(&mut s.audio.sfx_pct, d, 0, 100, 5);
            RowEffect::AudioChanged
        },
    },
    RowSpec {
        label: "Mute All Audio",
        control: RowControl::Step,
        value: |s| on_off(s.audio.muted),
        activate: |s, _| {
            s.audio.muted = !s.audio.muted;
            RowEffect::AudioChanged
        },
    },
    RowSpec {
        label: "Mono Downmix",
        control: RowControl::Step,
        value: |s| on_off(s.audio.mono),
        activate: |s, _| {
            s.audio.mono = !s.audio.mono;
            RowEffect::AudioChanged
        },
    },
    RowSpec {
        label: "Audio Source",
        control: RowControl::Step,
        value: |s| s.audio.source_mode.label().into(),
        activate: |s, d| {
            s.audio.source_mode = cycle(s.audio.source_mode, d);
            RowEffect::AudioChanged
        },
    },
];

const GAMEPLAY_ROWS: &[RowSpec] = &[
    RowSpec {
        label: "Battle RNG",
        control: RowControl::Step,
        value: |s| s.gameplay.battle_rng_mode.label().into(),
        activate: |s, d| {
            s.gameplay.battle_rng_mode = cycle(s.gameplay.battle_rng_mode, d);
            RowEffect::GameplayChanged
        },
    },
    RowSpec {
        label: "Deterministic Seed",
        control: RowControl::Step,
        value: |s| format!("0x{:08X}", s.gameplay.battle_rng_seed),
        activate: |s, d| {
            s.gameplay.battle_rng_seed = s
                .gameplay
                .battle_rng_seed
                .wrapping_add_signed(d * 0x0101_0101);
            if s.gameplay.battle_rng_seed == 0 {
                s.gameplay.battle_rng_seed = 1;
            }
            RowEffect::GameplayChanged
        },
    },
    RowSpec {
        label: "Turbo Speed",
        control: RowControl::Step,
        value: |s| format!("{}x", s.gameplay.turbo_multiplier),
        activate: |s, d| {
            step_u8(&mut s.gameplay.turbo_multiplier, d, 2, 4, 1);
            RowEffect::GameplayChanged
        },
    },
    RowSpec {
        label: "Always Turbo",
        control: RowControl::Step,
        value: |s| on_off(s.gameplay.always_turbo),
        activate: |s, _| {
            s.gameplay.always_turbo = !s.gameplay.always_turbo;
            RowEffect::GameplayChanged
        },
    },
];

const CONTROLS_HEADER_ROWS: &[RowSpec] = &[
    RowSpec {
        label: "Button Glyphs",
        control: RowControl::Step,
        value: |s| s.input.controller_glyphs.label().into(),
        activate: |s, d| {
            s.input.controller_glyphs = cycle(s.input.controller_glyphs, d);
            RowEffect::InputChanged
        },
    },
    RowSpec {
        label: "Analog Deadzone",
        control: RowControl::Step,
        value: |s| format!("{}%", s.input.deadzone_pct),
        activate: |s, d| {
            step_u8(&mut s.input.deadzone_pct, d, 5, 60, 5);
            RowEffect::InputChanged
        },
    },
];

fn static_rows(tab: OptionsTab) -> &'static [RowSpec] {
    match tab {
        OptionsTab::Graphics => GRAPHICS_ROWS,
        OptionsTab::Audio => AUDIO_ROWS,
        OptionsTab::Gameplay => GAMEPLAY_ROWS,
        OptionsTab::Controls => CONTROLS_HEADER_ROWS,
    }
}

pub(crate) fn rows_for_tab(settings: &PlayerSettings, tab: OptionsTab) -> Vec<OptionRow> {
    let mut rows: Vec<OptionRow> = static_rows(tab)
        .iter()
        .map(|spec| OptionRow {
            label: spec.label.into(),
            value: (spec.value)(settings),
            control: spec.control,
        })
        .collect();
    if tab == OptionsTab::Controls {
        for &action in KNOWN_INPUT_ACTIONS {
            rows.push(OptionRow {
                label: action_display_name(action).into(),
                value: format_binding(settings, action),
                control: RowControl::ActionTrigger,
            });
        }
        rows.push(OptionRow {
            label: "Reset Controls to Defaults".into(),
            value: "[Enter]".into(),
            control: RowControl::ActionTrigger,
        });
    }
    rows
}

/// Applies a step (`delta` in `{-1, 1}`) or confirm (`delta == 0`) on `(tab, row)`.
pub(crate) fn activate_row(
    settings: &mut PlayerSettings,
    tab: OptionsTab,
    row: usize,
    delta: i32,
) -> Option<RowEffect> {
    let d = if delta == 0 { 1 } else { delta.signum() };
    if let Some(spec) = static_rows(tab).get(row) {
        return Some((spec.activate)(settings, d));
    }
    if tab != OptionsTab::Controls {
        return None;
    }
    let action_idx = row - CONTROLS_HEADER_ROWS.len();
    if let Some(&action) = KNOWN_INPUT_ACTIONS.get(action_idx) {
        return (delta == 0).then(|| RowEffect::StartRebind(action.to_owned()));
    }
    if action_idx == KNOWN_INPUT_ACTIONS.len() && delta == 0 {
        settings.input = InputSettings::default();
        return Some(RowEffect::InputChanged);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_model_steps_every_tab_and_resets_controls() {
        let mut s = PlayerSettings::default();
        assert_eq!(rows_for_tab(&s, OptionsTab::Graphics).len(), 10);
        assert_eq!(rows_for_tab(&s, OptionsTab::Audio).len(), 8);
        assert_eq!(rows_for_tab(&s, OptionsTab::Gameplay).len(), 4);
        assert_eq!(
            rows_for_tab(&s, OptionsTab::Controls).len(),
            KNOWN_INPUT_ACTIONS.len() + 3
        );

        assert_eq!(
            activate_row(&mut s, OptionsTab::Graphics, 0, 1),
            Some(RowEffect::GraphicsChanged)
        );
        assert_eq!(s.graphics.aspect_mode, AspectMode::SquarePixels);
        assert_eq!(
            activate_row(&mut s, OptionsTab::Graphics, 7, 1),
            Some(RowEffect::WindowLayoutChanged)
        );
        assert_eq!(s.graphics.window_scale, 5);
        assert_eq!(
            activate_row(&mut s, OptionsTab::Graphics, 8, 1),
            Some(RowEffect::VsyncChanged)
        );

        assert_eq!(
            activate_row(&mut s, OptionsTab::Audio, 5, 0),
            Some(RowEffect::AudioChanged)
        );
        assert!(s.audio.muted);

        assert_eq!(
            activate_row(&mut s, OptionsTab::Gameplay, 0, 1),
            Some(RowEffect::GameplayChanged)
        );
        assert_eq!(s.gameplay.battle_rng_mode, BattleRngMode::Fair);

        assert_eq!(
            activate_row(&mut s, OptionsTab::Controls, 1, 1),
            Some(RowEffect::InputChanged)
        );
        assert_eq!(s.input.deadzone_pct, 25);

        assert_eq!(
            activate_row(&mut s, OptionsTab::Controls, 2, 0),
            Some(RowEffect::StartRebind(KNOWN_INPUT_ACTIONS[0].to_owned()))
        );
        assert_eq!(activate_row(&mut s, OptionsTab::Controls, 2, 1), None);
        let reset_row = 2 + KNOWN_INPUT_ACTIONS.len();
        assert_eq!(
            activate_row(&mut s, OptionsTab::Controls, reset_row, -1),
            None
        );
        assert_eq!(
            activate_row(&mut s, OptionsTab::Controls, reset_row, 0),
            Some(RowEffect::InputChanged)
        );
        assert_eq!(
            rows_for_tab(&s, OptionsTab::Controls)[0].control,
            RowControl::Step
        );
        assert_eq!(
            rows_for_tab(&s, OptionsTab::Controls)[reset_row].control,
            RowControl::ActionTrigger
        );
    }
}
