//! Arming and running the pack's battles: the battle set, the seated roster,
//! and the start, round and absorb seams the shell drives.

use psiv_core::CharId;
use psiv_core::battle::{Battle, BattleEvent, Priority, RoundOrders};

use crate::boss_battles;
use crate::camp;
use crate::encounters;
use crate::loot;
use crate::{BattleSet, BridgeError, EncounterClock, EncounterTable, Runtime, battle_data};

impl Runtime {
    /// Converts the pack's battle files and arms random encounters.
    ///
    /// # Errors
    /// [`BridgeError::Rejected`] when a record does not fit the engine.
    pub(crate) fn enable_battles(
        &mut self,
        files: &psiv_data::BattleFiles,
    ) -> Result<(), BridgeError> {
        let data = battle_data(files)?;
        // Seat all eleven characters, exactly as InitializeCharStats does
        // whether or not they are in the party. The roster refuses a second
        // constructor path by design, so this goes through the same
        // PartyMember::seat every battle uses.
        for character in &files.characters.characters {
            let id = CharId(character.character_id);
            if self.game.roster().get(id).is_some() {
                continue;
            }
            let record = encounters::character_record(character, &files.enemies.properties)?;
            let member = psiv_core::battle::PartyMember::seat(&record, &data)
                .map_err(|e| BridgeError::Rejected(e.to_string()))?;
            self.game
                .roster_mut()
                .seat(id, member.stats)
                .map_err(|e| BridgeError::Rejected(e.to_string()))?;
        }
        self.battles = Some(BattleSet {
            data: std::sync::Arc::new(data),
            table: EncounterTable::from_files(files)?,
            clock: EncounterClock::new(),
            camp: camp::catalog(files),
            loot: loot::catalog(files),
            boss_formations: boss_battles::boss_formation_records(files)?,
            enemy_animations: files
                .enemy_animations
                .animations
                .iter()
                .map(|animation| (animation.enemy_id, animation.clone()))
                .collect(),
        });
        Ok(())
    }

    /// The current party as battle members, drawn from the roster — the
    /// records battles read and write in place, per the cartridge's own
    /// model. Empty if battles are not enabled or the roster is unseated.
    #[must_use]
    pub fn battle_party(&self) -> Vec<psiv_core::battle::PartyMember> {
        let Some(set) = self.battles.as_ref() else {
            return Vec::new();
        };
        if let Some(index) = self.vehicle_index()
            && let Some(record) = self.game.vehicles().get(index.saturating_sub(1) as usize)
            && let Some(member) = psiv_core::battle_member(index, *record)
        {
            return vec![member];
        }
        self.game
            .party_members()
            .into_iter()
            .filter_map(|id| {
                let stats = self.game.roster().get(id)?.clone();
                Some(psiv_core::battle::PartyMember {
                    character: id.0,
                    name: set
                        .character_name(id.0)
                        .map(str::to_owned)
                        .unwrap_or_default(),
                    stats,
                })
            })
            .collect()
    }

    /// The battle in progress, read-only: a campaign policy rolls a copy of it
    /// forward with the engine's own rounds (`psiv-campaign`'s
    /// `policy_escape.rs`). Nothing reached through it changes the session.
    #[must_use]
    pub fn battle(&self) -> Option<&Battle> {
        self.battle.as_ref()
    }

    /// Live combatants for command selection; includes current HP, TP and status.
    #[must_use]
    pub fn battle_roster(&self) -> Option<&psiv_core::battle::Roster> {
        self.battle.as_ref().map(Battle::roster)
    }

    /// The next round's one-shot priority, for the Session's command gate.
    #[must_use]
    pub(crate) fn battle_pending_priority(&self) -> Option<Priority> {
        self.battle.as_ref().map(Battle::pending_priority)
    }

    /// Cartridge technique definitions for presentation of names and costs.
    pub fn battle_techniques(&self) -> impl Iterator<Item = &psiv_core::battle::Technique> {
        self.battles.iter().flat_map(|set| set.data.techniques())
    }

    /// Character skill names, targeting rules and availability for the menu.
    pub fn battle_skills(&self) -> impl Iterator<Item = &psiv_core::battle::Skill> {
        self.battles.iter().flat_map(|set| set.data.skills())
    }

    /// The cartridge's display name for an enemy record, which is what the
    /// battle narration and the enemy-name window print.
    ///
    /// The shell's art setup used to carry this name; the battle mode needs it
    /// for every line it composes, so it reads the same record the engine's
    /// `EnemyRecord::name` was built from (`encounters::battle_data`).
    #[must_use]
    pub fn battle_enemy_name(&self, enemy_id: u16) -> Option<&str> {
        let set = self.battles.as_ref()?;
        set.data
            .enemy(enemy_id)
            .ok()
            .map(|record| record.name.as_str())
    }

    /// Fighters with an actual weapon in either hand. Shields do not qualify.
    #[must_use]
    pub fn battle_armed_fighters(&self) -> Vec<psiv_core::battle::FighterId> {
        let Some(set) = self.battles.as_ref() else {
            return Vec::new();
        };
        self.battle_roster()
            .into_iter()
            .flat_map(|roster| roster.side(psiv_core::battle::Side::Party))
            .filter(|fighter| {
                psiv_core::battle::weapon_reach(&fighter.stats, &set.data)
                    .ok()
                    .flatten()
                    .is_some()
            })
            .map(|fighter| fighter.id)
            .collect()
    }

    /// Ends a battle by absorbing the party records back into the roster and
    /// running both award passes — the full cartridge epilogue. The caller
    /// passes the per-member award (the split the battle computed).
    #[cfg(test)]
    pub(crate) fn finish_battle_absorbing(&mut self, each: u16) -> Vec<BattleEvent> {
        self.finish_battle_absorbing_inner(each).0
    }

    /// Shared epilogue returning `(timeline, victory_cancelled)`.
    pub(crate) fn finish_battle_absorbing_inner(&mut self, each: u16) -> (Vec<BattleEvent>, bool) {
        let mut timeline = Vec::new();
        let mut victory_cancelled = false;
        if let Some(battle) = self.battle.take() {
            self.battle_field_refresh_pending = true;
            let is_victory = battle.outcome() == Some(psiv_core::battle::Outcome::Victory);
            let total_exp = battle.pools().experience;
            let base_meseta = battle.pools().meseta;
            let effective_meseta = battle.effective_meseta();
            let is_vehicle = battle.is_vehicle();
            let living_count = u16::try_from(
                battle
                    .roster()
                    .living(psiv_core::battle::Side::Party)
                    .count(),
            )
            .unwrap_or(u16::MAX);
            let vh = battle.victory_hooks();
            // Battle_VictoryMessage ($30E6): the displayed pool must reach
            // Current_Money once, including vehicle battles. Escaping after
            // killing an enemy does not pay its accumulated pool.
            if is_victory {
                if vh.checked {
                    victory_cancelled = vh.cancelled;
                } else if self.mod_runtime.is_active() {
                    victory_cancelled = self.mod_runtime.on_battle_victory_pre(
                        total_exp,
                        living_count,
                        base_meseta,
                        is_vehicle,
                        &mut self.game,
                    );
                }
                if !victory_cancelled {
                    self.game.add_money(u32::from(effective_meseta));
                    self.game.set_money(self.game.money().min(9_999_999));
                    // Battle_CheckItemDrop ($3158, ps4.asm:4831): runs after
                    // victory meseta and before Battle_ResultsMessage level-ups.
                    let mut rng2 = crate::select_battle_rolls(
                        self.battle_rng_mode,
                        &mut self.rng,
                        self.frames,
                        &mut self.fair_rng,
                        &mut self.seeded_rng,
                        false,
                    );
                    if let Some(item) = psiv_core::battle::roll_item_drop(
                        battle.drop_item(),
                        battle.drop_rate(),
                        &mut rng2,
                    ) {
                        let name = self
                            .battles
                            .as_ref()
                            .and_then(|set| set.loot.get(&item))
                            .map(|entry| entry.name.clone())
                            .unwrap_or_else(|| format!("ITEM #{item}"));
                        let collected = self.game.inventory_mut().add(item).is_ok();
                        if !collected {
                            self.queue_battle_drop_loot(item, name.clone());
                        }
                        timeline.push(BattleEvent::ItemDropped {
                            item,
                            name,
                            collected,
                        });
                    }
                }
            }
            if is_vehicle {
                // `Vehicle_Index` 0 is on foot: no saved record is the
                // machine's, so nothing is written back.
                let slot = self
                    .vehicle_index()
                    .and_then(|index| usize::from(index).checked_sub(1));
                if let Some(member) = battle.into_party().into_iter().next()
                    && let Some(record) =
                        slot.and_then(|slot| self.game.vehicles_mut().get_mut(slot))
                {
                    // Retail's battle end copies only the skill uses back
                    // (`Vehicle_Stats+$6A` to `Saved_Vehicle_Stats+6`,
                    // `ps4.asm:6372-6389`); the saved HP is never written, and
                    // the next battle starts at static HP (`loc_77AE`).
                    record.current_skill_uses = member.stats.curr_skill_uses;
                }
            } else {
                // The cartridge's results order, load-bearing: absorb the
                // records whole, pay both award passes, then level everyone the
                // pay reached — levelling first levels nobody, and levelling
                // battle's copies levels stale numbers.
                let party = battle.into_party();
                self.game.roster_mut().absorb(&party);
                if !victory_cancelled {
                    let (paid_party, paid_absent) = self.game.award_experience(each);
                    if let Some(set) = self.battles.as_ref() {
                        for id in &paid_party {
                            let Some(stats) = self.game.roster_mut().get_mut(*id) else {
                                continue;
                            };
                            let techniques = stats.techniques;
                            let skills = stats.skills;
                            if let Ok(Some(event)) =
                                psiv_core::battle::level_up(id.0, stats, &set.data)
                            {
                                timeline.push(event);
                                for (before, &now) in techniques.iter().zip(&stats.techniques) {
                                    if *before != now
                                        && now != 0
                                        && let Some(ability) = set.data.technique(now)
                                    {
                                        timeline.push(BattleEvent::LearnedAbility {
                                            character: id.0,
                                            name: ability.name.clone(),
                                        });
                                    }
                                }
                                for (before, &now) in skills.iter().zip(&stats.skills) {
                                    if *before != now
                                        && now != 0
                                        && let Some(ability) = set.data.skill(now)
                                    {
                                        timeline.push(BattleEvent::LearnedAbility {
                                            character: id.0,
                                            name: ability.name.clone(),
                                        });
                                    }
                                }
                            }
                        }
                        // The benched roster levels silently and replenishes its
                        // skill uses, unlike the visible party's results sequence.
                        for id in &paid_absent {
                            if let Some(stats) = self.game.roster_mut().get_mut(*id) {
                                let _ = psiv_core::battle::level_up_absent(id.0, stats, &set.data);
                            }
                        }
                    }
                }
            }
            if is_victory && !victory_cancelled && self.mod_runtime.is_active() {
                self.mod_runtime.on_battle_victory_post(
                    total_exp,
                    living_count,
                    base_meseta,
                    effective_meseta,
                    is_vehicle,
                    &mut self.game,
                );
            }
        }
        if let Some(set) = self.battles.as_mut() {
            set.clock.reset();
        }
        (timeline, victory_cancelled)
    }

    /// Whether a battle currently owns the frame.
    #[must_use]
    pub fn battle_active(&self) -> bool {
        self.battle.is_some()
    }

    /// Starts a battle against `formation`, seating `party`.
    ///
    /// The party's stats are the caller's until the pack carries
    /// `battle/characters.json` + `battle/equipment.json`; then the runtime
    /// seats its own party from game state and this takes only the formation.
    ///
    /// # Errors
    /// [`BridgeError::Rejected`] when battles are not enabled, the formation
    /// id is unknown, or the engine refuses the setup.
    /// The on-screen position byte of each enemy fighter `start` seats, by
    /// fighter id: the formation record's own, which presentation alone
    /// reads (`FormationEnemy::position`).
    pub(crate) fn battle_enemy_positions(
        &self,
        start: crate::session::BattleStart,
    ) -> std::collections::BTreeMap<u8, u8> {
        let Some(set) = self.battles.as_ref() else {
            return std::collections::BTreeMap::new();
        };
        set.formation_for(start)
            .map(|record| {
                record
                    .enemies
                    .iter()
                    .map(|enemy| (enemy.slot + 5, enemy.position))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(crate) fn start_battle(
        &mut self,
        formation: u16,
        party: Vec<psiv_core::battle::PartyMember>,
    ) -> Result<Vec<BattleEvent>, BridgeError> {
        let start = crate::session::BattleStart::Encounter(formation);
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
                formation,
                record.enemies.len(),
                party.len(),
                false,
                &mut self.game,
            ) else {
                self.prepared_battle = None;
                return Ok(Vec::new());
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
        self.scene_battle = None;
        if let Some(remaining) = start_budget {
            self.mod_runtime.on_battle_start_post(
                formation,
                enemy_count,
                party_count,
                false,
                remaining,
                &mut self.game,
            );
        }
        Ok(events)
    }

    /// Resolves one battle round with the party's orders.
    ///
    /// After an `Ended` event appears in the timeline the shell calls
    /// [`Runtime::finish_battle_absorbing`] to return the records to the
    /// field roster (and to run the victory award pass).
    ///
    /// # Errors
    /// [`BridgeError::Rejected`] when no battle is active or a data lookup
    /// fails mid-round.
    pub(crate) fn battle_round(
        &mut self,
        orders: &RoundOrders,
    ) -> Result<Vec<BattleEvent>, BridgeError> {
        let set = self
            .battles
            .as_ref()
            .ok_or_else(|| BridgeError::Rejected("battles not enabled".into()))?;
        let battle = self
            .battle
            .as_mut()
            .ok_or_else(|| BridgeError::Rejected("no battle in progress".into()))?;
        let mut rng2 = crate::select_battle_rolls(
            self.battle_rng_mode,
            &mut self.rng,
            self.frames,
            &mut self.fair_rng,
            &mut self.seeded_rng,
            true,
        );
        let result = if self.mod_runtime.has_battle_overrides() {
            let state_snapshot = self
                .mod_runtime
                .has_wasm_providers()
                .then(|| self.game.mod_state().clone());
            let mut adapter = self.mod_runtime.battle_adapter_with_state(state_snapshot);
            battle.round_with_hooks(
                orders,
                &set.data,
                self.game.inventory_mut(),
                &mut rng2,
                Some(&mut adapter),
            )
        } else {
            battle.round_with_inventory(orders, &set.data, self.game.inventory_mut(), &mut rng2)
        };
        self.mod_runtime.flush_commands(&mut self.game);
        result.map_err(|e| BridgeError::Rejected(e.to_string()))
    }
}
