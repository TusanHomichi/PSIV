//! Pure 4-tab view model, section layout, descriptions, and reset transitions
//! for the live `F1` (`psiv_options`) overlay (`options_ui.rs`). Zero Godot
//! dependencies so every tab, row, preset, and reset path has fast unit tests.

use psiv_data::settings::{
    AspectMode, AudioSettings, AudioSourceMode, BattleRngMode, BindingSlot, ControlLayoutPreset,
    ControllerGlyphs, DEFAULT_BATTLE_RNG_SEED, FramePacing, GameplaySettings, GraphicsSettings,
    InputSettings, KNOWN_INPUT_ACTIONS, MONITOR_INDEX_RANGE, PillarboxStyle, PlayerSettings,
    ScalingMode, SettingsPreset, ShaderPreset, TextSpeed, UI_SCALE_PCT_VALUES, WindowMode,
    action_bindings_for_preset,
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
    Slider {
        min: u8,
        max: u8,
        step: u8,
        value: u8,
    },
    Toggle(bool),
    Cycle {
        index: usize,
        count: usize,
    },
    Step,
    Binding {
        action: &'static str,
    },
    ActionTrigger,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OptionRow {
    pub(crate) section: &'static str,
    pub(crate) label: String,
    pub(crate) value: String,
    pub(crate) description: &'static str,
    pub(crate) is_default: bool,
    pub(crate) control: RowControl,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OptionSection {
    pub(crate) title: &'static str,
    pub(crate) start_row: usize,
    pub(crate) row_count: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AudioPreviewKind {
    Fm,
    Psg,
}

pub(crate) fn audio_preview_for_row(tab: OptionsTab, row: usize) -> Option<AudioPreviewKind> {
    if tab != OptionsTab::Audio {
        return None;
    }
    match AUDIO_ROWS.get(row).map(|spec| spec.label) {
        Some("Master Volume" | "FM Synth Balance") => Some(AudioPreviewKind::Fm),
        Some("PSG Chiptune Balance") => Some(AudioPreviewKind::Psg),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RowEffect {
    GraphicsChanged,
    WindowLayoutChanged,
    VsyncChanged,
    AudioChanged,
    GameplayChanged,
    InputChanged,
    PresetApplied(SettingsPreset),
    StartRebind { action: String, slot: BindingSlot },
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

fn action_description(action: &str) -> &'static str {
    match action {
        "ui_up" => "Move up in field maps, battle menus, and dialogs.",
        "ui_down" => "Move down in field maps, battle menus, and dialogs.",
        "ui_left" => "Move left in field maps, battle menus, and dialogs.",
        "ui_right" => "Move right in field maps, battle menus, and dialogs.",
        "ui_accept" => "Confirm selection, talk to NPCs, and advance dialogue (Genesis C).",
        "ui_cancel" => "Cancel menu selection or back out of dialogs (Genesis B).",
        "psiv_camp" => "Open the party camp menu on the field (Genesis A).",
        "psiv_start" => "Pause or open the start menu where supported.",
        "psiv_turbo" => "Hold to engage Turbo fast-forward multiplier.",
        "psiv_options" => "Open or close the remaster Options drawer.",
        _ => "Rebind keyboard or gamepad control for this action.",
    }
}

pub(crate) fn format_binding_slot(
    settings: &PlayerSettings,
    action: &str,
    slot: BindingSlot,
) -> String {
    let Some(binding) = settings.input.bindings.get(action) else {
        return "—".to_owned();
    };
    let mut parts = Vec::new();
    if let Some(key) = binding.key_in_slot(slot) {
        parts.push(key.to_owned());
    }
    if let Some(btn) = binding.joy_button_in_slot(slot) {
        parts.push(format!(
            "[{}]",
            format_joy_button_label(settings.input.controller_glyphs, btn)
        ));
    }
    if let Some(axis) = binding.joy_axis_in_slot(slot) {
        let dir = if axis.positive { "+" } else { "-" };
        parts.push(format!("[Axis{}{dir}]", axis.axis));
    }
    if parts.is_empty() {
        "—".to_owned()
    } else {
        parts.join(" ")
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

trait Cycle: Copy + PartialEq + 'static {
    const ALL: &'static [Self];
    fn next(self) -> Self;
    fn prev(self) -> Self;
    fn cycle_control(self) -> RowControl {
        let index = Self::ALL.iter().position(|&v| v == self).unwrap_or(0);
        RowControl::Cycle {
            index,
            count: Self::ALL.len(),
        }
    }
}

macro_rules! impl_cycle {
    ($($ty:ty),* $(,)?) => {
        $(
            impl Cycle for $ty {
                const ALL: &'static [Self] = <$ty>::ALL;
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
    PillarboxStyle,
    ShaderPreset,
    WindowMode,
    FramePacing,
    AudioSourceMode,
    BattleRngMode,
    TextSpeed,
    ControllerGlyphs,
    ControlLayoutPreset,
);

fn cycle<T: Cycle>(v: T, d: i32) -> T {
    if d >= 0 { v.next() } else { v.prev() }
}

fn clamped_monitor_count(monitor_count: u8) -> u8 {
    monitor_count.clamp(1, *MONITOR_INDEX_RANGE.end() + 1)
}

fn monitor_cycle(monitor_index: Option<u8>, monitor_count: u8) -> (usize, usize) {
    let count = usize::from(clamped_monitor_count(monitor_count));
    let total = count + 1;
    let index = match monitor_index {
        None => 0,
        Some(idx) => (usize::from(idx) + 1).min(total - 1),
    };
    (index, total)
}

fn format_monitor(monitor_index: Option<u8>, monitor_count: u8) -> String {
    match monitor_index {
        None => "Auto".to_owned(),
        Some(idx) if idx < clamped_monitor_count(monitor_count) => format!("Display {}", idx + 1),
        Some(idx) => format!("Display {} (Auto)", idx + 1),
    }
}

fn step_monitor(monitor_index: &mut Option<u8>, delta: i32, monitor_count: u8) {
    let (cur, total) = monitor_cycle(*monitor_index, monitor_count);
    let step = delta.rem_euclid(total as i32) as usize;
    let next = (cur + step) % total;
    *monitor_index = (next > 0).then(|| (next - 1) as u8);
}

fn ui_scale_index(pct: u8) -> usize {
    UI_SCALE_PCT_VALUES
        .iter()
        .position(|&v| v == pct)
        .unwrap_or(0)
}

fn step_ui_scale(pct: &mut u8, delta: i32) {
    let len = UI_SCALE_PCT_VALUES.len();
    let cur = ui_scale_index(*pct);
    let step = delta.rem_euclid(len as i32) as usize;
    *pct = UI_SCALE_PCT_VALUES[(cur + step) % len];
}

struct RowSpec {
    section: &'static str,
    label: &'static str,
    description: &'static str,
    control: fn(&PlayerSettings, u8) -> RowControl,
    value: fn(&PlayerSettings, u8) -> String,
    is_default: fn(&PlayerSettings) -> bool,
    activate: fn(&mut PlayerSettings, i32, u8) -> Option<RowEffect>,
    reset: Option<fn(&mut PlayerSettings) -> RowEffect>,
}

macro_rules! preset_row {
    ($label:literal, $desc:literal, $preset:expr) => {
        RowSpec {
            section: "Presets",
            label: $label,
            description: $desc,
            control: |_, _| RowControl::ActionTrigger,
            value: |s, _| {
                if s.matches_preset($preset) {
                    "Active".into()
                } else {
                    "Apply".into()
                }
            },
            is_default: |_| true,
            activate: |s, d, _| {
                if d != 0 {
                    return None;
                }
                s.apply_preset($preset);
                Some(RowEffect::PresetApplied($preset))
            },
            reset: None,
        }
    };
}

macro_rules! cycle_row {
    ($section:literal, $label:literal, $desc:literal, $group:ident.$field:ident: $ty:ty => $effect:expr) => {
        RowSpec {
            section: $section,
            label: $label,
            description: $desc,
            control: |s, _| s.$group.$field.cycle_control(),
            value: |s, _| s.$group.$field.label().into(),
            is_default: |s| s.$group.$field == <$ty>::default(),
            activate: |s, d, _| {
                s.$group.$field = cycle(s.$group.$field, d);
                Some($effect)
            },
            reset: Some(|s| {
                s.$group.$field = <$ty>::default();
                $effect
            }),
        }
    };
}

macro_rules! toggle_row {
    ($section:literal, $label:literal, $desc:literal, $group:ident.$field:ident: $defaults:ty => $effect:expr) => {
        RowSpec {
            section: $section,
            label: $label,
            description: $desc,
            control: |s, _| RowControl::Toggle(s.$group.$field),
            value: |s, _| on_off(s.$group.$field),
            is_default: |s| s.$group.$field == <$defaults>::default().$field,
            activate: |s, _, _| {
                s.$group.$field = !s.$group.$field;
                Some($effect)
            },
            reset: Some(|s| {
                s.$group.$field = <$defaults>::default().$field;
                $effect
            }),
        }
    };
}

macro_rules! slider_row {
    ($section:literal, $label:literal, $desc:literal, $group:ident.$field:ident: $defaults:ty, $min:expr, $max:expr, $step:expr, $fmt:literal => $effect:expr) => {
        RowSpec {
            section: $section,
            label: $label,
            description: $desc,
            control: |s, _| RowControl::Slider {
                min: $min,
                max: $max,
                step: $step,
                value: s.$group.$field,
            },
            value: |s, _| format!($fmt, s.$group.$field),
            is_default: |s| s.$group.$field == <$defaults>::default().$field,
            activate: |s, d, _| {
                step_u8(&mut s.$group.$field, d, $min, $max, i32::from($step));
                Some($effect)
            },
            reset: Some(|s| {
                s.$group.$field = <$defaults>::default().$field;
                $effect
            }),
        }
    };
}

const GRAPHICS_ROWS: &[RowSpec] = &[
    preset_row!(
        "Retail Purist Preset",
        "Apply 4:3 CRT Classic presentation, pure black borders, and Chip Only audio.",
        SettingsPreset::RetailPurist
    ),
    preset_row!(
        "Modern Crisp Preset",
        "Apply 16:9 Field presentation, Sharp Bilinear filtering, and Algo Starfield borders.",
        SettingsPreset::ModernCrisp
    ),
    cycle_row!(
        "Display",
        "Aspect Mode",
        "Choose 4:3 CRT pixel aspect, 1:1 square pixels, 16:9 field expansion, or stretch.",
        graphics.aspect_mode: AspectMode => RowEffect::GraphicsChanged
    ),
    cycle_row!(
        "Display",
        "Pixel Scaling",
        "Smoothly fill available height/width or snap to clean integer multiples.",
        graphics.scaling_mode: ScalingMode => RowEffect::GraphicsChanged
    ),
    cycle_row!(
        "Display",
        "Pillarbox Border",
        "Select border art behind 4:3/1:1 margins: Pure Black, Algo Starfield, or Ambient Glow.",
        graphics.pillarbox_style: PillarboxStyle => RowEffect::GraphicsChanged
    ),
    toggle_row!(
        "Display",
        "Smart Room Pillarbox",
        "Automatically frame small 320px interior maps when 16:9 Field mode is active.",
        graphics.smart_room_pillarbox: GraphicsSettings => RowEffect::GraphicsChanged
    ),
    toggle_row!(
        "Display",
        "Smooth Camera",
        "Interpolate field camera motion between 60 Hz ticks for high-refresh displays.",
        graphics.smooth_camera: GraphicsSettings => RowEffect::GraphicsChanged
    ),
    cycle_row!(
        "CRT & Shaders",
        "Shader Preset",
        "Post-processing filter over the playfield: Crisp Raw, Sharp Bilinear, CRT, or Composite.",
        graphics.shader: ShaderPreset => RowEffect::GraphicsChanged
    ),
    slider_row!(
        "CRT & Shaders",
        "Scanlines",
        "Horizontal scanline intensity for CRT and Composite shader presets (0-100%).",
        graphics.scanline_strength_pct: GraphicsSettings, 0, 100, 5, "{}%" => RowEffect::GraphicsChanged
    ),
    slider_row!(
        "CRT & Shaders",
        "CRT Curvature",
        "Barrel warp curvature intensity for CRT Classic presentation (0-100%).",
        graphics.curvature_pct: GraphicsSettings, 0, 100, 5, "{}%" => RowEffect::GraphicsChanged
    ),
    slider_row!(
        "CRT & Shaders",
        "Corner Vignette",
        "Corner darkening intensity for CRT shader presets (0-100%).",
        graphics.vignette_pct: GraphicsSettings, 0, 100, 5, "{}%" => RowEffect::GraphicsChanged
    ),
    cycle_row!(
        "Window & Interface",
        "Window Mode",
        "Switch between resizable Windowed mode and Borderless Fullscreen.",
        graphics.window_mode: WindowMode => RowEffect::WindowLayoutChanged
    ),
    RowSpec {
        section: "Window & Interface",
        label: "Window Scale",
        description: "Preset integer window multiplier over the 320x224 cartridge base raster (1x-8x).",
        control: |s, _| RowControl::Slider {
            min: 1,
            max: 8,
            step: 1,
            value: s.graphics.window_scale,
        },
        value: |s, _| {
            format!(
                "{}x ({}x{})",
                s.graphics.window_scale,
                320 * u16::from(s.graphics.window_scale),
                224 * u16::from(s.graphics.window_scale)
            )
        },
        is_default: |s| s.graphics.window_scale == GraphicsSettings::default().window_scale,
        activate: |s, d, _| {
            step_u8(&mut s.graphics.window_scale, d, 1, 8, 1);
            Some(RowEffect::WindowLayoutChanged)
        },
        reset: Some(|s| {
            s.graphics.window_scale = GraphicsSettings::default().window_scale;
            RowEffect::WindowLayoutChanged
        }),
    },
    RowSpec {
        section: "Window & Interface",
        label: "Display Monitor",
        description: "Choose which connected monitor displays the game window (Auto or Display 1..N).",
        control: |s, count| {
            let (index, total) = monitor_cycle(s.graphics.monitor_index, count);
            RowControl::Cycle {
                index,
                count: total,
            }
        },
        value: |s, count| format_monitor(s.graphics.monitor_index, count),
        is_default: |s| s.graphics.monitor_index.is_none(),
        activate: |s, d, count| {
            step_monitor(&mut s.graphics.monitor_index, d, count);
            Some(RowEffect::WindowLayoutChanged)
        },
        reset: Some(|s| {
            s.graphics.monitor_index = None;
            RowEffect::WindowLayoutChanged
        }),
    },
    cycle_row!(
        "Window & Interface",
        "Frame Pacing",
        "Synchronize swap timing to display VSync or run uncapped.",
        graphics.frame_pacing: FramePacing => RowEffect::VsyncChanged
    ),
    RowSpec {
        section: "Window & Interface",
        label: "Menu UI Scale",
        description: "Scale factor for shell overlays (Options, Pause Drawer, Toasts): 100%, 125%, or 150%.",
        control: |s, _| RowControl::Cycle {
            index: ui_scale_index(s.graphics.ui_scale_pct),
            count: UI_SCALE_PCT_VALUES.len(),
        },
        value: |s, _| format!("{}%", s.graphics.ui_scale_pct),
        is_default: |s| s.graphics.ui_scale_pct == GraphicsSettings::default().ui_scale_pct,
        activate: |s, d, _| {
            step_ui_scale(&mut s.graphics.ui_scale_pct, d);
            Some(RowEffect::GraphicsChanged)
        },
        reset: Some(|s| {
            s.graphics.ui_scale_pct = GraphicsSettings::default().ui_scale_pct;
            RowEffect::GraphicsChanged
        }),
    },
    toggle_row!(
        "Accessibility",
        "Reduce Screen Flashes",
        "Soften rapid bright battle and event screen flashes without altering game logic.",
        graphics.reduce_flashes: GraphicsSettings => RowEffect::GraphicsChanged
    ),
];

const AUDIO_ROWS: &[RowSpec] = &[
    slider_row!(
        "Mixer",
        "Master Volume",
        "Overall output level across synthesized chips and mod audio tracks (0-100%).",
        audio.master_pct: AudioSettings, 0, 100, 5, "{}%" => RowEffect::AudioChanged
    ),
    slider_row!(
        "Mixer",
        "FM Synth Balance",
        "YM2612 6-channel FM synthesizer gain relative to PSG and PCM channels (0-100%).",
        audio.fm_pct: AudioSettings, 0, 100, 5, "{}%" => RowEffect::AudioChanged
    ),
    slider_row!(
        "Mixer",
        "PSG Chiptune Balance",
        "SN76489 4-channel square/noise chip gain relative to FM synth (0-100%).",
        audio.psg_pct: AudioSettings, 0, 100, 5, "{}%" => RowEffect::AudioChanged
    ),
    slider_row!(
        "Mixer",
        "Mod BGM Volume",
        "Gain applied to external `.ogg`/`.wav` mod music replacements (0-100%).",
        audio.bgm_pct: AudioSettings, 0, 100, 5, "{}%" => RowEffect::AudioChanged
    ),
    slider_row!(
        "Mixer",
        "Mod SFX Volume",
        "Gain applied to external `.ogg`/`.wav` mod sound effect overrides (0-100%).",
        audio.sfx_pct: AudioSettings, 0, 100, 5, "{}%" => RowEffect::AudioChanged
    ),
    toggle_row!(
        "Mixer",
        "Mute All Audio",
        "Silence speaker output while keeping sound driver timing advancing accurately.",
        audio.muted: AudioSettings => RowEffect::AudioChanged
    ),
    toggle_row!(
        "Mixer",
        "Mono Downmix",
        "Fold left and right stereo channels equally to dual-mono output.",
        audio.mono: AudioSettings => RowEffect::AudioChanged
    ),
    cycle_row!(
        "Chip & Mod Source",
        "Audio Source",
        "Choose whether mod audio files override YM2612/PSG playback or force Chip Only.",
        audio.source_mode: AudioSourceMode => RowEffect::AudioChanged
    ),
    toggle_row!(
        "Shell & Window",
        "Menu UI Sounds",
        "Play soft feedback chimes when navigating shell overlays and adjusting sliders.",
        audio.ui_sfx_enabled: AudioSettings => RowEffect::AudioChanged
    ),
    toggle_row!(
        "Shell & Window",
        "Mute When Unfocused",
        "Automatically silence audio while another desktop window has focus.",
        audio.mute_on_unfocus: AudioSettings => RowEffect::AudioChanged
    ),
];

const GAMEPLAY_ROWS: &[RowSpec] = &[
    cycle_row!(
        "Battle",
        "Battle RNG",
        "Use exact cartridge Retail LCG, Fair anti-streak quantile bag, or fixed Seeded PRNG.",
        gameplay.battle_rng_mode: BattleRngMode => RowEffect::GameplayChanged
    ),
    RowSpec {
        section: "Battle",
        label: "Deterministic Seed",
        description: "Starting 32-bit LCG seed used when Battle RNG is set to Seeded.",
        control: |_, _| RowControl::Step,
        value: |s, _| format!("0x{:08X}", s.gameplay.battle_rng_seed),
        is_default: |s| s.gameplay.battle_rng_seed == DEFAULT_BATTLE_RNG_SEED,
        activate: |s, d, _| {
            s.gameplay.battle_rng_seed = s
                .gameplay
                .battle_rng_seed
                .wrapping_add_signed(d * 0x0101_0101);
            if s.gameplay.battle_rng_seed == 0 {
                s.gameplay.battle_rng_seed = 1;
            }
            Some(RowEffect::GameplayChanged)
        },
        reset: Some(|s| {
            s.gameplay.battle_rng_seed = DEFAULT_BATTLE_RNG_SEED;
            RowEffect::GameplayChanged
        }),
    },
    slider_row!(
        "Speed & HUD",
        "Turbo Speed",
        "Frame-step speed multiplier applied while Turbo is engaged (2x-4x).",
        gameplay.turbo_multiplier: GameplaySettings, 2, 4, 1, "{}x" => RowEffect::GameplayChanged
    ),
    toggle_row!(
        "Speed & HUD",
        "Always Turbo",
        "Keep Turbo speed engaged continuously without holding the Turbo key.",
        gameplay.always_turbo: GameplaySettings => RowEffect::GameplayChanged
    ),
    toggle_row!(
        "Speed & HUD",
        "Show Turbo Badge",
        "Display a compact corner indicator while Turbo fast-forward is running.",
        gameplay.show_turbo_badge: GameplaySettings => RowEffect::GameplayChanged
    ),
    toggle_row!(
        "Speed & HUD",
        "Show FPS Overlay",
        "Display a minimal frame-rate counter in the corner of the window.",
        gameplay.show_fps_hud: GameplaySettings => RowEffect::GameplayChanged
    ),
    cycle_row!(
        "Dialogue & Saves",
        "Text Speed",
        "Dialogue reveal cadence: Retail (cartridge 1x), Fast (2x), or Instant full-page reveal.",
        gameplay.text_speed: TextSpeed => RowEffect::GameplayChanged
    ),
    toggle_row!(
        "Dialogue & Saves",
        "Save Slot Details",
        "Display leader, level, location, and meseta for the highlighted title save slot.",
        gameplay.show_save_slot_details: GameplaySettings => RowEffect::GameplayChanged
    ),
    toggle_row!(
        "Window Behavior",
        "Pause When Unfocused",
        "Pause simulation steps while the desktop window loses input focus.",
        gameplay.pause_on_unfocus: GameplaySettings => RowEffect::GameplayChanged
    ),
];

const CONTROLS_HEADER_ROWS: &[RowSpec] = &[
    cycle_row!(
        "Controller & Layout",
        "Button Glyphs",
        "Prompt badge family shown in menus and footers (Auto, Keyboard, Xbox, PlayStation, Nintendo).",
        input.controller_glyphs: ControllerGlyphs => RowEffect::InputChanged
    ),
    RowSpec {
        section: "Controller & Layout",
        label: "Control Layout Preset",
        description: "Switch action bindings between Modern (Z Confirm) and Genesis A/B/C (Z Camp, X Cancel, C Confirm).",
        control: |s, _| s.input.layout_preset.cycle_control(),
        value: |s, _| s.input.layout_preset.label().into(),
        is_default: |s| s.input.layout_preset == ControlLayoutPreset::default(),
        activate: |s, d, _| {
            let next = cycle(s.input.layout_preset, d);
            s.input.apply_layout_preset(next);
            Some(RowEffect::InputChanged)
        },
        reset: Some(|s| {
            s.input.apply_layout_preset(ControlLayoutPreset::default());
            RowEffect::InputChanged
        }),
    },
    slider_row!(
        "Controller & Layout",
        "Analog Deadzone",
        "Minimum controller stick deflection needed to trigger directional actions (5-60%).",
        input.deadzone_pct: InputSettings, 5, 60, 5, "{}%" => RowEffect::InputChanged
    ),
];

fn static_rows(tab: OptionsTab) -> &'static [RowSpec] {
    match tab {
        OptionsTab::Graphics => GRAPHICS_ROWS,
        OptionsTab::Audio => AUDIO_ROWS,
        OptionsTab::Gameplay => GAMEPLAY_ROWS,
        OptionsTab::Controls => CONTROLS_HEADER_ROWS,
    }
}

pub(crate) fn rows_for_tab(
    settings: &PlayerSettings,
    tab: OptionsTab,
    monitor_count: u8,
) -> Vec<OptionRow> {
    let mut rows: Vec<OptionRow> = static_rows(tab)
        .iter()
        .map(|spec| OptionRow {
            section: spec.section,
            label: spec.label.into(),
            value: (spec.value)(settings, monitor_count),
            description: spec.description,
            is_default: (spec.is_default)(settings),
            control: (spec.control)(settings, monitor_count),
        })
        .collect();
    if tab == OptionsTab::Controls {
        let preset_defaults = action_bindings_for_preset(settings.input.layout_preset);
        for &action in KNOWN_INPUT_ACTIONS {
            let primary = format_binding_slot(settings, action, BindingSlot::Primary);
            let secondary = format_binding_slot(settings, action, BindingSlot::Secondary);
            rows.push(OptionRow {
                section: "Action Bindings",
                label: action_display_name(action).into(),
                value: format!("1: {primary}  |  2: {secondary}"),
                description: action_description(action),
                is_default: settings.input.bindings.get(action) == preset_defaults.get(action),
                control: RowControl::Binding { action },
            });
        }
        rows.push(OptionRow {
            section: "Reset",
            label: "Reset Controls to Defaults".into(),
            value: "[Enter]".into(),
            description: "Restore default glyph mode, layout preset, deadzone, and all action bindings.",
            is_default: settings.input == InputSettings::default(),
            control: RowControl::ActionTrigger,
        });
    }
    rows
}

pub(crate) fn sections_for_tab(rows: &[OptionRow]) -> Vec<OptionSection> {
    let mut sections: Vec<OptionSection> = Vec::new();
    for (idx, row) in rows.iter().enumerate() {
        if let Some(last) = sections.last_mut()
            && last.title == row.section
        {
            last.row_count += 1;
        } else {
            sections.push(OptionSection {
                title: row.section,
                start_row: idx,
                row_count: 1,
            });
        }
    }
    sections
}

/// Applies a step (`delta` in `{-1, 1}`) or confirm (`delta == 0`) on `(tab, row)`.
pub(crate) fn activate_row(
    settings: &mut PlayerSettings,
    tab: OptionsTab,
    row: usize,
    delta: i32,
    monitor_count: u8,
) -> Option<RowEffect> {
    let normalized = if delta == 0 { 0 } else { delta.signum() };
    if let Some(spec) = static_rows(tab).get(row) {
        let step_dir = if normalized == 0 { 1 } else { normalized };
        return (spec.activate)(
            settings,
            if matches!(
                (spec.control)(settings, monitor_count),
                RowControl::ActionTrigger
            ) {
                normalized
            } else {
                step_dir
            },
            monitor_count,
        );
    }
    if tab != OptionsTab::Controls {
        return None;
    }
    let action_idx = row - CONTROLS_HEADER_ROWS.len();
    if let Some(&action) = KNOWN_INPUT_ACTIONS.get(action_idx) {
        return (delta == 0).then(|| RowEffect::StartRebind {
            action: action.to_owned(),
            slot: BindingSlot::Primary,
        });
    }
    if action_idx == KNOWN_INPUT_ACTIONS.len() && delta == 0 {
        settings.input = InputSettings::default();
        return Some(RowEffect::InputChanged);
    }
    None
}

/// Initiates key/gamepad capture for either Primary or Secondary slot on a Controls binding row.
pub(crate) fn start_rebind(tab: OptionsTab, row: usize, slot: BindingSlot) -> Option<RowEffect> {
    if tab != OptionsTab::Controls || row < CONTROLS_HEADER_ROWS.len() {
        return None;
    }
    let action_idx = row - CONTROLS_HEADER_ROWS.len();
    KNOWN_INPUT_ACTIONS
        .get(action_idx)
        .map(|&action| RowEffect::StartRebind {
            action: action.to_owned(),
            slot,
        })
}

/// Resets one setting (or one action binding to its active layout preset) to defaults.
pub(crate) fn reset_one(
    settings: &mut PlayerSettings,
    tab: OptionsTab,
    row: usize,
) -> Option<RowEffect> {
    if let Some(spec) = static_rows(tab).get(row) {
        return spec.reset.map(|reset_fn| reset_fn(settings));
    }
    if tab != OptionsTab::Controls {
        return None;
    }
    let action_idx = row - CONTROLS_HEADER_ROWS.len();
    let &action = KNOWN_INPUT_ACTIONS.get(action_idx)?;
    if let Some(default_binding) = action_bindings_for_preset(settings.input.layout_preset)
        .get(action)
        .cloned()
    {
        settings
            .input
            .bindings
            .insert(action.to_owned(), default_binding);
    }
    Some(RowEffect::InputChanged)
}

/// Resets every setting owned by `tab` back to defaults.
pub(crate) fn reset_tab(settings: &mut PlayerSettings, tab: OptionsTab) -> RowEffect {
    match tab {
        OptionsTab::Graphics => {
            settings.graphics = GraphicsSettings::default();
            RowEffect::WindowLayoutChanged
        }
        OptionsTab::Audio => {
            settings.audio = AudioSettings::default();
            RowEffect::AudioChanged
        }
        OptionsTab::Gameplay => {
            settings.gameplay = GameplaySettings::default();
            RowEffect::GameplayChanged
        }
        OptionsTab::Controls => {
            settings.input = InputSettings::default();
            RowEffect::InputChanged
        }
    }
}

#[cfg(test)]
#[path = "options_model_tests.rs"]
mod tests;
