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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OptionRow {
    pub(crate) label: String,
    pub(crate) value: String,
    pub(crate) can_step: bool,
    pub(crate) is_action_trigger: bool,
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

pub(crate) fn rows_for_tab(settings: &PlayerSettings, tab: OptionsTab) -> Vec<OptionRow> {
    match tab {
        OptionsTab::Graphics => {
            let g = &settings.graphics;
            vec![
                OptionRow {
                    label: "Aspect Mode".into(),
                    value: g.aspect_mode.label().into(),
                    can_step: true,
                    is_action_trigger: false,
                },
                OptionRow {
                    label: "Pixel Scaling".into(),
                    value: g.scaling_mode.label().into(),
                    can_step: true,
                    is_action_trigger: false,
                },
                OptionRow {
                    label: "Shader Preset".into(),
                    value: g.shader.label().into(),
                    can_step: true,
                    is_action_trigger: false,
                },
                OptionRow {
                    label: "Scanlines".into(),
                    value: format!("{}%", g.scanline_strength_pct),
                    can_step: true,
                    is_action_trigger: false,
                },
                OptionRow {
                    label: "CRT Curvature".into(),
                    value: format!("{}%", g.curvature_pct),
                    can_step: true,
                    is_action_trigger: false,
                },
                OptionRow {
                    label: "Corner Vignette".into(),
                    value: format!("{}%", g.vignette_pct),
                    can_step: true,
                    is_action_trigger: false,
                },
                OptionRow {
                    label: "Window Mode".into(),
                    value: g.window_mode.label().into(),
                    can_step: true,
                    is_action_trigger: false,
                },
                OptionRow {
                    label: "Window Scale".into(),
                    value: format!(
                        "{}x ({}x{})",
                        g.window_scale,
                        320 * u16::from(g.window_scale),
                        224 * u16::from(g.window_scale)
                    ),
                    can_step: true,
                    is_action_trigger: false,
                },
                OptionRow {
                    label: "Frame Pacing".into(),
                    value: g.frame_pacing.label().into(),
                    can_step: true,
                    is_action_trigger: false,
                },
                OptionRow {
                    label: "Smart Room Pillarbox".into(),
                    value: on_off(g.smart_room_pillarbox),
                    can_step: true,
                    is_action_trigger: false,
                },
            ]
        }
        OptionsTab::Audio => {
            let a = &settings.audio;
            vec![
                OptionRow {
                    label: "Master Volume".into(),
                    value: format!("{}%", a.master_pct),
                    can_step: true,
                    is_action_trigger: false,
                },
                OptionRow {
                    label: "FM Synth Balance".into(),
                    value: format!("{}%", a.fm_pct),
                    can_step: true,
                    is_action_trigger: false,
                },
                OptionRow {
                    label: "PSG Chiptune Balance".into(),
                    value: format!("{}%", a.psg_pct),
                    can_step: true,
                    is_action_trigger: false,
                },
                OptionRow {
                    label: "Mod BGM Volume".into(),
                    value: format!("{}%", a.bgm_pct),
                    can_step: true,
                    is_action_trigger: false,
                },
                OptionRow {
                    label: "Mod SFX Volume".into(),
                    value: format!("{}%", a.sfx_pct),
                    can_step: true,
                    is_action_trigger: false,
                },
                OptionRow {
                    label: "Mute All Audio".into(),
                    value: on_off(a.muted),
                    can_step: true,
                    is_action_trigger: false,
                },
                OptionRow {
                    label: "Mono Downmix".into(),
                    value: on_off(a.mono),
                    can_step: true,
                    is_action_trigger: false,
                },
                OptionRow {
                    label: "Audio Source".into(),
                    value: a.source_mode.label().into(),
                    can_step: true,
                    is_action_trigger: false,
                },
            ]
        }
        OptionsTab::Gameplay => {
            let gp = &settings.gameplay;
            vec![
                OptionRow {
                    label: "Battle RNG".into(),
                    value: gp.battle_rng_mode.label().into(),
                    can_step: true,
                    is_action_trigger: false,
                },
                OptionRow {
                    label: "Deterministic Seed".into(),
                    value: format!("0x{:08X}", gp.battle_rng_seed),
                    can_step: true,
                    is_action_trigger: false,
                },
                OptionRow {
                    label: "Turbo Speed".into(),
                    value: format!("{}x", gp.turbo_multiplier),
                    can_step: true,
                    is_action_trigger: false,
                },
                OptionRow {
                    label: "Always Turbo".into(),
                    value: on_off(gp.always_turbo),
                    can_step: true,
                    is_action_trigger: false,
                },
            ]
        }
        OptionsTab::Controls => {
            let mut rows = vec![
                OptionRow {
                    label: "Button Glyphs".into(),
                    value: settings.input.controller_glyphs.label().into(),
                    can_step: true,
                    is_action_trigger: false,
                },
                OptionRow {
                    label: "Analog Deadzone".into(),
                    value: format!("{}%", settings.input.deadzone_pct),
                    can_step: true,
                    is_action_trigger: false,
                },
            ];
            for &action in KNOWN_INPUT_ACTIONS {
                rows.push(OptionRow {
                    label: action_display_name(action).into(),
                    value: format_binding(settings, action),
                    can_step: false,
                    is_action_trigger: true,
                });
            }
            rows.push(OptionRow {
                label: "Reset Controls to Defaults".into(),
                value: "[Enter]".into(),
                can_step: false,
                is_action_trigger: true,
            });
            rows
        }
    }
}

/// Applies a step (`delta` in `{-1, 1}`) or confirm (`delta == 0`) on `(tab, row)`.
pub(crate) fn activate_row(
    settings: &mut PlayerSettings,
    tab: OptionsTab,
    row: usize,
    delta: i32,
) -> Option<RowEffect> {
    let d = if delta == 0 { 1 } else { delta.signum() };
    match tab {
        OptionsTab::Graphics => {
            let g = &mut settings.graphics;
            match row {
                0 => g.aspect_mode = cycle_aspect(g.aspect_mode, d),
                1 => g.scaling_mode = cycle_scaling(g.scaling_mode, d),
                2 => g.shader = cycle_shader(g.shader, d),
                3 => step_u8(&mut g.scanline_strength_pct, d, 0, 100, 5),
                4 => step_u8(&mut g.curvature_pct, d, 0, 100, 5),
                5 => step_u8(&mut g.vignette_pct, d, 0, 100, 5),
                6 => {
                    g.window_mode = cycle_window(g.window_mode, d);
                    return Some(RowEffect::WindowLayoutChanged);
                }
                7 => {
                    step_u8(&mut g.window_scale, d, 1, 8, 1);
                    return Some(RowEffect::WindowLayoutChanged);
                }
                8 => {
                    g.frame_pacing = cycle_pacing(g.frame_pacing, d);
                    return Some(RowEffect::VsyncChanged);
                }
                9 => g.smart_room_pillarbox = !g.smart_room_pillarbox,
                _ => return None,
            }
            Some(RowEffect::GraphicsChanged)
        }
        OptionsTab::Audio => {
            let a = &mut settings.audio;
            match row {
                0 => step_u8(&mut a.master_pct, d, 0, 100, 5),
                1 => step_u8(&mut a.fm_pct, d, 0, 100, 5),
                2 => step_u8(&mut a.psg_pct, d, 0, 100, 5),
                3 => step_u8(&mut a.bgm_pct, d, 0, 100, 5),
                4 => step_u8(&mut a.sfx_pct, d, 0, 100, 5),
                5 => a.muted = !a.muted,
                6 => a.mono = !a.mono,
                7 => a.source_mode = cycle_audio_source(a.source_mode, d),
                _ => return None,
            }
            Some(RowEffect::AudioChanged)
        }
        OptionsTab::Gameplay => {
            let gp = &mut settings.gameplay;
            match row {
                0 => gp.battle_rng_mode = cycle_rng(gp.battle_rng_mode, d),
                1 => {
                    gp.battle_rng_seed = gp.battle_rng_seed.wrapping_add_signed(d * 0x0101_0101);
                    if gp.battle_rng_seed == 0 {
                        gp.battle_rng_seed = 1;
                    }
                }
                2 => step_u8(&mut gp.turbo_multiplier, d, 2, 4, 1),
                3 => gp.always_turbo = !gp.always_turbo,
                _ => return None,
            }
            Some(RowEffect::GameplayChanged)
        }
        OptionsTab::Controls => {
            if row == 0 {
                settings.input.controller_glyphs =
                    cycle_glyphs(settings.input.controller_glyphs, d);
                return Some(RowEffect::InputChanged);
            }
            if row == 1 {
                step_u8(&mut settings.input.deadzone_pct, d, 5, 60, 5);
                return Some(RowEffect::InputChanged);
            }
            let action_idx = row - 2;
            if let Some(&action) = KNOWN_INPUT_ACTIONS.get(action_idx) {
                return if delta == 0 {
                    Some(RowEffect::StartRebind(action.to_owned()))
                } else {
                    None
                };
            }
            if action_idx == KNOWN_INPUT_ACTIONS.len() && delta == 0 {
                settings.input = InputSettings::default();
                return Some(RowEffect::InputChanged);
            }
            None
        }
    }
}

fn cycle_aspect(v: AspectMode, d: i32) -> AspectMode {
    if d >= 0 { v.next() } else { v.prev() }
}
fn cycle_scaling(v: ScalingMode, d: i32) -> ScalingMode {
    if d >= 0 { v.next() } else { v.prev() }
}
fn cycle_shader(v: ShaderPreset, d: i32) -> ShaderPreset {
    if d >= 0 { v.next() } else { v.prev() }
}
fn cycle_window(v: WindowMode, d: i32) -> WindowMode {
    if d >= 0 { v.next() } else { v.prev() }
}
fn cycle_pacing(v: FramePacing, d: i32) -> FramePacing {
    if d >= 0 { v.next() } else { v.prev() }
}
fn cycle_audio_source(v: AudioSourceMode, d: i32) -> AudioSourceMode {
    if d >= 0 { v.next() } else { v.prev() }
}
fn cycle_rng(v: BattleRngMode, d: i32) -> BattleRngMode {
    if d >= 0 { v.next() } else { v.prev() }
}
fn cycle_glyphs(v: ControllerGlyphs, d: i32) -> ControllerGlyphs {
    if d >= 0 { v.next() } else { v.prev() }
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
    }
}
