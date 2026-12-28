//! Runtime support for scene-owned event battles.
//!
//! Boss formations are a separate pack table, but they use the same engine
//! record conversion and the same presentation timeline as random encounters.
//! This module keeps the scene-specific lifecycle out of the already crowded
//! field/runtime shell.

use std::collections::BTreeMap;

use psiv_core::SceneInput;
use psiv_core::battle::{BattleEvent, FormationRecord, Outcome};
use psiv_data::BattleFiles;

use crate::encounters::formation_record;
use crate::{BattleTimeline, BridgeError, Runtime, RuntimeEvent};

/// Converts the pack's boss table using the normal formation-record path.
pub(crate) fn boss_formation_records(
    files: &BattleFiles,
) -> Result<BTreeMap<u16, FormationRecord>, BridgeError> {
    let mut records = BTreeMap::new();
    for formation in &files.formations.boss_formations {
        let index = formation.event_battle_index.ok_or_else(|| {
            BridgeError::Rejected("boss formation without event battle index".into())
        })?;
        let record = formation_record(formation)?;
        if records.insert(index, record).is_some() {
            return Err(BridgeError::Rejected(format!(
                "duplicate boss event battle index {index}"
            )));
        }
    }
    Ok(records)
}

impl Runtime {
    /// Starts a boss formation requested by a running scene.
    pub(crate) fn start_boss_battle(&mut self, index: u16) -> Result<BattleTimeline, BridgeError> {
        let start = crate::session::BattleStart::EventBattle(index);
        let party = self.battle_party();
        let start_budget = if self.mod_runtime.is_active() {
            let set = self
                .battles
                .as_ref()
                .ok_or_else(|| BridgeError::Rejected("battles not enabled".into()))?;
            let record = set
                .formation_for(start)
                .ok_or_else(|| BridgeError::Rejected(format!("unknown battle {start:?}")))?;
            if party.is_empty() {
                return Err(BridgeError::Rejected(
                    "battle requested with an empty party".into(),
                ));
            }
            let Some(remaining) = self.mod_runtime.on_battle_start_pre(
                index,
                record.enemies.len(),
                party.len(),
                true,
                &mut self.game,
            ) else {
                // Abort the blocked boss scene cleanly and restore the clean
                // saved field palette (reversing any event-battle entry
                // brightening) so post-victory scene instructions never run.
                self.prepared_battle = None;
                self.scene_battle = None;
                self.scene_input = SceneInput::None;
                let saved = *self.effects.cram.saved();
                self.effects.cram.write_slice(0, &saved);
                self.clear_scene_state();
                return Err(BridgeError::Rejected("battle cancelled by mod hook".into()));
            };
            Some(remaining)
        } else {
            None
        };
        let prepared = self.take_battle_load(start, party)?;
        let mut rng2 = crate::select_battle_rolls(
            self.battle_rng_mode,
            &mut self.rng,
            self.frames,
            &mut self.fair_rng,
            &mut self.seeded_rng,
            false,
        );
        let (battle, events) = prepared.roll(&mut rng2);
        // `GameMode_LoadBattle`'s `VDP_EnableDisplay` (`ps4.asm:10062`).
        self.effects.cram.enable_display();
        let enemy_count = battle.roster().side(psiv_core::battle::Side::Enemy).count();
        let party_count = battle.roster().side(psiv_core::battle::Side::Party).count();
        self.battle = Some(battle);
        self.scene_battle = Some(index);
        if let Some(remaining) = start_budget {
            self.mod_runtime.on_battle_start_post(
                index,
                enemy_count,
                party_count,
                true,
                remaining,
                &mut self.game,
            );
        }
        Ok(BattleTimeline {
            events,
            sounds: Vec::new(),
            animations: Vec::new(),
        })
    }

    /// Starts the event battle a scene asked for, once its entry has run: the
    /// battle and its timeline, or the failure, after which a malformed-pack
    /// failure resumes the scene as escaped while a mod-cancelled battle leaves
    /// the aborted boss scene cleared so post-victory ops never execute.
    pub(crate) fn start_requested_battle(&mut self, index: u16) -> RuntimeEvent {
        match self.start_boss_battle(index) {
            Ok(initial) => RuntimeEvent::SceneBattleStarted {
                index,
                events: initial.events,
                sounds: initial.sounds,
                animations: initial.animations,
            },
            Err(error) => {
                if self.scene.is_some() {
                    self.scene_input = SceneInput::BattleFinished {
                        outcome: Outcome::Escaped,
                    };
                }
                RuntimeEvent::SceneBattleFailed {
                    index,
                    error: error.to_string(),
                }
            }
        }
    }

    /// Finishes either kind of battle and, for a scene battle, returns the
    /// scene's completion edge to the interpreter (or aborts the boss scene
    /// cleanly when a `battle.victory` hook cancelled the victory).
    pub(crate) fn finish_battle_for_outcome(
        &mut self,
        outcome: Outcome,
        reward_each: u16,
    ) -> Vec<BattleEvent> {
        let (levels, victory_cancelled) = self.finish_battle_absorbing_inner(reward_each);
        if outcome == Outcome::Defeat {
            // Battle_DefeatedMsg returns to Game_Mode_Index zero. Keep the
            // defeated roster until the title creates/loads a fresh runtime;
            // no revive, reward, map reload or post-boss scene can run here.
            self.end_game();
        } else if self.scene_battle.take().is_some() {
            if outcome == Outcome::Victory && victory_cancelled {
                // `SceneRunner` unblocks `Blocked::Battle` on ANY `BattleFinished`
                // outcome and executes the post-victory continuation; abort the
                // active scene cleanly instead so victory ops never run.
                self.scene_input = SceneInput::None;
                self.clear_scene_state();
            } else {
                self.scene_input = SceneInput::BattleFinished { outcome };
            }
        }
        levels
    }
}
