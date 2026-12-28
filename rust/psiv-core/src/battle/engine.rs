//! The turn engine: a battle, resolved a round at a time.
//!
//! # The shape of a round
//!
//! One call to [`Battle::round`] runs a whole round and returns the timeline.
//! Nothing is resolved lazily and nothing is left half-done, because the
//! oracle's comparison point is end-of-round RAM — on hardware the HP
//! subtraction lives inside the animation state machine, so "mid-round" is not
//! a state a headless core can meaningfully match anyway.
//!
//! The sequence inside a round follows `BattleRoutines` (`ps4.asm:7524`):
//!
//! 1. `Battle_ProcessRUN`, if the party chose RUN. Success ends the battle;
//!    failure sets `Battle_Priority` to `$FF`, which hands the round to the
//!    enemies.
//! 2. `Battle_OrderTurns` — nine jitter rolls, the sort, then four
//!    `Enemy_TargetCharacter` rolls that commit every enemy to a target
//!    *before* anyone swings.
//! 3. Each queue entry acts, in order.
//! 4. `Battle_RestoreStatsAtTurnEnd` puts the physical property back, which is
//!    how Defend wears off.
//!
//! # Roll accounting
//!
//! Every roll the cartridge draws is drawn here, in the same order, including
//! the ones whose result is discarded — the nine jitter draws for five
//! fighters, the four target draws for two enemies, the reroll an enemy burns
//! to pick the same ability twice. Substituting the H/V counter changes the
//! *values*; it must not change the *count*.

use super::action::resolve_aimed_attack_with_hooks;
use super::ai::{choose_target, targetable_party};
use super::chances::{CHANCE_ROLL_MASK, ESCAPE, Verdict, chances_from_roll};
use super::event::{BattleEvent, Outcome, Skipped};
use super::fighters::{ENEMY_SLOTS, Fighter, FighterId, Roster, Side};
use super::formula_hooks::BattleFormulaHooks;
use super::order::{Priority, QueueEntry, build_queue};
use super::records::{BattleData, BattleDataError, CharacterRecord, FormationRecord};
use super::retarget::AimSource;
use super::rewards::{Pools, split_rewards};
use super::rng::Rolls;
#[path = "setup.rs"]
mod setup;
use super::stats::Stats;
use super::vehicle_skill::resolve_vehicle_skill;
pub use setup::PreparedBattle;

/// One party member entering a battle.
///
/// Build one with [`PartyMember::seat`] from a character record and the item
/// table, or construct it directly when the character is carrying state from
/// the field rather than starting fresh.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartyMember {
    /// Index into `Character_Stats`, which is also the key into the level
    /// tables.
    pub character: u8,
    /// Display name.
    pub name: String,
    /// Live stats, carried in from the field.
    pub stats: Stats,
}

impl PartyMember {
    /// Seats a character from their initial record, deriving everything.
    ///
    /// This is `InitializeCharStats` (`$0044652`) for one character: copy the
    /// record across, then run both derivation passes — `UpdateCharModStats`
    /// for the stat totals and `UpdateCharElems` for the element properties and
    /// the weapon-element cache. The result matches the pack's `initialized`
    /// vector for all eleven starting characters.
    ///
    /// Fail-closed on equipment: every non-zero slot must name an item the data
    /// set knows, because an item that quietly resolved to nothing would take
    /// its stat bonuses and its element with it and the damage numbers would
    /// merely look plausible.
    ///
    /// # Errors
    /// [`BattleDataError::UnknownItem`] naming the first slot that does not
    /// resolve.
    pub fn seat(
        record: &CharacterRecord,
        data: &BattleData,
    ) -> Result<PartyMember, BattleDataError> {
        for id in record.equipment {
            if id != 0 {
                data.item(id)?;
            }
        }
        Ok(PartyMember {
            character: record.id,
            name: record.name.clone(),
            stats: Stats::from_character_with(record, |id| data.item(id).ok()),
        })
    }
}

/// What a party member does with their turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Command {
    /// Swing. `target` is the cursor's choice; `None` means the default, which
    /// is the first living enemy — what the oracle's mash-C tape produced.
    /// A multi-target weapon ignores it.
    #[default]
    Attack,
    /// Swing at a named enemy.
    AttackTarget(FighterId),
    /// Take physical resistance until the round ends.
    Defend,
    /// Activate one concrete inventory/equipment item.
    Item {
        /// Cartridge item id, checked against the selected source on execution.
        item: u8,
        /// The selected copy.
        source: super::item::ItemSource,
        /// Recipient for a single-target effect.
        target: Option<FighterId>,
    },
    /// Cast a known technique. Single-target techniques carry a fighter id;
    /// group techniques ignore it and select their range from the data record.
    Technique {
        /// One-based cartridge technique id.
        technique: u8,
        /// Selected fighter for a single-target technique.
        target: Option<FighterId>,
    },
    /// Spend one use of a character skill.
    Skill {
        /// One-based cartridge skill id, not its learned-slot index.
        skill: u8,
        /// Target for a single-target skill; group skills ignore this.
        target: Option<FighterId>,
    },
    /// Spend one saved vehicle skill use and resolve the turn.
    ///
    /// The payload is the one-based vehicle skill id (a `VehicleSkillData`
    /// record), not a use slot. The engine finds the id among the mounted
    /// member's skills, decrements the use slot it sits in, then hands the record to
    /// [`resolve_vehicle_skill`](crate::battle::resolve_vehicle_skill). An
    /// effect id outside the proven table stops at
    /// [`BattleEvent::VehicleSkillEffectUnavailable`]; a vehicle skill is never
    /// converted into a physical attack.
    VehicleSkill(u8),
}

/// What the party chose from the main menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoundOrders {
    /// COMD. One command per **party slot**, in slot order. A slot with no
    /// entry — a short vector — defaults to [`Command::Attack`], which is the
    /// cartridge's own default and the whole reason a player can win by
    /// pressing C.
    Commands(Vec<Command>),
    /// MACR. Execute one saved retail macro (`Battle_MacroWindows`, `loc_55DE`,
    /// `MacroSpecialActionTable`), enforcing its character turn order and
    /// dynamically auto-targeting allies and enemies.
    Macro(crate::MacroRecord),
    /// RUN.
    Run,
}

impl RoundOrders {
    /// Everyone attacks with the default cursor.
    #[must_use]
    pub fn attack_all() -> RoundOrders {
        RoundOrders::Commands(Vec::new())
    }

    pub(super) fn command_for(&self, slot: usize) -> Command {
        match self {
            RoundOrders::Commands(commands) => commands.get(slot).copied().unwrap_or_default(),
            RoundOrders::Macro(_) | RoundOrders::Run => Command::Attack,
        }
    }
}

/// A battle in progress.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Battle {
    roster: Roster,
    round: u16,
    /// Consumed by the first [`Battle::round`] and reset to
    /// [`Priority::Normal`] afterwards, exactly as `Battle_OrderTurns` clears
    /// `Battle_Priority` on its way out (`ps4.asm:7941`).
    pending_priority: Priority,
    pools: Pools,
    outcome: Option<Outcome>,
    /// `$FFFFEEA8`: the word every enemy's ability reroll is compared against
    /// (`ps4.asm:19146-19151`). One cell, shared by every enemy in the battle,
    /// at the width `cmp.w` reads it; only `0..=7` can ever be stored, because
    /// the only writer stores the masked index.
    ///
    /// A battle starts it at **zero**, which is not a choice: `GameMode_LoadBattle`
    /// clears the whole `$FFFFEE00` page the word sits in before the battle can
    /// roll anything (`lea ($FFFFEE00).w,a0 / move.w #$3F,d7 / trap #0`,
    /// `ps4.asm:9992-9994`, covering `$FFFFEE00-$FFFFEEFF`), and the boot's own
    /// clears leave the same zero at power-on (`ps4.asm:376-402`: the last 256
    /// bytes at `$FFFFFF00-$FFFFFFFF` on a cold boot, everything else at
    /// `$FF0000-$FFFEFF` on every entry to `MainGameProgram_Continue`). So a
    /// battle's first ability draw of zero costs a second call — tape 07's
    /// first basement battle (f29789) is exactly that case, and
    /// `docs/oracle/BATTLE_ORACLE_REPLAY.md` measures the wipe on the cartridge.
    last_ability_index: u16,
    /// `Enemy_Run_Chance`, or `None` for a formation at or above `$F0` that
    /// cannot be escaped at all.
    run_chance: Option<u8>,
    /// `Item_Drop_Rate` (`ps4.asm:4839`): compared against `UpdateRNGSeed2 & $7F`.
    drop_rate: u8,
    /// `Dropped_Item`: item id awarded when the post-victory drop roll succeeds.
    drop_item: Option<u8>,
    /// Whether this is the one-fighter vehicle battle surface.
    vehicle: bool,
    /// `$FFFFEE98`, the Zio routines' shared phase counter (see [`super::zio`]).
    /// `EnemyInit_Zio` clears it at battle start (`ps4.asm:17895`); only the
    /// three Zio routines write it.
    enemy_phase: u8,
    /// `$FFFFEE87`, the scripted-battle latch (see [`super::scripted_flag`]):
    /// raised by a boss's init routine, lowered by the first action of the
    /// routines that read it.
    scripted_latch: bool,
    /// The battle-wide bytes the AI instruction block reads besides the roster
    /// (`$FFFFEE86`, see [`super::enemy_ai::AiFlags`]). Clear at the start:
    /// `EnemyInit_Lashiec` clears the one byte (`ps4.asm:18114`), and no other
    /// record names the arm that reads it.
    ai_flags: super::enemy_ai::AiFlags,
    /// Optional victory meseta override from mod formulas/providers, keeping
    /// `self.pools.meseta` as the untouched retail base meseta.
    reward_meseta_override: Option<u16>,
}

impl Battle {
    /// Sets a battle up: expands the formation, seats the party, rolls the
    /// opening priority.
    ///
    /// Draws exactly one roll, for `loc_B62A`.
    ///
    /// # Errors
    /// [`BattleDataError`] for a formation naming an unknown enemy, an empty
    /// formation, or more enemies than there are slots.
    pub fn start(
        formation: &FormationRecord,
        party: Vec<PartyMember>,
        data: &BattleData,
        boss: bool,
        rolls: &mut impl Rolls,
    ) -> Result<(Battle, Vec<BattleEvent>), BattleDataError> {
        Self::start_inner(formation, party, data, boss, false, rolls)
    }

    /// Sets up the retail vehicle battle surface: one saved vehicle fighter,
    /// the ordinary formation expansion and the vehicle reward halving.
    /// `loc_78EE` replaces the party with one fighter; the runtime supplies
    /// that member from `VehicleRecord`.
    pub fn start_vehicle(
        formation: &FormationRecord,
        party: Vec<PartyMember>,
        data: &BattleData,
        rolls: &mut impl Rolls,
    ) -> Result<(Battle, Vec<BattleEvent>), BattleDataError> {
        Self::start_inner(formation, party, data, false, true, rolls)
    }

    fn start_inner(
        formation: &FormationRecord,
        party: Vec<PartyMember>,
        data: &BattleData,
        boss: bool,
        vehicle: bool,
        rolls: &mut impl Rolls,
    ) -> Result<(Battle, Vec<BattleEvent>), BattleDataError> {
        Ok(Self::prepare(formation, party, data, boss, vehicle)?.roll(rolls))
    }

    /// `GameMode_LoadBattle`'s setup, before `loc_6B20` reveals the stage.
    /// No RNG is read here; only [`PreparedBattle::roll`] runs `loc_B62A`.
    pub fn prepare(
        formation: &FormationRecord,
        party: Vec<PartyMember>,
        data: &BattleData,
        boss: bool,
        vehicle: bool,
    ) -> Result<PreparedBattle, BattleDataError> {
        if formation.enemies.is_empty() {
            return Err(BattleDataError::EmptyFormation(formation.id));
        }
        if formation.enemies.len() > ENEMY_SLOTS {
            return Err(BattleDataError::TooManyEnemies {
                formation: formation.id,
                named: formation.enemies.len(),
            });
        }

        let mut roster = Roster::new();
        for member in party {
            roster.add_party_member(member.character, member.name, member.stats);
        }
        let mut enemies = Vec::new();
        for slot in &formation.enemies {
            let record = data.enemy(slot.enemy_id)?;
            if let Some(id) = roster.add_enemy(slot.slot, record) {
                enemies.push(id);
            }
        }
        super::enemy_skill::initialize_enemies(&mut roster);
        enemies.retain(|id| {
            roster
                .get(*id)
                .is_some_and(super::fighters::Fighter::is_alive)
        });

        let scripted = !vehicle
            && formation
                .enemies
                .iter()
                .any(|slot| super::scripted_flag::init_raises(slot.enemy_id));
        Ok(PreparedBattle {
            ambush_chance: formation.ambush_chance,
            boss,
            enemies,
            battle: Battle {
                roster,
                round: 0,
                pending_priority: Priority::Normal,
                pools: Pools::default(),
                outcome: None,
                last_ability_index: 0,
                run_chance: formation.can_run().then_some(formation.run_chance),
                drop_rate: formation.drop_rate,
                drop_item: formation.drop_item,
                vehicle,
                enemy_phase: 0,
                scripted_latch: scripted,
                ai_flags: super::enemy_ai::AiFlags::default(),
                reward_meseta_override: None,
            },
        })
    }

    /// The battlefield.
    #[must_use]
    pub const fn roster(&self) -> &Roster {
        &self.roster
    }

    /// The formation's retail `Item_Drop_Rate` byte (`0..=128`).
    #[must_use]
    pub const fn drop_rate(&self) -> u8 {
        self.drop_rate
    }

    /// The formation's retail `Dropped_Item` id, if any.
    #[must_use]
    pub const fn drop_item(&self) -> Option<u8> {
        self.drop_item
    }

    /// `$FFFFEEA8` as the battle holds it: `0` until an enemy draws an ability
    /// index, then that index — the one the next enemy's draw is rerolled
    /// against (`ps4.asm:19146-19151`).
    ///
    /// Test-only: nothing in the port reads it in play; the tape replays assert it against
    /// the RAM log's own column at the end of the battle, which is where the
    /// cartridge's word is read from (`docs/oracle/BATTLE_ORACLE_REPLAY.md`).
    #[cfg(test)]
    #[must_use]
    pub(crate) const fn last_ability_index(&self) -> u16 {
        self.last_ability_index
    }

    /// The party's live stats, keyed by `Character_Stats` index.
    ///
    /// A borrowing view for inspecting a battle in progress. To *keep* the
    /// results, use [`Battle::into_party`] — the whole point of the shared
    /// [`Stats`] record is that what a battle leaves behind is what the field
    /// carries away, with no conversion in between.
    pub fn party_stats(&self) -> impl Iterator<Item = (u8, &Stats)> {
        self.roster
            .side(Side::Party)
            .filter_map(|fighter| fighter.character.map(|id| (id, &fighter.stats)))
    }

    /// Consumes the battle and hands the party back.
    ///
    /// Everything a battle changed about a character — HP spent, experience
    /// and levels won, `gain_exp_flag`, death — is in the returned [`Stats`],
    /// because it is the same record that went in. Nothing needs translating
    /// and nothing may be dropped: a caller that takes this and writes it back
    /// over `GameState`'s copy has round-tripped the battle correctly by
    /// construction.
    ///
    /// Enemies are discarded; they exist only for the length of the fight.
    ///
    /// **Sleep and tech-seal end with the battle.** Every exit that shows the
    /// results - victory and escape both - ends in `Battle_LastMessage`
    /// (`ps4.asm:6350`, routine `$2F`), which on the press that closes it walks
    /// the five party slots with `andi.b #$E7, $16(a0)` (line 6366) - clearing
    /// bit 3 (asleep) and bit 4 (tech sealed), and nothing else - before it loads
    /// the field (`Game_Mode_Index` 8, line 6390). Poison and paralysis go out
    /// with the party. The first Zio's `BattleObj` `$914` returns to the field
    /// without that routine, so a [`Outcome::ScriptedExit`] keeps every bit.
    #[must_use]
    pub fn into_party(self) -> Vec<PartyMember> {
        let last_message = self.outcome != Some(Outcome::ScriptedExit);
        self.roster
            .into_iter_fighters()
            .filter_map(|fighter| {
                fighter.character.map(|character| PartyMember {
                    character,
                    name: fighter.name,
                    stats: {
                        let mut stats = fighter.stats;
                        stats.refresh_battle_stats();
                        if last_message {
                            stats.status &=
                                !(super::stats::status::ASLEEP | super::stats::status::TECH_SEALED);
                        }
                        stats
                    },
                })
            })
            .collect()
    }

    /// How the battle finished, if it has.
    #[must_use]
    pub const fn outcome(&self) -> Option<Outcome> {
        self.outcome
    }

    /// How many rounds have been resolved.
    #[must_use]
    pub const fn round_number(&self) -> u16 {
        self.round
    }

    /// Priority the next round will consume. The cartridge's
    /// `Battle_ProcessCOMD` skips party command input while this is negative
    /// (`ps4.asm:7636`); `Battle_OrderTurns` clears it after that round
    /// (`ps4.asm:7938-7944`).
    #[must_use]
    pub const fn pending_priority(&self) -> Priority {
        self.pending_priority
    }

    /// The pools the dead have contributed so far (unmodified base rewards).
    #[must_use]
    pub const fn pools(&self) -> Pools {
        self.pools
    }

    /// Final victory meseta payout (overridden value when a mod modified
    /// rewards, otherwise [`Self::pools`]'s `meseta`).
    #[must_use]
    pub const fn effective_meseta(&self) -> u16 {
        match self.reward_meseta_override {
            Some(meseta) => meseta,
            None => self.pools.meseta,
        }
    }

    /// Whether this battle uses the saved vehicle fighter surface.
    #[must_use]
    pub const fn is_vehicle(&self) -> bool {
        self.vehicle
    }

    /// Resolves one round.
    ///
    /// Returns an empty timeline once the battle has ended.
    ///
    /// # Errors
    /// [`BattleDataError`] for an equipment or level-table lookup that fails.
    pub fn round(
        &mut self,
        orders: &RoundOrders,
        data: &BattleData,
        rolls: &mut impl Rolls,
    ) -> Result<Vec<BattleEvent>, BattleDataError> {
        self.round_with_inventory(orders, data, &mut crate::Inventory::new(), rolls)
    }

    /// Resolves a round against the caller's live shared inventory. Item
    /// consumption is committed on execution, including escape or defeat.
    ///
    /// # Errors
    /// [`BattleDataError`] for an equipment or level-table lookup that fails.
    pub fn round_with_inventory(
        &mut self,
        orders: &RoundOrders,
        data: &BattleData,
        inventory: &mut crate::Inventory,
        rolls: &mut impl Rolls,
    ) -> Result<Vec<BattleEvent>, BattleDataError> {
        self.round_with_hooks::<dyn BattleFormulaHooks>(orders, data, inventory, rolls, None)
    }

    /// Resolves a round against the caller's live shared inventory with optional
    /// mod formula/hook overrides. Passing `None` executes the exact untouched
    /// retail path.
    ///
    /// # Errors
    /// [`BattleDataError`] for an equipment or level-table lookup that fails.
    pub fn round_with_hooks<H: BattleFormulaHooks + ?Sized>(
        &mut self,
        orders: &RoundOrders,
        data: &BattleData,
        inventory: &mut crate::Inventory,
        rolls: &mut impl Rolls,
        mut hooks: Option<&mut H>,
    ) -> Result<Vec<BattleEvent>, BattleDataError> {
        if self.outcome.is_some() {
            return Ok(Vec::new());
        }
        let mut events = Vec::new();
        self.round += 1;

        let mut priority = self.pending_priority;
        self.pending_priority = Priority::Normal;

        if matches!(orders, RoundOrders::Run) {
            match self.try_escape(priority, rolls, hooks.as_deref_mut()) {
                Escape::Succeeded => {
                    events.push(BattleEvent::Escaped);
                    self.outcome = Some(Outcome::Escaped);
                    events.push(BattleEvent::Ended {
                        outcome: Outcome::Escaped,
                    });
                    return Ok(events);
                }
                Escape::Failed => {
                    events.push(BattleEvent::EscapeFailed);
                    // `Battle_RunFailMsg`'s tail: `st (Battle_Priority).w`.
                    priority = Priority::Ambush;
                }
            }
        }

        // `Battle_OrderTurns` opens by clearing status bit 7 on every
        // occupied fighter (`ps4.asm:7724-7733`).
        for fighter in self.roster.iter_mut() {
            fighter.transient = false;
        }
        let mut queue = build_queue(&self.roster, priority, rolls);
        if !self.vehicle
            && let RoundOrders::Macro(macro_rec) = orders
        {
            super::macro_exec::reorder_queue_for_macro(&mut queue, &self.roster, macro_rec);
        }

        // `loc_56A8`: four `Enemy_TargetCharacter` calls, one per enemy slot,
        // occupied or not — four rolls regardless of how many enemies live.
        let living = targetable_party(&self.roster);
        let mut enemy_targets: [Option<FighterId>; ENEMY_SLOTS] = [None; ENEMY_SLOTS];
        for (slot_idx, target) in enemy_targets.iter_mut().enumerate() {
            let default_target = choose_target(&living, rolls);
            *target = match (&mut hooks, default_target) {
                (Some(h), Some(def)) => {
                    let def_idx = living.iter().position(|f| *f == def).unwrap_or(0) as u8;
                    let idx =
                        h.enemy_target(slot_idx as u8, living.len() as u8, self.round, def_idx);
                    living.get(usize::from(idx)).copied().or(Some(def))
                }
                _ => default_target,
            };
        }

        events.push(BattleEvent::RoundBegan {
            round: self.round,
            order: queue.iter().map(|entry| entry.fighter).collect(),
        });

        let mut cursor = 0;
        while cursor < queue.len() {
            if self.settle_outcome().is_some() {
                break;
            }
            if cursor > 0 {
                rolls.advance_action();
            }
            let turn_start = events.len();
            if !self.vehicle
                && let Some(matched) =
                    super::combo::detect_combo(&self.roster, &queue[cursor..], orders, data)?
            {
                let consumed = matched.steps.len();
                let died = super::combo::resolve_combo(
                    &mut self.roster,
                    &matched,
                    matches!(orders, RoundOrders::Macro(_)),
                    data,
                    rolls,
                    &mut events,
                );
                self.reward_defeated(&died, data)?;
                self.mark_transient(&events[turn_start..]);
                cursor += consumed;
                continue;
            }
            let entry = &queue[cursor];
            self.take_turn(
                entry,
                orders,
                &enemy_targets,
                data,
                rolls,
                TurnResources {
                    inventory,
                    events: &mut events,
                    hooks: hooks.as_deref_mut(),
                },
            )?;
            self.mark_transient(&events[turn_start..]);
            if self.outcome == Some(Outcome::ScriptedExit) {
                // Object $914 changes Game_Mode_Index immediately. The
                // remaining queue and end-of-round recovery never run.
                events.push(BattleEvent::Ended {
                    outcome: Outcome::ScriptedExit,
                });
                return Ok(events);
            }
            cursor += 1;
        }

        // `Battle_RestoreStatsAtTurnEnd` — Defend wears off here, which is why
        // it only protects against attacks that land after the defender's turn.
        //
        // It is reached only when the queue runs out (`loc_5366`,
        // `ps4.asm:7597`). The check after every action (`loc_66B8`) has already
        // sent a decided battle to its victory or defeat routine, so the wake
        // rolls of a sleeper are never drawn in the round that ended it.
        if self.settle_outcome().is_none() {
            for fighter in self.roster.iter_mut() {
                fighter.stats.restore_physical_prop();
            }
            super::skill::recover_round_status(&mut self.roster, rolls, &mut events);
        }
        events.push(BattleEvent::RoundEnded { round: self.round });

        if let Some(outcome) = self.settle_outcome() {
            self.outcome = Some(outcome);
            if outcome == Outcome::Victory {
                // Computed, not applied. The roster owns both award passes and
                // the level-up rise that reads what they wrote — see
                // `rewards`'s module note on where the seam sits.
                let mut split = split_rewards(&self.roster, self.pools, self.vehicle);
                if let Some(h) = hooks {
                    let living = u16::try_from(split.recipients.len()).unwrap_or(u16::MAX);
                    split.each = h.victory_exp(split.total, living, self.vehicle, split.each);
                    let meseta = h.victory_meseta(split.meseta, split.total, living, self.vehicle);
                    if meseta != split.meseta {
                        split.meseta = meseta;
                        self.reward_meseta_override = Some(meseta);
                    }
                }
                events.push(BattleEvent::Rewarded {
                    experience_total: split.total,
                    experience_each: split.each,
                    meseta: split.meseta,
                    recipients: split.recipients,
                });
            }
            events.push(BattleEvent::Ended { outcome });
        }
        Ok(events)
    }

    /// Sets status bit 7 ([`Fighter::transient`]) on the fighters a turn's
    /// events revived or reseated: the port's `Revived`, `EnemyReplenished`
    /// and `EnemiesFused` are where retail's revive, refill and Fusion code
    /// writes the bit. AROWS's wake sets it in the technique's own pass.
    fn mark_transient(&mut self, turn: &[BattleEvent]) {
        for event in turn {
            let fighter = match event {
                BattleEvent::Revived { target, .. } => *target,
                BattleEvent::EnemyReplenished { fighter, .. }
                | BattleEvent::EnemiesFused { fighter, .. } => *fighter,
                _ => continue,
            };
            if let Some(fighter) = self.roster.get_mut(fighter) {
                fighter.transient = true;
            }
        }
    }

    fn take_turn<H: BattleFormulaHooks + ?Sized>(
        &mut self,
        entry: &QueueEntry,
        orders: &RoundOrders,
        enemy_targets: &[Option<FighterId>],
        data: &BattleData,
        rolls: &mut impl Rolls,
        resources: TurnResources<'_, H>,
    ) -> Result<(), BattleDataError> {
        let TurnResources {
            inventory,
            events,
            hooks,
        } = resources;
        let actor = entry.fighter;
        let Some(fighter) = self.roster.get(actor) else {
            return Ok(());
        };
        // The queue was built at the top of the round; anything can have
        // happened since.
        if !fighter.is_alive() {
            events.push(BattleEvent::TurnSkipped {
                actor,
                reason: Skipped::Dead,
            });
            return Ok(());
        }
        if !fighter.stats.can_act() {
            events.push(BattleEvent::TurnSkipped {
                actor,
                reason: Skipped::Incapacitated,
            });
            return Ok(());
        }
        // loc_5772 checks $EE, including transient bit 7: a fighter revived,
        // reseated or woken this round does not act in it.
        if fighter.transient {
            events.push(BattleEvent::TurnSkipped {
                actor,
                reason: Skipped::JustRevived,
            });
            return Ok(());
        }

        let (intended, source) = match actor.side() {
            Side::Party => {
                // An AUTO battle's aim comes from `resolve_macro_command`,
                // which says whether its own `loc_5A98` scan chose it
                // (`ps4.asm:8328-8329`); a scanned aim is not scanned again.
                let (command, source) = match orders {
                    RoundOrders::Macro(macro_rec) => super::macro_exec::resolve_macro_command(
                        &self.roster,
                        inventory,
                        actor,
                        macro_rec,
                        data,
                        rolls,
                    ),
                    _ => (orders.command_for(actor.slot()), AimSource::Commanded),
                };
                match command {
                    Command::Defend => {
                        let fighter = self.roster.get_mut(actor).expect("present");
                        fighter.stats.begin_defending();
                        events.push(BattleEvent::Defended { actor });
                        return Ok(());
                    }
                    Command::Attack => (None, source),
                    Command::AttackTarget(target) => (Some(target), source),
                    Command::Item {
                        item,
                        source: item_source,
                        target,
                    } => {
                        if self.vehicle {
                            events.push(BattleEvent::ItemRejected {
                                actor,
                                item,
                                reason: super::item::ItemRejection::Unavailable,
                            });
                            return Ok(());
                        }
                        let died = super::item::resolve_item(
                            &mut self.roster,
                            inventory,
                            actor,
                            (item, item_source, target, source),
                            data,
                            rolls,
                            events,
                        );
                        self.reward_defeated(&died, data)?;
                        return Ok(());
                    }
                    Command::Skill { skill, target } => {
                        if self.vehicle {
                            events.push(BattleEvent::SkillRejected {
                                actor,
                                skill,
                                reason: super::skill::SkillRejection::Unavailable,
                            });
                            return Ok(());
                        }
                        let died = super::skill::resolve_skill(
                            &mut self.roster,
                            actor,
                            skill,
                            (target, source),
                            data,
                            rolls,
                            events,
                        )?;
                        self.reward_defeated(&died, data)?;
                        return Ok(());
                    }
                    Command::Technique { technique, target } => {
                        if self.vehicle {
                            events.push(BattleEvent::TechniqueRejected {
                                actor,
                                technique,
                                reason: super::technique::TechniqueRejection::Unavailable,
                            });
                            return Ok(());
                        }
                        let died = super::technique::resolve_technique_with_hooks(
                            &mut self.roster,
                            actor,
                            technique,
                            (target, source),
                            data,
                            rolls,
                            events,
                            hooks,
                        );
                        self.reward_defeated(&died, data)?;
                        return Ok(());
                    }
                    Command::VehicleSkill(skill) => {
                        // `loc_68C0` (`ps4.asm:9889`) writes the id of the
                        // window row's skill, and `loc_B20A`
                        // (`ps4.asm:17037`) spends that row's use slot. The
                        // member lists its ids in row order
                        // (`vehicle::battle_member_with_hp`), so the id's
                        // place is its use slot, found as `loc_9C2C`
                        // (`ps4.asm:15288`) finds a character's.
                        let slot = fighter
                            .stats
                            .skills
                            .iter()
                            .position(|&known| known == skill)
                            .filter(|&slot| {
                                self.vehicle
                                    && skill != 0
                                    && fighter.stats.curr_skill_uses[slot] > 0
                            });
                        let Some(slot) = slot else {
                            events.push(BattleEvent::VehicleSkillRejected { actor, skill });
                            return Ok(());
                        };

                        let fighter = self.roster.get_mut(actor).expect("present");
                        fighter.stats.curr_skill_uses[slot] -= 1;
                        events.push(BattleEvent::VehicleSkillUsed {
                            actor,
                            skill,
                            remaining: fighter.stats.curr_skill_uses[slot],
                        });
                        let died =
                            resolve_vehicle_skill(&mut self.roster, actor, skill, rolls, events);
                        self.reward_defeated(&died, data)?;
                        return Ok(());
                    }
                }
            }
            Side::Enemy => {
                // loc_5A98 / loc_5ACE refresh a dead or just-revived target
                // before Enemy_Attack's ability roll. Retargeting consumes
                // another weighted party-target roll, including one survivor.
                let intended = enemy_targets
                    .get(actor.slot() - super::fighters::PARTY_SLOTS)
                    .copied()
                    .flatten()
                    .filter(|target| self.roster.get(*target).is_some_and(Fighter::keeps_aim))
                    .or_else(|| choose_target(&targetable_party(&self.roster), rolls));
                if self.roll_enemy_ability(actor, intended, data, rolls, events)? {
                    return Ok(());
                }
                (intended, AimSource::Commanded)
            }
        };

        let died = resolve_aimed_attack_with_hooks(
            &mut self.roster,
            actor,
            (intended, source),
            data,
            rolls,
            events,
            hooks,
        )?;
        self.reward_defeated(&died, data)
    }

    /// `Battle_ProcessRUN` — `ps4.asm:7672`.
    ///
    /// Four short-circuits before the roll, in the cartridge's order:
    /// nobody able to act fails outright; a preemptive strike escapes for
    /// free; an enemy side with nobody able to act escapes for free; and a
    /// formation whose run chance is `$F0` or more can never be escaped.
    /// Only the fall-through draws a roll.
    fn try_escape<H: BattleFormulaHooks + ?Sized>(
        &self,
        priority: Priority,
        rolls: &mut impl Rolls,
        hooks: Option<&mut H>,
    ) -> Escape {
        if !self.roster.side(Side::Party).any(|f| f.stats.can_act()) {
            return Escape::Failed;
        }
        if priority == Priority::Preemptive {
            return Escape::Succeeded;
        }
        if !self.roster.living(Side::Enemy).any(|f| f.stats.can_act()) {
            return Escape::Succeeded;
        }
        let Some(chance) = self.run_chance else {
            return Escape::Failed;
        };
        let (scale, fail) = ESCAPE;
        let agility = i16::from(self.roster.highest_party_agility());
        let roll = rolls.next_roll() & CHANCE_ROLL_MASK;
        // `d5` is never initialised at this call site; only the sign of the
        // result is read, and both non-negative verdicts mean the same thing.
        let verdict = chances_from_roll(agility, i16::from(chance), scale, fail, 0, roll);
        let default_escaped = verdict != Verdict::Miss;
        let escaped = match hooks {
            Some(h) => h.escape_chance(agility, i16::from(chance), roll, default_escaped),
            None => default_escaped,
        };
        if escaped {
            Escape::Succeeded
        } else {
            Escape::Failed
        }
    }

    /// The rewards of the enemies a party action felled: `loc_2D960`
    /// (`ps4.asm:59628-59645`), which the death object calls, sets the death bit
    /// and adds the record's experience and meseta. An enemy whose death object
    /// never calls it ([`super::fighters::death_object_pays`]) leaves no death
    /// bit, so the bit is the test.
    fn reward_defeated(
        &mut self,
        died: &[FighterId],
        data: &BattleData,
    ) -> Result<(), BattleDataError> {
        for &fighter in died {
            if fighter.side() == Side::Enemy {
                let stats = &self.roster.get(fighter).expect("target present").stats;
                if stats.status & super::stats::status::DEAD == 0 {
                    continue;
                }
                let record = data.enemy(stats.enemy_id)?;
                self.pools.add(record.experience, record.meseta);
            }
        }
        Ok(())
    }

    /// The check after every action (`loc_66B8`, `ps4.asm:9709`), in the
    /// cartridge's order. The party is beaten when **every occupied party
    /// slot** carries a bit of `$46` - paralyzed, dead or android-dead
    /// (`loc_674E`, `andi.b #$46` at line 9752; `Battle_Routine` `$1A` at line
    /// 9757) - so a party that is entirely paralyzed loses with nobody at zero
    /// HP, and a sleeping member keeps the fight going. Only then is the enemy
    /// side tested, for `$44` (`loc_6772`, line 9767; `$18` at line 9772).
    fn settle_outcome(&self) -> Option<Outcome> {
        use super::stats::status;
        if self
            .roster
            .side(Side::Party)
            .all(|f| f.stats.status & (status::PARALYZED | status::OUT) != 0)
        {
            Some(Outcome::Defeat)
        } else if !self.roster.any_alive(Side::Enemy) {
            Some(Outcome::Victory)
        } else {
            None
        }
    }
}

enum Escape {
    Succeeded,
    Failed,
}

struct TurnResources<'a, H: BattleFormulaHooks + ?Sized> {
    inventory: &'a mut crate::Inventory,
    events: &'a mut Vec<BattleEvent>,
    hooks: Option<&'a mut H>,
}

#[path = "engine_enemy.rs"]
mod enemy_roll;

#[cfg(test)]
#[path = "engine_tests.rs"]
mod tests;
