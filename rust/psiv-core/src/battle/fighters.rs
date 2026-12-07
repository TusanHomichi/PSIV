//! The nine fighter slots, and who occupies them.
//!
//! `Obj_Fighters` (`$FFFF4400`) is twelve `$40`-byte slots but only nine hold
//! combatants: five characters then four enemies. Everything in battle
//! identifies a combatant by its **one-based** index into that array —
//! `Current_Actor_Index`, `Current_Target_Index`, `Battle_Turn_Order`'s entry
//! word — and the ubiquitous `cmpi.w #5, d0 / bgt` is how the cartridge asks
//! "is this an enemy".
//!
//! The two indexing conventions sit one apart and are a classic source of
//! off-by-one bugs: `Fighters_Hit_Flags` and `Battle_Heal_Damage_List` are
//! indexed by **slot** (zero-based), while the queue and the actor/target
//! variables hold **ids** (one-based). [`FighterId::slot`] is the only place
//! that conversion happens.

use super::chances::Verdict;
use super::event::BattleEvent;
use super::records::EnemyRecord;
use super::stats::Stats;

/// How many party slots there are.
pub use crate::state::PARTY_SLOTS;

/// How many enemy slots there are.
pub const ENEMY_SLOTS: usize = 4;

/// How many fighter slots battle uses.
pub const FIGHTER_SLOTS: usize = PARTY_SLOTS + ENEMY_SLOTS;

/// The highest id that is still a character (`cmpi.w #5, d0 / bgt`).
pub const LAST_PARTY_ID: u8 = 5;

/// Which half of the battlefield a fighter is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Side {
    /// Ids 1..=5.
    Party,
    /// Ids 6..=9.
    Enemy,
}

impl Side {
    /// The other side.
    #[must_use]
    pub const fn opposing(&self) -> Side {
        match self {
            Side::Party => Side::Enemy,
            Side::Enemy => Side::Party,
        }
    }
}

/// A one-based fighter index, 1..=9.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FighterId(u8);

impl FighterId {
    /// Builds from a one-based index, rejecting anything outside 1..=9.
    #[must_use]
    pub const fn new(index: u8) -> Option<FighterId> {
        if index >= 1 && index as usize <= FIGHTER_SLOTS {
            Some(FighterId(index))
        } else {
            None
        }
    }

    /// The one-based index, as the cartridge stores it.
    #[must_use]
    pub const fn get(&self) -> u8 {
        self.0
    }

    /// The zero-based slot, for the hit-flag and damage arrays.
    #[must_use]
    pub const fn slot(&self) -> usize {
        self.0 as usize - 1
    }

    /// Which side this id is on.
    #[must_use]
    pub const fn side(&self) -> Side {
        if self.0 > LAST_PARTY_ID {
            Side::Enemy
        } else {
            Side::Party
        }
    }
}

/// `reaction_flags` (`$2A` of the fighter object) — mainly for enemies.
///
/// The AI's memory of what was done to it since its last action, read by the
/// `EnemyAIInstructionsOffs` arms (see `super::enemy_ai`) and written by the
/// party's damage routines. The four arms that fire on a bit clear the **whole
/// byte**, so a bit survives exactly until the arm that reads it runs.
pub mod reaction {
    /// Bit 0 — hit by a plain physical attack: `bset #0, $2A(a4)` in
    /// `Character_DamageEnemy`, on both arms of its `if bugfixes` pair
    /// (`ps4.asm:3916`, the fork's; `3946`, retail's).
    pub const PHYSICAL: u8 = 1 << 0;
    /// Bit 1 — hit by a character's ability: `bset #1, $2A(a4)` at
    /// `ps4.asm:3989`, on the arms of `Character_DamageEnemy` that run when the
    /// actor's `ability(a3)` is nonzero — a technique, skill, item or combo.
    pub const MAGIC: u8 = 1 << 1;
    /// Bit 2 — hit by a technique, or a damage combo containing at least one
    /// technique participant: `bset #2, $2A(a4)` at `ps4.asm:4025` (`loc_281E`,
    /// the technique arm) and `ps4.asm:4077` (`loc_28B4`, reached only when a
    /// damage-combo participant has `cmd == 2`, `0x00287C: 0C1D 0002 672E` →
    /// `0x0028B4: 08EC 0002 002A`). A plain skill or skill-only combo sets bit
    /// 1 only. Note that instant-death combo `loc_5FB4` (`ps4.asm:8817`,
    /// `0x006008`) also executes `bset #2, $2A(a4)` in its `cmd == 2` branch,
    /// but `loc_5FB4` is called from `Character_DoCombo` (`loc_AEB6..loc_AEEE`)
    /// with `a4` pointing to the acting lead character rather than an enemy;
    /// its enemy loop (`loc_6020`, `a1 = Fighter_Enemy_1..4`) never writes
    /// `$2A(a1)`.
    pub const TECHNIQUE: u8 = 1 << 2;
    /// Bit 3 — this battle opened with an ambush: `bset #3, $2A(a0)` for every
    /// enemy slot in `loc_B62A`'s tail (`ps4.asm:17456-17463`), which runs once,
    /// off the opening priority roll. A failed escape sets `Battle_Priority` to
    /// `$FF` without touching this bit (`Battle_RunFailMsg`).
    pub const AMBUSH: u8 = 1 << 3;
    /// Bit 4 — hit by a multi-target ability: `bset #4, $2A(a4)` at
    /// `ps4.asm:3992`, beside bit 1, when the command's `Current_Target_Index`
    /// is negative (the whole side).
    pub const MULTI_TARGET: u8 = 1 << 4;
}

/// `loc_27D4`'s `tst.w (Current_Target_Index) / bpl.s` (`ps4.asm:3990-3992`):
/// [`reaction::MULTI_TARGET`] when the command covered the whole side rather
/// than a named fighter, else nothing.
pub(super) const fn multi_target_bit(single_target: bool) -> u8 {
    if single_target {
        0
    } else {
        reaction::MULTI_TARGET
    }
}

/// One occupied fighter slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fighter {
    /// Its one-based index.
    pub id: FighterId,
    /// Display name, for the event timeline.
    pub name: String,
    /// For a party member, its index into `Character_Stats`. `None` for
    /// enemies.
    pub character: Option<u8>,
    /// Live stats.
    pub stats: Stats,
    /// The ability id the enemy AI picked this round, `0` for a plain attack.
    /// Mirrors `ability` (`$24`) of the fighter object.
    pub ability: u8,
    /// What has been done to this fighter since its last action. Mirrors
    /// `reaction_flags` (`$2A`) of the fighter object; see [`reaction`] for the
    /// bits and where retail sets them.
    pub reaction_flags: u8,
    /// Whether the fighter object is occupied. Dormant formation neighbors
    /// keep their cached identity/stats but cannot act or receive attacks.
    pub active: bool,
    /// Status bit 7 (`$80`), kept beside [`Stats`] because it never outlives
    /// a round. Retail sets it on a fighter revived (the revive objects,
    /// `ps4.asm:74525`, `78768`, `79746`, `80070`), reseated by a refill
    /// (`ps4.asm:29731`) or by Fusion (`ps4.asm:29744-29747`), or woken by
    /// AROWS (`AbilityEffect_WakeUp`, `ps4.asm:9363`), and
    /// `Battle_OrderTurns` clears it on every fighter (`ps4.asm:7730`).
    /// While it is set, `loc_5772`'s `$EE` takes the fighter's turn this
    /// round and `loc_5A98`'s `$C4` re-aims a command named at it
    /// ([`Fighter::keeps_aim`]).
    pub transient: bool,
}

impl Fighter {
    /// Character_Dead ($84DE): retain sealing, clear other ailments, and
    /// distinguish android shutdown from human death. Enemy object removal
    /// is represented by the port's existing DEAD bit.
    pub(super) fn mark_defeated(&mut self) {
        use super::stats::status;
        self.stats.curr_hp = 0;
        if self.id.side() == Side::Party {
            self.stats.status = (self.stats.status & status::TECH_SEALED)
                | if self.stats.is_android() {
                    status::ANDROID_DEAD
                } else {
                    status::DEAD
                };
        } else if death_object_pays(self.stats.enemy_id) {
            self.stats.status |= status::DEAD;
        } else {
            // Its death object takes it off the field without `loc_2D960`.
            self.active = false;
        }
    }

    /// Lands one hit of `damage` (already clamped) from `actor` and reports
    /// it: a [`BattleEvent::Resolved`], then a [`BattleEvent::Died`] when the
    /// hit killed. Returns whether it killed.
    ///
    /// `sub.w d1, curr_hp(a0)` lets the stored word go negative; the death test
    /// is `tst.w / bgt`, "not strictly positive". The port floors the reported
    /// HP at zero. A fighter already out takes the HP but does not die twice.
    pub(super) fn apply_damage(
        &mut self,
        actor: FighterId,
        verdict: Verdict,
        damage: u16,
        events: &mut Vec<BattleEvent>,
    ) -> bool {
        let signed = i32::from(self.stats.curr_hp) - i32::from(damage);
        self.stats.curr_hp = signed.max(0) as u16;
        let killed = signed <= 0 && !self.stats.is_out();
        if killed {
            self.mark_defeated();
        }
        events.push(BattleEvent::Resolved {
            actor,
            target: self.id,
            verdict,
            damage: Some(damage),
            remaining_hp: self.stats.curr_hp,
        });
        if killed {
            events.push(BattleEvent::Died { fighter: self.id });
        }
        killed
    }

    /// Reports a hit from `actor` that missed this fighter: no damage, HP as
    /// it stands.
    pub(super) fn report_miss(&self, actor: FighterId, events: &mut Vec<BattleEvent>) {
        events.push(BattleEvent::Resolved {
            actor,
            target: self.id,
            verdict: Verdict::Miss,
            damage: None,
            remaining_hp: self.stats.curr_hp,
        });
    }

    /// Whether this fighter is still standing.
    #[must_use]
    pub const fn is_alive(&self) -> bool {
        self.active && !self.stats.is_out()
    }

    /// Whether a single-target command named at this fighter keeps its aim:
    /// an occupied slot whose `status & $C4` is clear (`loc_5A98`,
    /// `ps4.asm:8330-8337`), so not dead, not android-dead and not
    /// [`transient`](Fighter::transient) this round.
    #[must_use]
    pub const fn keeps_aim(&self) -> bool {
        self.is_alive() && !self.transient
    }
}

/// Whether `enemy_id`'s death object ends in `loc_2D960` (`ps4.asm:59630`),
/// which sets the death bit and pays the record's experience and meseta.
/// `Enemy_Dead` (18416-18422) sends ids `$82`-`$87` to `loc_2D936`, whose table
/// (59623) names `$81C`, `$840` and - for `$87` ProfoundDarkness3 - `$8B8`
/// (`loc_2DAC6`, 59734): it fades the battle out and loads the field
/// (`Game_Mode_Index` 8, 59904-59908) without ever calling `loc_2D960`. Every
/// other enemy's death object calls it.
#[must_use]
pub const fn death_object_pays(enemy_id: u16) -> bool {
    enemy_id != 0x87
}

/// The nine slots, occupied or not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Roster {
    slots: [Option<Fighter>; FIGHTER_SLOTS],
}

impl Default for Roster {
    fn default() -> Roster {
        Roster::new()
    }
}

impl Roster {
    /// An empty battlefield.
    #[must_use]
    pub const fn new() -> Roster {
        Roster {
            slots: [const { None }; FIGHTER_SLOTS],
        }
    }

    /// Places a party member in the next free party slot.
    ///
    /// Returns the id it took, or `None` when all five are full.
    pub fn add_party_member(
        &mut self,
        character: u8,
        name: String,
        stats: Stats,
    ) -> Option<FighterId> {
        let index = (0..PARTY_SLOTS).find(|i| self.slots[*i].is_none())?;
        let id = FighterId::new(index as u8 + 1)?;
        self.slots[index] = Some(Fighter {
            id,
            name,
            character: Some(character),
            stats,
            ability: 0,
            reaction_flags: 0,
            transient: false,
            active: true,
        });
        Some(id)
    }

    /// Places an enemy in a specific enemy slot, 1..=4 as the formation
    /// numbers them.
    ///
    /// Returns the id it took, or `None` for a slot outside 1..=4 or already
    /// occupied.
    pub fn add_enemy(&mut self, slot: u8, record: &EnemyRecord) -> Option<FighterId> {
        let index = PARTY_SLOTS + usize::from(slot.checked_sub(1)?);
        if index >= FIGHTER_SLOTS || self.slots[index].is_some() {
            return None;
        }
        let id = FighterId::new(index as u8 + 1)?;
        self.slots[index] = Some(Fighter {
            id,
            name: record.name.clone(),
            character: None,
            stats: Stats::from_enemy(record),
            ability: 0,
            reaction_flags: 0,
            transient: false,
            active: true,
        });
        Some(id)
    }

    /// Empties all four enemy slots - Fusion's `clr.w (a0)` loop over
    /// `Fighter_Enemy_1`..`4` (`ps4.asm:35826-35831`).
    pub(super) fn clear_enemies(&mut self) {
        for slot in &mut self.slots[PARTY_SLOTS..] {
            *slot = None;
        }
    }

    /// The fighter in a slot, if any.
    #[must_use]
    pub fn get(&self, id: FighterId) -> Option<&Fighter> {
        self.slots[id.slot()].as_ref()
    }

    /// The fighter in a slot, mutably.
    pub fn get_mut(&mut self, id: FighterId) -> Option<&mut Fighter> {
        self.slots[id.slot()].as_mut()
    }

    /// Consumes the roster, yielding every occupied slot in id order.
    ///
    /// The way a finished battle hands its fighters back rather than leaving
    /// the caller to remember to copy them.
    pub fn into_iter_fighters(self) -> impl Iterator<Item = Fighter> {
        self.slots.into_iter().flatten()
    }

    /// Every occupied slot, in id order.
    pub fn iter(&self) -> impl Iterator<Item = &Fighter> {
        self.slots.iter().flatten()
    }

    /// Every occupied slot, mutably, in id order.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut Fighter> {
        self.slots.iter_mut().flatten()
    }

    /// `bset #1, $16(a1)` on the stats of `Fighter_Enemy_1`..`3`, whatever each
    /// slot holds and whether or not it is set: Zio's TREES TAKE ROOT (`$808`,
    /// `ps4.asm:52551-52555`) and THNDRBLAST (`$7C0`, `ps4.asm:53948-53969`).
    /// A slot newly paralysed reports it.
    pub(super) fn paralyze_enemy_trio(&mut self, actor: FighterId, events: &mut Vec<BattleEvent>) {
        use super::stats::status::PARALYZED;
        for fighter in self.slots[PARTY_SLOTS..PARTY_SLOTS + 3]
            .iter_mut()
            .flatten()
        {
            if fighter.stats.status & PARALYZED == 0 {
                fighter.stats.status |= PARALYZED;
                events.push(BattleEvent::StatusInflicted {
                    actor,
                    target: fighter.id,
                    status: PARALYZED,
                });
            }
        }
    }

    /// Clears sleep bit 3 on every party slot, the way the AROWS animation
    /// (`loc_39494`, `ps4.asm:74439-74448`) and ATARAXIA's `loc_3CB70`
    /// (`ps4.asm:78878-78886`) do: dead androids and party members outside
    /// the effect's range included, agility untouched.
    pub(super) fn clear_party_sleep(&mut self, actor: FighterId, events: &mut Vec<BattleEvent>) {
        use super::stats::status::ASLEEP;
        for fighter in self.slots[..PARTY_SLOTS].iter_mut().flatten() {
            let removed = fighter.stats.status & ASLEEP;
            fighter.stats.status &= !ASLEEP;
            if removed != 0 {
                events.push(BattleEvent::StatusRestored {
                    actor,
                    target: fighter.id,
                    removed,
                });
            }
        }
    }

    /// Every occupied slot on one side, in id order.
    pub fn side(&self, side: Side) -> impl Iterator<Item = &Fighter> {
        self.iter().filter(move |f| f.id.side() == side)
    }

    /// Every living fighter on one side, in id order.
    pub fn living(&self, side: Side) -> impl Iterator<Item = &Fighter> {
        self.side(side).filter(|f| f.is_alive())
    }

    /// Whether any fighter on `side` is still standing.
    #[must_use]
    pub fn any_alive(&self, side: Side) -> bool {
        self.living(side).next().is_some()
    }

    /// The first living fighter on `side`, which is where the cartridge's
    /// target cursor starts.
    #[must_use]
    pub fn first_living(&self, side: Side) -> Option<FighterId> {
        self.living(side).next().map(|f| f.id)
    }

    /// `Battle_GetCharHighestAgility` — `ps4.asm:17469`.
    ///
    /// The highest `agility_battle` among party members who are not dead or
    /// android-dead. Note the mask: only `$44`, so a *sleeping* or paralysed
    /// character still contributes, which is why a fully incapacitated party
    /// can still roll a good escape chance.
    ///
    /// The comparison is **signed**: `moveq #0, d1`, then `cmp.b d1, d0 /
    /// ble.s` (`ps4.asm:17472`, `17481-17483`), so an agility of `$80` or more
    /// reads as negative and never beats the starting zero. The answer is
    /// therefore the highest agility in `1..=127`, or zero; the callers read
    /// `d1` as a word whose high byte the `moveq` cleared. A captured fight
    /// whose party carried agility 255 opened with the enemy's ambush on that
    /// zero (`replay_fixtures/air_castle/airslash.json`).
    #[must_use]
    pub fn highest_party_agility(&self) -> u8 {
        self.side(Side::Party)
            .filter(|f| !f.stats.is_out())
            .map(|f| f.stats.agility.battle)
            .fold(0u8, |d1, d0| if d0 as i8 > d1 as i8 { d0 } else { d1 })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::fixtures::zoran_bult;
    use crate::battle::stats::status;

    #[test]
    fn ids_split_at_five_the_way_the_cartridge_compares_them() {
        for index in 1..=5u8 {
            let id = FighterId::new(index).expect("a party id");
            assert_eq!(id.side(), Side::Party, "id {index}");
            assert_eq!(id.slot(), usize::from(index) - 1);
        }
        for index in 6..=9u8 {
            let id = FighterId::new(index).expect("an enemy id");
            assert_eq!(id.side(), Side::Enemy, "id {index}");
        }
        assert_eq!(FighterId::new(0), None, "ids are one-based");
        assert_eq!(FighterId::new(10), None, "nine slots, no more");
    }

    #[test]
    fn the_first_enemy_slot_is_id_six() {
        let mut roster = Roster::new();
        let id = roster.add_enemy(1, &zoran_bult()).expect("slot 1");
        assert_eq!(id.get(), 6, "Fighter_Enemy_1 is $FFFF4540, the sixth slot");
        assert_eq!(id.slot(), 5, "and the sixth slot is index 5");
        assert_eq!(roster.add_enemy(1, &zoran_bult()), None, "already occupied");
        assert_eq!(roster.add_enemy(5, &zoran_bult()), None, "four enemy slots");
        assert_eq!(
            roster.add_enemy(0, &zoran_bult()),
            None,
            "slots are one-based"
        );
    }

    #[test]
    fn highest_party_agility_ignores_the_dead_but_not_the_asleep() {
        let mut roster = Roster::new();
        let mut fast = Stats::from_enemy(&zoran_bult());
        fast.agility.battle = 40;
        let mut slow = Stats::from_enemy(&zoran_bult());
        slow.agility.battle = 10;

        roster.add_party_member(0, "fast".into(), fast);
        roster.add_party_member(1, "slow".into(), slow);
        assert_eq!(roster.highest_party_agility(), 40);

        // Asleep still counts — the mask is $44, not $6E.
        let sleeper = FighterId::new(1).expect("id 1");
        roster.get_mut(sleeper).expect("present").stats.status = status::ASLEEP;
        assert_eq!(roster.highest_party_agility(), 40);

        // Dead does not.
        roster.get_mut(sleeper).expect("present").stats.status = status::DEAD;
        assert_eq!(roster.highest_party_agility(), 10);

        // An empty party yields zero rather than panicking.
        assert_eq!(Roster::new().highest_party_agility(), 0);
    }

    #[test]
    fn an_agility_of_128_or_more_reads_as_negative() {
        let mut roster = Roster::new();
        for agility in [255u8, 128, 40] {
            let mut stats = Stats::from_enemy(&zoran_bult());
            stats.agility.battle = agility;
            roster.add_party_member(0, "member".into(), stats);
        }
        assert_eq!(roster.highest_party_agility(), 40);
        let mut fast = Roster::new();
        let mut stats = Stats::from_enemy(&zoran_bult());
        stats.agility.battle = 200;
        fast.add_party_member(0, "only".into(), stats.clone());
        assert_eq!(
            fast.highest_party_agility(),
            0,
            "nothing beats the moveq #0"
        );
        stats.agility.battle = 127;
        fast.add_party_member(1, "edge".into(), stats);
        assert_eq!(fast.highest_party_agility(), 127);
    }

    #[test]
    fn the_target_cursor_starts_on_the_first_living_enemy() {
        let mut roster = Roster::new();
        roster.add_enemy(1, &zoran_bult());
        roster.add_enemy(2, &zoran_bult());
        assert_eq!(roster.first_living(Side::Enemy).map(|i| i.get()), Some(6));

        let first = FighterId::new(6).expect("id 6");
        roster.get_mut(first).expect("present").stats.status = status::DEAD;
        assert_eq!(
            roster.first_living(Side::Enemy).map(|i| i.get()),
            Some(7),
            "the cursor skips a corpse"
        );
        assert!(roster.any_alive(Side::Enemy));
        assert!(!roster.any_alive(Side::Party), "nobody was added");
    }
}
