//! The debug selectors' battle fixtures.
//!
//! `PSIV_DEBUG_BATTLE=0x88` draws tape 07's command-idle receipt and `0x89`
//! plays the newly-exact Worker Pod probe. Both are fixtures the shell owns:
//! the first has no runtime battle behind it at all, and the second runs a real
//! battle whose opening timeline the probe replaces. Split out of
//! `battle/mod.rs` with the S3 node so each file stays reviewable.

use crate::debug_config::{self, DebugVar};
use godot::prelude::*;

use super::{Field, art};
use psiv_frame::battle::setup::{BattleSetup, ORACLE_ENEMY_PHASE_TICKS, command_idle_fixture};
use psiv_runtime::BattleStart;

impl Field {
    /// Presents the command-idle oracle fixture used by the visual loop.
    /// `PSIV_DEBUG_BATTLE=0x88` is intentionally a capture selector, not a
    /// raw formation id: the retail frame is tape 07's post-opening party
    /// (Chaz/Alys/Hahn) against two Zoran Bults on the Academy Basement art.
    /// The RAM receipt has no live animation event at the settled shot.
    /// No runtime battle is started, so this path cannot mutate game state:
    /// the fixture hands the node a static view.
    pub(crate) fn start_oracle_debug_battle(&mut self) {
        let (setup, view) = command_idle_fixture(self.runtime());
        self.begin_battle_presentation(setup, "oracle tape-07 command idle receipt");
        self.set_battle_view(view);
    }

    /// Presents real formation `$0F7` with the newly exact Worker Pod attack
    /// injected as an ordered probe.  The formation and enemy placement come
    /// from the pack; only the command result is deterministic debug tape.
    ///
    /// The probe runs through the session's debug seam, so the beats are the
    /// battle mode's own; `BattleTimeline::debug_newly_exact_probe` supplies
    /// the events in place of the round the engine would have resolved.
    pub(crate) fn start_newly_exact_debug_battle(&mut self) {
        const FORMATION: u16 = 0x00F7;
        let setup = {
            let Some(files) = self.battle_files.as_ref() else {
                godot_error!("newly-exact debug battle needs battle files");
                return;
            };
            let Some(runtime) = self.runtime() else {
                godot_error!("newly-exact debug battle needs a runtime");
                return;
            };
            let Some(mut setup) = art::loaded(BattleSetup::from_start(
                files,
                runtime,
                BattleStart::Encounter(FORMATION),
            )) else {
                return;
            };
            // Keep the live proof on the already verified Academy battle
            // background. The enemy identities and positions still come from
            // formation $0F7; this only avoids making the screenshot depend on
            // the current field map's random-battle background binding.
            setup.map_id = 0x17;
            setup.background = runtime.battle_background_on(Some(0), 0x17);
            setup
        };
        let enemy_specs: Vec<_> = setup
            .enemies
            .iter()
            .map(|enemy| (enemy.fighter_id, enemy.enemy_id))
            .collect();
        let timeline = psiv_runtime::BattleTimeline::debug_newly_exact_probe(&enemy_specs);
        if timeline.animations.is_empty() {
            godot_error!("formation {FORMATION:#05x} has no newly-exact debug member");
            return;
        }
        let Some(frame) = self
            .session
            .as_mut()
            .map(|session| session.debug_battle_probe(FORMATION, timeline))
        else {
            return;
        };
        if let Some(fault) = &frame.fault {
            godot_error!("{fault}");
        }
        let Some(view) = frame.view else {
            return;
        };
        self.begin_battle_presentation(
            setup,
            "formation 0x0f7 newly-exact Worker Pod attack probe",
        );
        self.set_battle_view(view);
    }

    /// Presents tape 07's first battle (formation `$8A`) with the command
    /// window `spec` names open: `PSIV_DEBUG_BATTLE_WINDOW`, the certified
    /// pairs' clone side. The session builds the battle and the window
    /// (`Session::debug_battle_window`); this only picks the art for it, on the
    /// same Academy Basement binding and overlay phase as the command-idle
    /// fixture, so every pair against tape 07 shares one enemy clock.
    ///
    /// `PSIV_DEBUG_BATTLE_FORMATION` (hex, default `$8A`) and
    /// `PSIV_DEBUG_BATTLE_MAP` (hex field map id, default the Academy
    /// Basement binding) choose another formation and its background, for the
    /// pairs that need one (the Zol slugs' Passageway).
    pub(crate) fn start_window_debug_battle(&mut self, spec: &str) {
        let formation = debug_config::hex_u16(DebugVar::BattleFormation).unwrap_or(0x008A);
        let map = debug_config::hex_u16(DebugVar::BattleMap);
        let Some(frame) = self
            .session
            .as_mut()
            .map(|session| session.debug_battle_window(formation, spec))
        else {
            return;
        };
        if let Some(fault) = &frame.fault {
            godot_error!("{fault}");
        }
        let Some(view) = frame.view else {
            return;
        };
        let setup = {
            let (Some(files), Some(runtime)) = (self.battle_files.as_ref(), self.runtime()) else {
                godot_error!("battle window fixture needs battle files and a runtime");
                return;
            };
            let Some(mut setup) = art::loaded(BattleSetup::from_start(
                files,
                runtime,
                BattleStart::Encounter(formation),
            )) else {
                return;
            };
            let (event, map) = map.map_or((Some(0), 0x17), |map| (None, map));
            setup.map_id = map;
            setup.background = runtime.battle_background_on(event, map);
            setup.enemy_animation_phase_ticks = debug_config::value(DebugVar::BattlePhase)
                .and_then(|value| value.trim().parse().ok())
                .unwrap_or(ORACLE_ENEMY_PHASE_TICKS);
            setup
        };
        self.begin_battle_presentation(setup, "tape-07 battle with a command window open");
        self.set_battle_view(view);
    }
}
