//! Retail covers in presentation order. The clock moves at the start of
//! an unpaused step, before input and the resulting scene and map events.
//! Drawing reads this state, including a one-step poison flash.
//!
//! The client can add letterbox bars outside the retail surface and use
//! reduced flash colours. Neither changes this clock or the comparison.
mod overlays;

pub use overlays::DisplayOverlays;

use crate::transitions::{Transition, TransitionKind, after_palette_fade_in};
use psiv_core::{PresentationOp, SceneOp, WarpTrigger};
use psiv_runtime::{CramView, GameOverFrame, Runtime, RuntimeEvent};

/// Render-time visual style applied during composition without mutating
/// observed presentation state or advancing any clock.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PresentationStyle {
    /// Exact retail colours and flash opacity (matches `verification_neutral`).
    #[default]
    Retail,
    /// Accessibility `reduce_flashes` attenuation for bright CRAM screens,
    /// field poison flashes and cutscene red flashes.
    ReduceFlashes,
}

impl PresentationStyle {
    /// Verification captures use the retail colours regardless of player preferences.
    #[must_use]
    pub const fn for_host(reduce_flashes: bool, verification_neutral: bool) -> Self {
        if reduce_flashes && !verification_neutral {
            Self::ReduceFlashes
        } else {
            Self::Retail
        }
    }
}

/// Overlay colour for the one-tick field poison flash (`z = 1001`), in
/// normalized straight-alpha RGBA `[r, g, b, a]`.
#[must_use]
pub const fn poison_flash_color(style: PresentationStyle) -> [f32; 4] {
    match style {
        PresentationStyle::Retail => [1.0, 0.0, 0.0, 1.0],
        PresentationStyle::ReduceFlashes => [0.70, 0.14, 0.18, 0.35],
    }
}

/// Overlay colour for the cutscene dialogue red flash (`ZioEyesRed` /
/// `SabotageAlarmRedPalette`, `z = 550`), in normalized straight-alpha RGBA.
#[must_use]
pub const fn red_flash_color(style: PresentationStyle) -> [f32; 4] {
    match style {
        PresentationStyle::Retail => [0.8, 0.0, 0.0, 0.55],
        PresentationStyle::ReduceFlashes => [0.65, 0.10, 0.14, 0.24],
    }
}

/// Converts a cartridge CRAM transition RGB triple into the overlay colour in
/// normalized straight-alpha RGBA, attenuating bright flashes under
/// [`PresentationStyle::ReduceFlashes`].
#[must_use]
pub fn cram_transition_color(rgb: [u8; 3], style: PresentationStyle) -> [f32; 4] {
    let rf = f32::from(rgb[0]) / 255.0;
    let gf = f32::from(rgb[1]) / 255.0;
    let bf = f32::from(rgb[2]) / 255.0;
    if style == PresentationStyle::Retail {
        return [rf, gf, bf, 1.0];
    }
    let luma = 0.299 * rf + 0.587 * gf + 0.114 * bf;
    if luma > 0.60 {
        let scale = 0.45 / luma;
        [rf * scale, gf * scale, bf * scale, 0.62]
    } else {
        [rf, gf, bf, 1.0]
    }
}

/// Converts normalized straight-alpha RGBA floats into 8-bit straight-alpha
/// RGBA bytes using nearest-byte rounding.
#[must_use]
pub fn rgba_f32_to_u8(color: [f32; 4]) -> [u8; 4] {
    color.map(|channel| (channel * 255.0).round().clamp(0.0, 255.0) as u8)
}

/// Ordered game surfaces. Hosts draw the backdrop as their clear colour.
/// A scene picture can remain visible when the map and actors are blank.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContentPlane {
    Backdrop,
    Picture,
    Field,
    Stage,
    Windows,
}

impl ContentPlane {
    /// Drawing order shared by the live presenters and transition covers.
    #[must_use]
    pub const fn z_index(self) -> i32 {
        match self {
            Self::Backdrop => 0,
            Self::Picture => 1,
            Self::Field => 5,
            Self::Stage => 550,
            Self::Windows => 1000,
        }
    }
}

/// Position relative to the field, scene pictures and text windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoverPlane {
    Field,
    Scene,
    AboveWindows,
}

impl CoverPlane {
    /// A doorway darkens the lower planes, leaving the stage intact.
    #[must_use]
    pub const fn covers(self, surface: ContentPlane) -> bool {
        self.z_index() > surface.z_index()
    }

    /// Position among the picture (1), field (5), stage (550), window
    /// (1000) poison (1001) and display-off (1002) planes in either live host.
    #[must_use]
    pub const fn z_index(self) -> i32 {
        match self {
            Self::Field => 25,
            Self::Scene => 600,
            Self::AboveWindows => 1100,
        }
    }
}

impl TransitionKind {
    #[must_use]
    pub const fn plane(self) -> CoverPlane {
        match self {
            Self::Screen(_) | Self::Band(_) => CoverPlane::AboveWindows,
            Self::GameStart | Self::SceneFadeIn | Self::SceneFadeOut => CoverPlane::Scene,
            Self::Doorway | Self::SceneStart => CoverPlane::Field,
        }
    }
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldDisplay {
    transition: Option<Transition>,
    poison: bool,
}

impl FieldDisplay {
    #[must_use]
    pub fn transition(&self) -> Option<Transition> {
        self.transition
    }

    #[must_use]
    pub fn poison_flash(&self) -> bool {
        self.poison
    }

    pub(crate) fn begin_tick(&mut self) {
        self.poison = false;
        if self.transition.as_mut().is_some_and(Transition::tick) {
            self.transition = None;
        }
    }

    fn start(&mut self, kind: TransitionKind) {
        self.transition = Some(Transition::new(kind));
    }

    pub(crate) fn game_start(&mut self) {
        self.start(TransitionKind::GameStart);
    }

    /// The frame at the end of defeat returns to the front door.
    pub fn game_over(&mut self, fade: &GameOverFrame) {
        if fade.frames == 0 {
            self.start(TransitionKind::SceneFadeOut);
        } else if fade.title_restored {
            self.clear();
        }
    }

    pub fn clear(&mut self) {
        self.transition = None;
    }

    /// FieldRoutine_Cutscene (ps4.asm:120738-120758) has no fade of its
    /// own. On a live palette the scene's InitVRAMAndCRAM darkens CRAM.
    /// A panel scene on baked art needs the stand-in cover instead.
    pub fn scene_start(&mut self, event: u16, live: bool) {
        if event & 0x8000 != 0 && !live {
            self.start(TransitionKind::SceneStart);
        }
    }

    pub(crate) fn event(&mut self, live: bool, event: &RuntimeEvent) {
        match *event {
            RuntimeEvent::FieldPoisonFlash => self.poison = true,
            RuntimeEvent::MapChanged {
                trigger: WarpTrigger::MapChange,
                ..
            } => self.start(TransitionKind::Doorway),
            // MenuExit_Teleport fades the room being left. Its destination
            // reload then replaces the doorway that MapChanged started.
            RuntimeEvent::TeleportFadeOut => self.start(TransitionKind::SceneFadeOut),
            RuntimeEvent::Teleported { reload_frames } => {
                self.transition = Some(Transition::reload_fade_in(reload_frames))
            }
            RuntimeEvent::SceneStartedFromInteraction { event, .. } => {
                self.scene_start(event, live)
            }
            RuntimeEvent::ScenePresentation { ref op, .. } => self.scene(live, op),
            _ => {}
        }
    }

    fn scene(&mut self, live: bool, op: &SceneOp) {
        match *op {
            // Pal_FadeIn and PalFadeOut_ClrSpriteTbl step the runtime CRAM
            // when live. A reveal takes over even from a held black cover.
            SceneOp::FadeIn if live => self.clear(),
            SceneOp::FadeIn => self.start(TransitionKind::SceneFadeIn),
            SceneOp::FadeOut if !live => self.start(TransitionKind::SceneFadeOut),
            SceneOp::Presentation(PresentationOp::FieldReload { setup, fade }) if fade > 0 => {
                self.transition = Some(Transition::reload_fade_in(setup + fade));
            }
            SceneOp::Presentation(
                PresentationOp::VariablePaletteFade { fade_in: true, .. }
                | PresentationOp::TwoLinePaletteFade { fade_in: true, .. },
            ) => {
                self.transition = after_palette_fade_in(self.transition);
            }
            _ => {}
        }
    }

    /// After the event batch, entry bands yield to a uniform screen,
    /// then the loaded stage draws its own stepped palette.
    pub fn battle_entry(&mut self, runtime: &Runtime) -> Option<psiv_runtime::BattleLoadView> {
        let stage = runtime.battle_load_view();
        if stage.is_some() {
            self.clear();
        } else if let Some(word) = runtime.battle_entry_screen() {
            self.start(TransitionKind::Screen(word));
        } else if let Some(band) = runtime.event_battle_entry_band() {
            self.start(TransitionKind::Band(band));
        }
        stage
    }
}

/// The colour the whole screen is while the display is off, or `None` while
/// it is on. Off a palette that is not live the fades are the shell's covers
/// (`transitions.rs`), which stand in for the dark frames too, so nothing is
/// drawn here.
#[must_use]
pub fn display_off_colour(view: &CramView) -> Option<[u8; 3]> {
    let word = view.shown_backdrop().filter(|_| view.live)?;
    Some(psiv_data::color::cram_rgb(word))
}

#[cfg(test)]
mod tests {
    use super::{ContentPlane as Plane, CoverPlane as Cover, DisplayOverlays, display_off_colour};
    use psiv_runtime::CramView;

    #[test]
    fn cover_targets_and_host_positions_follow_the_compositor() {
        let planes = [
            Plane::Backdrop,
            Plane::Picture,
            Plane::Field,
            Plane::Stage,
            Plane::Windows,
        ];
        assert_eq!(planes.map(Plane::z_index), [0, 1, 5, 550, 1000]);
        for (cover, z, targets) in [
            (Cover::Field, 25, [true, true, true, false, false]),
            (Cover::Scene, 600, [true, true, true, true, false]),
            (Cover::AboveWindows, 1100, [true; 5]),
        ] {
            assert_eq!(cover.z_index(), z);
            assert_eq!(planes.map(|plane| cover.covers(plane)), targets);
        }
        let fills = [DisplayOverlays::POISON_Z, DisplayOverlays::DISPLAY_OFF_Z];
        assert_eq!(fills, [1001, 1002]);
    }

    fn view(display: bool, live: bool, backdrop: u16) -> CramView {
        let mut view = CramView {
            display,
            live,
            ..CramView::default()
        };
        view.words[0] = backdrop;
        // A lit line the screen must not show while the display is off.
        view.words[33] = 0x0EEE;
        view
    }

    /// Off: the backdrop's colour, whatever the other words hold. On, or off
    /// a palette that is not live: nothing.
    #[test]
    fn the_display_off_rect_is_the_backdrop_alone() {
        assert_eq!(display_off_colour(&view(false, true, 0)), Some([0, 0, 0]));
        assert_eq!(
            display_off_colour(&view(false, true, 0x000E)),
            Some(psiv_data::color::cram_rgb(0x000E))
        );
        assert_ne!(psiv_data::color::cram_rgb(0x000E), [0, 0, 0]);
        assert_eq!(display_off_colour(&view(false, false, 0x000E)), None);
        assert_eq!(display_off_colour(&view(true, true, 0)), None);
        assert_eq!(display_off_colour(&view(true, false, 0x000E)), None);
    }
}

#[cfg(test)]
mod timing {
    use super::*;
    use crate::transitions::Transition;
    use crate::{Coverage, Frame, Rect};

    #[test]
    fn only_a_solid_cover_can_close_an_unknown_pixel() {
        let mut frame = Frame::new();
        frame.put(19, 22, [24, 92, 125]);
        let mut fade = Transition::new(TransitionKind::Doorway);
        assert!(fade.visual().is_none());
        fade.tick();
        fade.visual().unwrap().draw(&mut frame);
        assert_eq!(frame.pixel(19, 22), Some([21, 79, 107]));
        let rect = Rect::new(19, 22, 2, 1);
        assert_eq!(
            frame.covered(rect),
            Err(Coverage::Uncovered { x: 20, y: 22 })
        );
        for _ in 1..13 {
            fade.tick();
        }
        fade.visual().unwrap().draw(&mut frame);
        frame.covered(rect).unwrap();
        assert_eq!(frame.pixel(19, 22), Some([0; 3]));
    }

    #[test]
    fn live_fades_and_restored_titles_release_the_old_cover() {
        let mut display = FieldDisplay::default();
        display.scene_start(0x8001, true);
        display.scene_start(1, false);
        assert_eq!(display.transition(), None);
        display.scene_start(0x8001, false);
        assert_eq!(
            display.transition().unwrap().kind(),
            TransitionKind::SceneStart
        );
        display.scene(true, &SceneOp::FadeIn);
        display.scene(true, &SceneOp::FadeOut);
        assert_eq!(display.transition(), None);
        display.scene(false, &SceneOp::FadeIn);
        assert_eq!(
            display.transition().unwrap().kind(),
            TransitionKind::SceneFadeIn
        );
        display.game_over(&GameOverFrame {
            frames: 0,
            title_restored: false,
        });
        assert_eq!(
            display.transition().unwrap().kind(),
            TransitionKind::SceneFadeOut
        );
        display.begin_tick();
        let previous = display.transition();
        display.game_over(&GameOverFrame {
            frames: 1,
            title_restored: false,
        });
        assert_eq!(display.transition(), previous);
        display.game_over(&GameOverFrame {
            frames: 14,
            title_restored: true,
        });
        assert!(display.transition().is_none());
    }
}
