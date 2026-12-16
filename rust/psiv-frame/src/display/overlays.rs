//! The two surface fills between windows and battle entry. Hosts attach
//! their own colour primitives to these layers. Neither advances the clock.

use super::{
    ContentPlane, CoverPlane, FieldDisplay, PresentationStyle, display_off_colour,
    poison_flash_color,
};
use crate::presenter::PresentationState;
use crate::transitions::TransitionVisual;
use psiv_runtime::{CramView, Session};

/// A frame's field flash and the VDP register 1 blanking colour. An opaque
/// blank must cover the flash even if the flash node was created later.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DisplayOverlays {
    pub poison_flash: Option<[f32; 4]>,
    pub display_off: Option<[u8; 3]>,
}

impl DisplayOverlays {
    /// Keep a strict order on both integer and floating-point hosts.
    pub const POISON_Z: i32 = 1001;
    pub const DISPLAY_OFF_Z: i32 = 1002;

    pub(crate) fn field(display: FieldDisplay, cram: &CramView, style: PresentationStyle) -> Self {
        Self {
            poison_flash: display.poison_flash().then(|| poison_flash_color(style)),
            display_off: display_off_colour(cram),
        }
    }

    /// The closing tick still belongs to the battle. Only the subsequent
    /// defeat hold can expose the field's disabled display over its fade.
    pub(crate) fn defeat_hold(fade_frame: u16, cram: &CramView) -> Self {
        Self {
            poison_flash: None,
            display_off: (fade_frame > 0).then(|| display_off_colour(cram)).flatten(),
        }
    }

    /// Back to front, in straight-alpha sRGB. Hosts reuse the same two
    /// primitives, hiding an absent layer even on title or battle entry.
    #[must_use]
    pub fn layers(self) -> [(i32, Option<[f32; 4]>); 2] {
        let blank = self.display_off.map(|rgb| {
            let [r, g, b] = rgb.map(|channel| f32::from(channel) / 255.0);
            [r, g, b, 1.0]
        });
        [
            (Self::POISON_Z, self.poison_flash),
            (Self::DISPLAY_OFF_Z, blank),
        ]
    }
}

impl PresentationState {
    /// The cover to present after the current step. Title owns its entire
    /// surface, including during a return from a field with a pending fade.
    /// The diagnostic clock stays available through `FieldDisplay`.
    #[must_use]
    pub fn visible_transition(&self, session: &Session) -> Option<(CoverPlane, TransitionVisual)> {
        if session.title().is_some() {
            return None;
        }
        let transition = self.display().transition()?;
        let plane = transition.kind().plane();
        if self.battle_active() && !plane.covers(ContentPlane::Stage) {
            return None;
        }
        let visual = transition.visual()?;
        (visual.level != 0).then_some((plane, visual))
    }

    /// Read the observed frame, including the battle-to-defeat boundary.
    /// The stage driver by itself describes the *next* tick at that edge.
    #[must_use]
    pub fn display_overlays(&self, session: &Session, style: PresentationStyle) -> DisplayOverlays {
        if session.title().is_some() {
            return DisplayOverlays::default();
        }
        let cram = session.runtime().cram();
        if self.battle_active() {
            return session
                .battle_game_over()
                .filter(|_| self.stage().holding_game_over())
                .map_or_else(DisplayOverlays::default, |(_, frame)| {
                    DisplayOverlays::defeat_hold(frame, cram)
                });
        }
        DisplayOverlays::field(self.display(), cram, style)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dark_cram() -> CramView {
        let mut cram = CramView {
            display: false,
            live: true,
            ..Default::default()
        };
        cram.words[0] = 0x0246;
        cram
    }

    #[test]
    fn disabled_display_covers_even_a_simultaneous_flash_below_entry_bands() {
        let mut display = FieldDisplay {
            poison: true,
            ..Default::default()
        };
        let mut cram = dark_cram();
        for style in [PresentationStyle::Retail, PresentationStyle::ReduceFlashes] {
            let overlays = DisplayOverlays::field(display, &cram, style);
            let [(poison_z, poison), (off_z, off)] = overlays.layers();
            assert!(1000 < poison_z && poison_z < off_z && off_z < 1100);
            assert_eq!(poison, Some(poison_flash_color(style)));
            assert_eq!(overlays.display_off, Some([98, 68, 32]));
            assert_eq!(off, Some([98.0 / 255.0, 68.0 / 255.0, 32.0 / 255.0, 1.0]));
        }

        let style = PresentationStyle::Retail;
        cram.display = true;
        let flash = DisplayOverlays::field(display, &cram, style);
        assert_eq!(flash.layers()[0].1, Some([1.0, 0.0, 0.0, 1.0]));
        assert_eq!(flash.display_off, None);
        display.begin_tick();
        assert_eq!(
            DisplayOverlays::field(display, &cram, style),
            DisplayOverlays::default()
        );
        cram.display = false;
        cram.live = false;
        assert_eq!(
            DisplayOverlays::field(display, &cram, style),
            DisplayOverlays::default()
        );
    }

    #[test]
    fn defeat_uses_the_observed_frame_instead_of_the_next_driver() {
        let cram = dark_cram();
        assert_eq!(
            DisplayOverlays::defeat_hold(0, &cram),
            DisplayOverlays::default()
        );
        for frame in [1, 13] {
            let hold = DisplayOverlays::defeat_hold(frame, &cram);
            assert_eq!(hold.poison_flash, None);
            assert_eq!(hold.display_off, Some([98, 68, 32]));
        }
    }
}
