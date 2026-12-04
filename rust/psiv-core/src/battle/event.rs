//! The timeline a resolved round emits.
//!
//! A round is resolved **atomically**: the engine runs the whole thing and
//! hands back an ordered list of what happened. Presentation replays that list
//! at whatever pace it likes, and the oracle compares end-of-round state rather
//! than per-frame RAM — which is the only comparison available anyway, because
//! on hardware the HP subtraction happens inside the animation state machine
//! (`FighterShowDamage_DecreaseHP` is reached from a fighter routine, not from
//! the turn engine).
//!
//! Events carry enough for a renderer to stage the round without re-deriving
//! anything: who acted, what each roll decided, how much damage landed, and
//! what the target had left afterwards.

use super::chances::Verdict;
use super::fighters::FighterId;
use super::order::Priority;
use super::vehicle_skill::VehicleSkillEffectKind;

/// How a battle finished.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Outcome {
    /// Every enemy is out.
    Victory,
    /// Every party member is out.
    Defeat,
    /// The party ran.
    Escaped,
    /// An enemy object returned directly to the field, without a victory,
    /// defeat or escape epilogue (the first Zio encounter).
    ScriptedExit,
}

/// The scripted turns of the boss routines that do not roll an ability:
/// `EnemyAttack_Zio3`'s five, controlled by `$FFFFEE98`, and Dark Force 1's
/// latch-gated first action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirstZioAction {
    /// Object $908, ability $6B.
    MagicBarrier,
    /// Object $90C, no ability dispatch or damage.
    Invocation,
    /// An empty turn between the two Nightmare objects.
    Pause,
    /// Object $910, ability $53; presentation only in this encounter.
    Nightmare,
    /// Object $914 returns to the field without invoking effect $2C.
    BlackWave,
    /// Dark Force 1's first action (`EnemyAttack_DarkForce1`, `ps4.asm:20031-20038`):
    /// the scripted-battle latch is raised, so the routine clears the rolled
    /// ability and loads object `$818` (`loc_32344`, `ps4.asm:64872`), a
    /// presentation-only charge-up that requests nothing.
    DarkForceCharge,
    /// Dark Force 2's first action (`EnemyAttack_DarkForce2`,
    /// `ps4.asm:19971-19977`): the latch is raised, so the routine clears the
    /// rolled ability and `Current_Target_Index` and loads object `$83C`
    /// (`loc_3161C`, `ps4.asm:63924`), which scrolls the boss's plane in and
    /// requests nothing.
    DarkForceReveal,
    /// Profound Darkness 1's first action (`EnemyAttack_ProfoundDarkness1`,
    /// `ps4.asm:19824-19830`): the latch is raised, so the routine clears the
    /// rolled ability and `Current_Target_Index` and loads object `$864`
    /// (`loc_30376`, `ps4.asm:62647`) - a palette fade and the `$868` raster
    /// wave (`loc_30734`, 62874) that runs for the rest of the battle. No
    /// request, no effect call, no `UpdateRNGSeed2`.
    ProfoundDarknessRise,
    /// The carnivorous trees' first action (`EnemyAttack_CarnivorousTree`,
    /// `ps4.asm:20102-20110`): the latch is raised, so the routine clears
    /// `Current_Target_Index` and loads object `$808` (`loc_27706`,
    /// `ps4.asm:52501`), which redraws the three trees and sets
    /// `StatusParalyzed` on the stats of `Fighter_Enemy_1`..`3`
    /// (`ps4.asm:52551-52555`). No request, no effect call, no
    /// `UpdateRNGSeed2`.
    TreesTakeRoot,
}

/// Why a queued fighter did nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Skipped {
    /// It died earlier in the same round, after the queue was built.
    Dead,
    /// A status in the `$6E` mask landed on it after the queue was built.
    Incapacitated,
    /// It had no living target left.
    NoTarget,
    /// A character with no weapon in either hand has no Attack command
    /// (`Battle_AttackCommand`'s `loc_1682`).
    Unarmed,
    /// Revived, reseated or woken by AROWS this round: retail's transient
    /// status bit 7 ([`super::fighters::Fighter::transient`]).
    JustRevived,
}

/// One thing that happened, in resolution order.
///
/// Deliberately not `#[non_exhaustive]`: downstream presentation matches are
/// exhaustive on purpose so that a new event has to be narrated where it is
/// rendered, instead of quietly becoming a runtime "unhandled event" string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BattleEvent {
    /// FEEVE's byte-indexed write (ps4.asm:9265-9276), including the shadow.
    ResistanceChanged {
        /// Caster.
        actor: FighterId,
        /// Recipient.
        target: FighterId,
        /// One-based element slot.
        element: u8,
        /// The odd byte is the saved property rather than the live property.
        shadow: bool,
        /// Property after the write.
        value: u8,
    },
    /// AROWS clears sleep in all eleven character records, including members
    /// outside this battle (loc_39494, ps4.asm:74439-74448).
    CharacterSleepCleared,
    /// ATARAXIA restores TP rather than HP (ps4.asm:4649-4656).
    TpRestored {
        /// Skill user.
        actor: FighterId,
        /// TP recipient.
        target: FighterId,
        /// Actual TP restored.
        amount: u16,
        /// TP after restoration.
        remaining_tp: u16,
    },
    /// Psycho Wand's object reloads the enemy records after changing the
    /// first formation entry from invulnerable Zio to vulnerable Zio.
    EnemyStatsReloaded {
        /// Party member using the wand.
        actor: FighterId,
        /// Formation slot whose stats were reloaded.
        fighter: FighterId,
        /// Record now occupying that slot.
        enemy_id: u16,
        /// Reloaded display name.
        name: String,
        /// Reloaded HP. Object occupancy is unchanged by this operation.
        hp: u16,
    },
    /// One stage of the first Zio encounter's object-driven sequence.
    FirstZioAction {
        /// Acting enemy.
        actor: FighterId,
        /// Object-side stage.
        action: FirstZioAction,
        /// Black Wave selects Alys by character identity, then falls back
        /// to the first occupied party slot. Other stages clear the target.
        target: Option<FighterId>,
    },
    /// A successful enemy physical-attack effect changed a status bit.
    StatusInflicted {
        /// Attacker.
        actor: FighterId,
        /// Recipient.
        target: FighterId,
        /// Newly applied status bit (poison or paralysis).
        status: u8,
    },
    /// An enemy executes an implemented object-side ability.
    EnemySkillUsed {
        /// Acting enemy.
        actor: FighterId,
        /// One-based enemy skill id.
        skill: u8,
        /// Cartridge display name.
        name: String,
    },
    /// Fission replaces a defeated neighbor from its original formation data.
    EnemyReplenished {
        /// Enemy using Fission.
        actor: FighterId,
        /// Restored formation slot.
        fighter: FighterId,
        /// The restored enemy's record id.
        enemy_id: u16,
        /// Display name.
        name: String,
        /// Full restored HP.
        hp: u16,
    },
    /// Fusion (`BattleObj_Fusion`, `ps4.asm:35675`) cleared every enemy slot and
    /// seated one new enemy from its own formation data in slot 1.
    EnemiesFused {
        /// The Zol slug whose turn it was.
        actor: FighterId,
        /// Every enemy slot the object cleared, in slot order.
        removed: Vec<FighterId>,
        /// The slot the new enemy took.
        fighter: FighterId,
        /// The new enemy's record id.
        enemy_id: u16,
        /// The formation position byte the new enemy stands on (`$14` in
        /// `loc_1A2F4`, `ps4.asm:35847`), which places its body exactly as a
        /// formation's own position byte does.
        position: u8,
        /// Display name.
        name: String,
        /// Full HP of the new enemy.
        hp: u16,
        /// Its battle agility, the one stat cell the oracle's effect columns
        /// log for enemies that a fresh `Battle_FillEnemyStats` changes.
        agility: u8,
    },
    /// An actor activated an item from equipment or shared inventory.
    ItemUsed {
        /// Acting fighter.
        actor: FighterId,
        /// Cartridge item id.
        item: u8,
        /// Display name.
        name: String,
        /// Whether a disposable inventory item was removed.
        consumed: bool,
    },
    /// An invalid item command spent nothing and produced no effect.
    ItemRejected {
        /// Acting fighter.
        actor: FighterId,
        /// Requested item id.
        item: u8,
        /// Rejection reason.
        reason: super::item::ItemRejection,
    },
    /// A valid item use produced no change for this recipient.
    ItemIneffective {
        /// Acting fighter.
        actor: FighterId,
        /// Selected recipient.
        target: FighterId,
    },
    /// A paid technique produced no change for this recipient.
    TechniqueIneffective {
        /// Acting fighter.
        actor: FighterId,
        /// Selected recipient.
        target: FighterId,
    },
    /// An effect removed one or more status flags.
    StatusRestored {
        /// Acting fighter.
        actor: FighterId,
        /// Recipient.
        target: FighterId,
        /// Flags removed by this effect.
        removed: u8,
    },
    /// A downed fighter returned to combat.
    Revived {
        /// Acting fighter.
        actor: FighterId,
        /// Recipient.
        target: FighterId,
        /// HP after revival.
        remaining_hp: u16,
    },
    /// An effect restored a recipient's unbuffed combat stats/resistances.
    StatsRestored {
        /// Acting fighter.
        actor: FighterId,
        /// Recipient.
        target: FighterId,
    },
    /// A character spent one use of a learned skill.
    SkillUsed {
        /// Actor.
        actor: FighterId,
        /// Cartridge skill id.
        skill: u8,
        /// Pack display name.
        name: String,
        /// Uses remaining in the matching learned slot.
        remaining: u8,
    },
    /// A skill could not execute; it never becomes a physical attack.
    SkillRejected {
        /// Actor.
        actor: FighterId,
        /// Requested skill id.
        skill: u8,
        /// Failure reason. A weapon missing at execution follows payment,
        /// just as the retail Character_DoSkill checks it after loc_9C2C.
        reason: super::skill::SkillRejection,
    },
    /// The target already has a status that excludes this skill's effect.
    SkillIneffective {
        /// Actor.
        actor: FighterId,
        /// Recipient.
        target: FighterId,
    },
    /// An effect put a target to sleep.
    FellAsleep {
        /// Actor.
        actor: FighterId,
        /// Recipient.
        target: FighterId,
    },
    /// End-of-round recovery cleared both sleep flags and restored agility.
    WokeUp {
        /// Fighter that woke.
        fighter: FighterId,
    },
    /// Enemy paralysis expires at round end, without a random draw.
    ParalysisCleared {
        /// Enemy that recovered.
        fighter: FighterId,
    },
    /// A validated technique consumed TP when its actor's turn arrived.
    TechniqueUsed {
        /// Caster.
        actor: FighterId,
        /// Cartridge technique id.
        technique: u8,
        /// Pack display name.
        name: String,
        /// TP after paying the cost.
        remaining_tp: u16,
    },
    /// Two to four consecutive party Tech/Skill turns combined into a retail
    /// Combination Attack (`Character_DoCombo`, `ps4.asm:16493`).
    ComboUsed {
        /// Lead participant (first in turn order).
        actor: FighterId,
        /// All participants in turn order (2..=4 fighters, starting with `actor`).
        participants: Vec<FighterId>,
        /// Remaining TP for each participant whose contribution was a technique.
        tp_after: Vec<(FighterId, u16)>,
        /// One-based combo id (`1..=14`).
        combo: u8,
        /// Cartridge display name from `ComboNames`.
        name: String,
    },
    /// A technique could not execute. Invalid orders spend nothing; sealing
    /// after selection is reported after `TechniqueUsed` has charged TP.
    TechniqueRejected {
        /// Caster.
        actor: FighterId,
        /// Requested id.
        technique: u8,
        /// Reason the command could not execute.
        reason: super::technique::TechniqueRejection,
    },
    /// A successful healing effect, capped by the target's maximum HP.
    Healed {
        /// Caster.
        actor: FighterId,
        /// Recipient.
        target: FighterId,
        /// HP actually restored.
        amount: u16,
        /// HP after healing.
        remaining_hp: u16,
    },
    /// A support technique changed a battle-only stat.
    StatChanged {
        /// Caster.
        actor: FighterId,
        /// Recipient.
        target: FighterId,
        /// Stat changed.
        stat: super::technique::TechniqueStat,
        /// New value.
        value: u16,
    },
    /// The battle opened. Emitted once, before any round.
    Started {
        /// What the opening roll decided.
        priority: Priority,
        /// The enemies, in slot order.
        enemies: Vec<FighterId>,
    },
    /// A round began, with the queue the ordering pass produced.
    RoundBegan {
        /// One-based round number.
        round: u16,
        /// Fighters in the order they will act.
        order: Vec<FighterId>,
    },
    /// The party tried to run and got away.
    Escaped,
    /// The party tried to run and did not. The enemies get the round to
    /// themselves — `Battle_RunFailMsg` sets `Battle_Priority` to `$FF`.
    EscapeFailed,
    /// A queued fighter did nothing.
    TurnSkipped {
        /// Who.
        actor: FighterId,
        /// Why.
        reason: Skipped,
    },
    /// A fighter swung.
    Attacked {
        /// Who.
        actor: FighterId,
        /// Everyone in the swing's path, in id order. More than one means a
        /// type-2 or type-4 weapon.
        targets: Vec<FighterId>,
    },
    /// A fighter took the Defend command: physical resistance until the round
    /// ends.
    Defended {
        /// Who.
        actor: FighterId,
    },
    /// A mounted vehicle consumed one saved use from the use slot its
    /// selected skill sits in.
    VehicleSkillUsed {
        /// Who selected the skill.
        actor: FighterId,
        /// One-based vehicle skill id.
        skill: u8,
        /// Uses left in the battle copy after the decrement.
        remaining: u8,
    },
    /// A vehicle-skill command named a skill that the mounted member's battle
    /// copy does not carry, or whose use slot is empty. The command consumes
    /// no use and does not fall through to a physical attack.
    VehicleSkillRejected {
        /// Who selected the skill.
        actor: FighterId,
        /// One-based vehicle skill id.
        skill: u8,
    },
    /// A valid vehicle skill named an effect that is outside the implemented
    /// retail table. This is deliberately a no-op marker: a vehicle skill must
    /// never masquerade as physical damage.
    VehicleSkillEffectUnavailable {
        /// Who selected the skill.
        actor: FighterId,
        /// One-based vehicle skill id.
        skill: u8,
    },
    /// The proven `VehicleSkillData` dispatcher selected an effect and its
    /// affected targets. Damage skills use the ordinary resolved-damage path;
    /// N-Spher uses the separate death-effect chance and follows this event
    /// with `Died` for each target it kills.
    VehicleSkillEffect {
        /// Who selected the skill.
        actor: FighterId,
        /// One-based vehicle skill id.
        skill: u8,
        /// The retail effect kind.
        effect: VehicleSkillEffectKind,
        /// Targets that accepted the selected effect.
        targets: Vec<FighterId>,
    },
    /// One attacker-target pair resolved.
    Resolved {
        /// Who swung.
        actor: FighterId,
        /// Who was aimed at.
        target: FighterId,
        /// What the hit roll decided. [`Verdict::Miss`] means no damage.
        verdict: Verdict,
        /// Damage dealt after the 1..=999 clamp, `None` on a miss.
        damage: Option<u16>,
        /// The target's HP afterwards, floored at zero. The cartridge lets the
        /// stored value go negative; this reports what a player would see.
        remaining_hp: u16,
    },
    /// An enemy's ability roll landed on an AI arm or ability the port has not
    /// traced.
    ///
    /// The enemy falls back to a plain physical attack. Emitted so a wrong
    /// number can never pass silently for a right one; 53 of the 153 enemy
    /// records carry an all-zero ability list and never reach this.
    UnsupportedAbility {
        /// Who rolled it.
        actor: FighterId,
        /// The enemy-skill id.
        ability: u8,
    },
    /// The rolled ability left the actor's attack routine with nothing to
    /// load, so the actor's turn is spent and nothing happens.
    ///
    /// `EnemyAttack_FloatMine` (`ps4.asm:22675`) has an arm for `$14`
    /// Warning, `$18` Explosion, `$19` Detonation and `$1A` CyanicBomb only.
    /// Every other id reaches the fall-through at `loc_10406`
    /// (`ps4.asm:22781`), which loads no battle object, clears
    /// `Current_Target_Index` and `$24(a4)` — the ability the effect dispatcher
    /// reads — sets `Battle_Routine` to `$16` and drops the actor's
    /// `fighter_routine` from `Enemy_Attack` to `Fighter_DoNothing`
    /// (`subq.w #2, $2(a4)`; the shared `loc_D200` tail does the same for a
    /// real attack).
    ///
    /// `loc_B6A2` then leaves every `Fighters_Hit_Flags` entry at `$FF` ("not
    /// being targeted or miss"), and `Battle_DoAttackEffect` (`ps4.asm:8553`)
    /// finds ability 0 with no hit flag set, so it never reaches
    /// `Ability_GetEffectAndRange` and hands over to `Battle_Routine` `$12`:
    /// no object, no palette or PLC upload, no sound, no message window, no
    /// damage and no status. The `$12`/`$1E` pair spends the usual wait and
    /// advances the turn order, so the actor has acted. Only the two ids the
    /// carriers of that routine can roll without an arm are reachable here:
    /// `$07` Fission2 (50 FloatMine2) and `$17` Waiting (44 FloatMine, 46
    /// VopalSphre, 50 FloatMine2).
    EnemyAbilityWasted {
        /// Who rolled it.
        actor: FighterId,
        /// The enemy-skill id, as rolled.
        ability: u8,
        /// Cartridge display name of the record the roll landed on.
        name: String,
    },
    /// A fighter was defeated or its enemy object was removed.
    ///
    /// EXPLOSION/DETONATION's object clears (ps4.asm:33713-33724 and
    /// 33160-33176) use the existing removal cue without changing cached HP,
    /// status or reward pools. The roster's `active` bit distinguishes them
    /// from an HP-zero defeat; rewards are owned by the damage caller.
    Died {
        /// Who.
        fighter: FighterId,
    },
    /// The round finished and end-of-round restoration ran.
    RoundEnded {
        /// One-based round number.
        round: u16,
    },
    /// Experience and meseta were handed out.
    Rewarded {
        /// The pool both enemies contributed to, saturating at `$FFFF`.
        experience_total: u16,
        /// The per-member share: the pool divided by the living count.
        experience_each: u16,
        /// The meseta pool, added to the party's purse.
        meseta: u16,
        /// Who was alive to collect, in id order.
        recipients: Vec<FighterId>,
    },
    /// `Battle_CheckItemDrop` (`ps4.asm:4831`) awarded an item after victory.
    ItemDropped {
        /// Cartridge item id.
        item: u8,
        /// Display name from the item table.
        name: String,
        /// `true` when added straight to inventory; `false` when the 16-slot
        /// pack was full (`But itempack full!`).
        collected: bool,
    },
    /// A character gained a level.
    LevelUp {
        /// Index into `Character_Stats`.
        character: u8,
        /// The level reached.
        level: u16,
        /// New maximum HP.
        max_hp: u16,
        /// New maximum TP.
        max_tp: u16,
    },
    /// A newly learned technique or skill from the visible level-up sequence.
    LearnedAbility {
        /// Index into `Character_Stats`.
        character: u8,
        /// Display name from the runtime ability catalog.
        name: String,
    },
    /// The battle finished.
    Ended {
        /// How.
        outcome: Outcome,
    },
}

impl BattleEvent {
    /// Apply a character-roster-wide effect beyond the fighters this battle
    /// owns. AROWS' animation clears only bit 3, with no stat restoration
    /// (loc_39494, ps4.asm:74439-74448).
    pub fn apply_character_roster(&self, roster: &mut crate::CharacterRoster) {
        if matches!(self, Self::CharacterSleepCleared) {
            for id in 0..crate::CHARACTER_COUNT {
                if let Some(stats) = roster.get_mut(crate::CharId(id as u8)) {
                    stats.status &= !super::status::ASLEEP;
                }
            }
        }
    }
}
