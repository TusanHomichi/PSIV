//! Resolving one fighter's action.
//!
//! The order of rolls inside an action is part of the behaviour, not an
//! implementation detail. The cartridge does **every hit roll first**
//! (`loc_B6A2`, `$00B6A2`, fills all nine `Fighters_Hit_Flags` before anything
//! is damaged) and only then walks the targets doing damage
//! (`Fighter_TakeDamage` per fighter). This module keeps that order, so a
//! multi-target swing draws two hit rolls and then two sixteen-draw damage
//! rolls, never interleaved.
//!
//! # Two attackers draw the hit pass twice
//!
//! `Character_Attack` (`ps4.asm:13018`) runs `loc_B6A2` as the Attack command
//! initialises, and for Alys and Kyra that is not the pass that counts: their
//! action routine `CharAttack_AlysKyra` (`ps4.asm:13958`) dispatches
//! `AlysKyraAttack_Init` (`ps4.asm:13975`), whose first instruction is a second
//! `jsr loc_B6A2` (`ps4.asm:13976`), in the same frame and still before any
//! damage. `loc_B6A2` presets all nine flags to `$FF` and re-fills them, so the
//! **second** pass's verdicts are the ones `Fighter_TakeDamage`
//! (`ps4.asm:3564-3571`) reads. The first pass is drawn and thrown away — see
//! [`takes_second_hit_pass`] for the attacker set and [`SECOND_HIT_PASS_CHARACTERS`]
//! for why it is exactly those two.

use super::chances::{PHYSICAL, Verdict, calculate_chances, calculate_chances_with_hooks};
use super::damage::{calculate_damage_with_hooks, clamp_damage};
use super::event::{BattleEvent, Skipped};
use super::fighters::{FighterId, Roster, Side};
use super::formula_hooks::{BattleFormulaHooks, DamageDecision};
use super::records::{BattleData, BattleDataError, ItemKind};
use super::retarget::AimSource;
use super::rng::Rolls;
use super::stats::Stats;
use super::tables::WEAPON_ELEMENT_SENTINEL;

#[cfg(test)]
#[path = "attack_status_tests.rs"]
mod status_tests;

#[cfg(test)]
#[path = "action_second_pass_tests.rs"]
mod second_pass_tests;

#[cfg(test)]
#[path = "action_retarget_tests.rs"]
mod retarget_tests;

/// How far an attack reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Reach {
    /// One enemy — weapon types 1 and 3, and every enemy's plain attack.
    Single,
    /// Every living enemy — weapon types 2 and 4.
    All,
}

/// `Battle_AttackCommand`'s weapon check — `ps4.asm:2235`.
///
/// The right hand decides unless it holds something that is not a weapon, in
/// which case the left hand does; if neither is a weapon there is no Attack
/// command at all. A shield contributes its bonuses and nothing else.
///
/// # Errors
/// [`BattleDataError::UnknownItem`] when a hand holds an id the data does not
/// define.
pub fn weapon_reach(stats: &Stats, data: &BattleData) -> Result<Option<Reach>, BattleDataError> {
    for hand in [stats.equipment[0], stats.equipment[1]] {
        if hand == 0 {
            continue;
        }
        let kind = data.item(hand)?.kind;
        if kind.is_multi_target() {
            return Ok(Some(Reach::All));
        }
        if kind.is_weapon() {
            return Ok(Some(Reach::Single));
        }
        // Not a weapon: fall through to the other hand, exactly as the two
        // `loc_1618` / `loc_1682` branches do.
    }
    Ok(None)
}

/// The element factor a character's swing presents against `target`.
///
/// `Character_DamageEnemy` (`$00277A`) reads each hand's weapon element, looks
/// the target's resistance to it up, and keeps the **larger** of the two — so
/// dual-wielding takes whichever element the target is worse against.
///
/// # A ratified bug fix
///
/// Retail reads a *shield's* element byte as if it were a weapon's, so the
/// off-hand shield can change what element your sword swings with. That is the
/// shield-element read in `docs/source-notes/README.md` "Deliberate fixes to
/// retail battle bugs", listed there as a fix rather than a quirk to keep.
/// Shields are skipped here.
///
/// # Errors
/// [`BattleDataError::UnknownItem`] for an undefined equipment id.
pub fn character_element_factor(
    attacker: &Stats,
    target: &Stats,
    data: &BattleData,
) -> Result<u16, BattleDataError> {
    let mut factor = 0u16;
    for hand in [attacker.equipment[0], attacker.equipment[1]] {
        if hand == 0 {
            continue;
        }
        let item = data.item(hand)?;
        if item.kind == ItemKind::Shield {
            continue;
        }
        let hand_factor = u16::from(target.element_factor(item.element).unwrap_or(0));
        factor = factor.max(hand_factor);
    }
    Ok(factor)
}

/// The element factor an ability presents, resolving the physical-skill
/// fallback.
///
/// An ability record's byte 5 is normally an element id the target resists
/// directly. At [`WEAPON_ELEMENT_SENTINEL`] and above it means "this is a
/// physical skill — use the attacker's weapons instead", and `loc_26F8`
/// (`ps4.asm:3814`) then runs the same larger-of-the-two-hands rule that a
/// plain attack does. Crosscut is the obvious example: element `$10`, so a
/// Crosscut swung with a fire sword is a fire attack.
///
/// This is the function to call when an element id came out of an ability
/// record. [`element_offset`](crate::battle::element_offset) deliberately
/// refuses the sentinel rather than guessing.
///
/// # Errors
/// [`BattleDataError::UnknownItem`] for an undefined equipment id.
pub fn ability_element_factor(
    attacker: &Stats,
    target: &Stats,
    element_id: u8,
    data: &BattleData,
) -> Result<u16, BattleDataError> {
    if element_id >= WEAPON_ELEMENT_SENTINEL {
        return character_element_factor(attacker, target, data);
    }
    Ok(u16::from(target.element_factor(element_id).unwrap_or(0)))
}

/// The element factor an enemy's plain attack presents.
///
/// The enemy record's attack element lives in the `curr_tp` slot
/// (`ps4.asm:11952`), which is why [`Stats::curr_tp`] means something different
/// on the two sides.
#[must_use]
pub fn enemy_element_factor(attacker: &Stats, target: &Stats) -> u16 {
    let element = attacker.curr_tp as u8;
    u16::from(target.element_factor(element).unwrap_or(0))
}

/// The bonus a critical hit adds: `moveq #0, d4 / move.b d1, d4 / lsr.w #2, d4`.
///
/// The `moveq` clears `d4` and the `move.b` writes only its low byte, so the
/// quarter is taken on the attack power's **low byte**:
/// `(attack & 0x00FF) >> 2`. An attack power of 279 contributes 5, not 69 —
/// the high byte is dropped before the shift, not after it.
///
/// Both paths that can land a critical transcribe those three instructions —
/// `Enemy_DamageCharacter` (`ps4.asm:3789-3790`) and the party's `loc_27A4`
/// (`ps4.asm:3970-3971`) — which is why this one function owns the rule and
/// both damage paths call it.
///
/// Note it is the **attack power**, not the damage, that gets quartered — and
/// the damage formula then doubles it before the element multiply.
#[must_use]
pub const fn critical_bonus(attack: u16) -> u16 {
    (attack & 0x00FF) >> 2
}

/// Who an attack lands on, and what the hit roll said about each.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HitPass {
    /// One entry per target, in id order.
    pub verdicts: Vec<(FighterId, Verdict)>,
}

/// `loc_B6A2` (`$00B6A2`) — roll the hit flags for every target.
///
/// One [`calculate_chances`] roll per living target: the actor's
/// `dexterity_battle` against the target's `agility_battle`, with the physical
/// constants. Absent or dead slots are written off as `$FF` **without** a roll,
/// which is why a multi-target swing costs one roll per surviving enemy rather
/// than a fixed four.
///
/// A multi-target swing demotes a rolled critical to a normal hit
/// (`loc_B754`): `smi ($FFFFEE49).w` records that the target index was
/// negative and the demotion keys off it.
pub fn roll_hits(
    roster: &Roster,
    actor: FighterId,
    targets: &[FighterId],
    multi_target: bool,
    rolls: &mut impl Rolls,
) -> HitPass {
    roll_hits_with_hooks::<dyn BattleFormulaHooks>(
        roster,
        actor,
        targets,
        multi_target,
        rolls,
        None,
    )
}

pub(super) fn roll_hits_with_hooks<H: BattleFormulaHooks + ?Sized>(
    roster: &Roster,
    actor: FighterId,
    targets: &[FighterId],
    multi_target: bool,
    rolls: &mut impl Rolls,
    mut hooks: Option<&mut H>,
) -> HitPass {
    let dexterity = roster.get(actor).map_or(0, |f| f.stats.dexterity.battle);

    let mut verdicts = Vec::with_capacity(targets.len());
    for target in targets {
        // `tst.w (a0)` and `status & $44` (`ps4.asm:17516-17522`): an empty
        // object and an out fighter both take `$FF` without a roll.
        let Some(fighter) = roster.get(*target).filter(|f| f.is_alive()) else {
            continue;
        };
        let (scale, miss, crit) = PHYSICAL;
        let raw = calculate_chances_with_hooks(
            i16::from(dexterity),
            i16::from(fighter.stats.agility.battle),
            scale,
            miss,
            crit,
            rolls,
            hooks.as_deref_mut(),
        );
        let verdict = if multi_target && raw == Verdict::Critical {
            Verdict::Normal
        } else {
            raw
        };
        verdicts.push((*target, verdict));
    }
    HitPass { verdicts }
}

/// One target's verdict in a physical hit pass: the `PHYSICAL` chance kernel
/// on the attacker's dexterity and the target's agility, with a critical
/// demoted to a normal hit when the swing reaches several targets.
pub fn hit_verdict(
    dexterity: i16,
    agility: i16,
    multi_target: bool,
    rolls: &mut impl Rolls,
) -> Verdict {
    let (scale, miss, crit) = PHYSICAL;
    let verdict = calculate_chances(dexterity, agility, scale, miss, crit, rolls);
    if multi_target && verdict == Verdict::Critical {
        Verdict::Normal
    } else {
        verdict
    }
}

/// The `Character_Stats` indices whose Attack animation re-runs the hit pass.
///
/// `Character_AttackActionOffs` (`ps4.asm:13056-13068`) is indexed by
/// `fighter_id - 1` and dispatched at `ps4.asm:13044-13050`. Two of its eleven
/// entries point at `CharAttack_AlysKyra`: the second (Alys, `fighter_id` 2)
/// and the tenth (Kyra, `fighter_id` 10), which are `Character_Stats` indices
/// 1 and 9. The routine they reach forces `Current_Target_Index` to `$FFFF`
/// (`ps4.asm:13959`) and calls `AlysKyraAttack_Init`, and it is that
/// call — not the weapon, not the command — that runs `loc_B6A2` a second time.
///
/// Nothing else can reach it. A technique, skill, item or combo is a different
/// fighter routine (`Character_DoTech`, `Character_DoSkill`, `Character_DoItem`
/// and `Character_DoCombo`, `ps4.asm:1043-1050`), so `Character_Attack` — and
/// with it the first pass — never runs for them; each of those chains runs
/// `loc_B6A2` once (the shared step `loc_9848`, `ps4.asm:14964`). Weapon type
/// picks the reach and which of `AlysKyraAttack_Init`'s animation frames load
/// (`ps4.asm:13986-14002`), never the routine.
pub const SECOND_HIT_PASS_CHARACTERS: [u8; 2] = [1, 9];

/// Whether this attacker's swing draws `loc_B6A2` twice.
///
/// True for Alys and Kyra only (see [`SECOND_HIT_PASS_CHARACTERS`]), whatever
/// weapon they hold: `AlysKyraAttack_Init`'s second `jsr loc_B6A2`
/// (`ps4.asm:13976`) is unconditional. Enemies are never party characters, so a
/// plain enemy attack keeps its single pass (`Enemy_Attack` → `loc_D09E`,
/// `ps4.asm:19138`, `ps4.asm:19200-19201`).
#[must_use]
pub fn takes_second_hit_pass(roster: &Roster, actor: FighterId) -> bool {
    roster
        .get(actor)
        .and_then(|fighter| fighter.character)
        .is_some_and(|character| SECOND_HIT_PASS_CHARACTERS.contains(&character))
}

/// Which living fighters an attack from `actor` can reach.
///
/// # A swing whose commanded enemy has fallen
///
/// A party member's swing is aimed at command time: the round's own turn pass
/// copies `Character_Command_Data`'s target cell into `Current_Target_Index`
/// (`ps4.asm:8050-8053`) before the attack routine runs. `loc_5A98` then checks
/// the aimed slot. An occupied slot whose `status & $C4` is clear keeps the aim
/// and returns **without a roll** (`ps4.asm:8330-8337`); a whole-side attack is
/// left at the `$FFFF` `Battle_AttackCommand` writes for it
/// (`ps4.asm:8464`, and the negative index short-circuits at
/// `ps4.asm:8326-8327`); anything else - the slot empty, or the fighter dead,
/// android-dead or transient - re-aims the swing at the enemy with the largest
/// `max_hp - curr_hp`, which is the loop a swing's own kind selects
/// (`loc_5C8A` -> `loc_5CA2` index 0, `ps4.asm:8515`, `8523-8524`). That whole
/// rule is [`retarget::single_target`], which every single-target command in
/// this module, `technique`, `skill`, `item` and `vehicle_attack` shares; see
/// its module note for the mirrored smallest-deficit loop the abilities take.
///
/// A swing is the one command whose aim can be absent: an `intended` of `None`
/// is this port's own default cursor, not a cartridge state, and it names the
/// first living enemy - alive by construction, so the owner keeps it exactly as
/// a commanded one would be.
///
/// The character-target arm an enemy attacker uses is not here: `loc_5ACE`'s
/// `d1 <= 5` branch is the weighted party draw
/// (`loc_56F0` / `Enemy_TargetCharacter`, `ps4.asm:8341-8343`), which
/// [`crate::battle::take_turn`] makes before the action runs, so this function
/// sees an enemy's target already alive. A stale character-side aim that still
/// reaches it is not a swing's to hit, and the reach filter below answers
/// "nothing".
#[must_use]
pub fn candidate_targets(
    roster: &Roster,
    actor: FighterId,
    intended: Option<FighterId>,
    reach: Reach,
    rolls: &mut impl Rolls,
) -> Vec<FighterId> {
    aimed_targets(roster, actor, intended, reach, AimSource::Commanded, rolls)
}

/// [`candidate_targets`] for an aim from `source`: an AUTO-battle swing's aim
/// was already scanned this turn ([`AimSource::Scanned`]).
pub(super) fn aimed_targets(
    roster: &Roster,
    actor: FighterId,
    intended: Option<FighterId>,
    reach: Reach,
    source: AimSource,
    rolls: &mut impl Rolls,
) -> Vec<FighterId> {
    let opposing = actor.side().opposing();
    match reach {
        Reach::All => roster.living(opposing).map(|f| f.id).collect(),
        Reach::Single => {
            // The cursor holds whatever was chosen at command time; if that
            // fighter is no longer standing, the cartridge's own scan re-aims.
            intended
                .or_else(|| roster.first_living(opposing))
                .and_then(|commanded| {
                    super::retarget::turn_target(
                        roster,
                        commanded,
                        super::retarget::Deficit::Largest,
                        source,
                        rolls,
                    )
                })
                .filter(|chosen| {
                    chosen.side() == opposing
                        && roster
                            .get(*chosen)
                            .is_some_and(super::fighters::Fighter::is_alive)
                })
                .into_iter()
                .collect()
        }
    }
}

/// Resolves one attack end to end, mutating the roster.
///
/// Appends to `events` and returns the fighters that died, in resolution order.
///
/// A vehicle fighter's Attack is command 6, whose routine is `loc_AF9C` rather
/// than `Character_Attack`; it resolves through
/// [`resolve_vehicle_attack`](super::vehicle_attack::resolve_vehicle_attack) and
/// never reaches the weapon check below. See that module for the rule.
///
/// # Errors
/// Propagates equipment lookups.
pub fn resolve_attack(
    roster: &mut Roster,
    actor: FighterId,
    intended: Option<FighterId>,
    data: &BattleData,
    rolls: &mut impl Rolls,
    events: &mut Vec<BattleEvent>,
) -> Result<Vec<FighterId>, BattleDataError> {
    resolve_aimed_attack(
        roster,
        actor,
        (intended, AimSource::Commanded),
        data,
        rolls,
        events,
    )
}

/// [`resolve_attack`] for an aim from `source` ([`AimSource`]).
pub(super) fn resolve_aimed_attack(
    roster: &mut Roster,
    actor: FighterId,
    (intended, source): (Option<FighterId>, AimSource),
    data: &BattleData,
    rolls: &mut impl Rolls,
    events: &mut Vec<BattleEvent>,
) -> Result<Vec<FighterId>, BattleDataError> {
    resolve_aimed_attack_with_hooks::<dyn BattleFormulaHooks>(
        roster,
        actor,
        (intended, source),
        data,
        rolls,
        events,
        None,
    )
}

/// [`resolve_aimed_attack`] with optional mod formula/hook overrides.
pub(super) fn resolve_aimed_attack_with_hooks<H: BattleFormulaHooks + ?Sized>(
    roster: &mut Roster,
    actor: FighterId,
    (intended, source): (Option<FighterId>, AimSource),
    data: &BattleData,
    rolls: &mut impl Rolls,
    events: &mut Vec<BattleEvent>,
    mut hooks: Option<&mut H>,
) -> Result<Vec<FighterId>, BattleDataError> {
    if actor.side() == Side::Party
        && roster
            .get(actor)
            .is_some_and(super::vehicle_attack::is_vehicle_fighter)
    {
        return Ok(super::vehicle_attack::resolve_vehicle_attack_with_hooks(
            roster, actor, intended, rolls, events, hooks,
        ));
    }
    let reach = match actor.side() {
        Side::Party => {
            let stats = &roster.get(actor).expect("the actor is present").stats;
            match weapon_reach(stats, data)? {
                Some(reach) => reach,
                None => {
                    events.push(BattleEvent::TurnSkipped {
                        actor,
                        reason: Skipped::Unarmed,
                    });
                    return Ok(Vec::new());
                }
            }
        }
        // An enemy's plain swing is single-target. Its traced abilities
        // dispatch in `Battle::roll_enemy_ability`; an untraced one falls back
        // to this swing.
        Side::Enemy => Reach::Single,
    };

    let targets = aimed_targets(roster, actor, intended, reach, source, rolls);
    if targets.is_empty() {
        events.push(BattleEvent::TurnSkipped {
            actor,
            reason: Skipped::NoTarget,
        });
        return Ok(Vec::new());
    }

    events.push(BattleEvent::Attacked {
        actor,
        targets: targets.clone(),
    });

    let multi = reach == Reach::All;
    // `Character_Attack` runs the pass for every attacker; Alys's and Kyra's
    // animation routine then runs it again and overwrites all nine flags, so
    // the first pass is drawn for its rolls alone. Both passes are one roll per
    // living target (`loc_B716`, `ps4.asm:17536-17554`), and they come before
    // any damage draw.
    let first = roll_hits_with_hooks(roster, actor, &targets, multi, rolls, hooks.as_deref_mut());
    let pass = if takes_second_hit_pass(roster, actor) {
        roll_hits_with_hooks(roster, actor, &targets, multi, rolls, hooks.as_deref_mut())
    } else {
        first
    };

    let attack = roster.get(actor).map_or(0, |f| f.stats.attack.battle);
    let mut died = Vec::new();
    let mut hit_targets = Vec::new();

    for (target, verdict) in pass.verdicts {
        if verdict == Verdict::Miss {
            if let Some(fighter) = roster.get(target) {
                fighter.report_miss(actor, events);
            }
            continue;
        }
        hit_targets.push(target);
        // `Character_DamageEnemy`'s ability test (`ps4.asm:3945-3946`, the
        // retail arm of its `if bugfixes` pair; the bugfix arm is `3915-3916`):
        // a plain party attack that lands marks the enemy. It is a *hit* that
        // reaches it: `Fighter_TakeDamage` returns before
        // `Figher_DamageCheckActor` when the slot's `Fighters_Hit_Flags` byte is
        // negative (`tst.b (a0,d0.w) / bmi.s`, `ps4.asm:3571-3572`), and a
        // missed slot's byte is `$FF`. Two BloodSaber captures
        // (`replay_fixtures/arc_motavia/formation_1C6_*`) are the evidence: the
        // party misses it for rounds and its `PhysicalAtkReceived` DEBAN never
        // fires.
        if actor.side() == Side::Party
            && target.side() == Side::Enemy
            && let Some(fighter) = roster.get_mut(target)
        {
            fighter.reaction_flags |= super::fighters::reaction::PHYSICAL;
        }

        let element = {
            let attacker_stats = &roster.get(actor).expect("actor present").stats;
            let target_stats = &roster.get(target).expect("target present").stats;
            match actor.side() {
                Side::Party => character_element_factor(attacker_stats, target_stats, data)?,
                Side::Enemy => enemy_element_factor(attacker_stats, target_stats),
            }
        };
        let defence = roster.get(target).map_or(0, |f| f.stats.defence.battle);
        let bonus = if verdict == Verdict::Critical {
            critical_bonus(attack)
        } else {
            0
        };

        let decision = calculate_damage_with_hooks(
            attack,
            defence,
            element,
            bonus,
            rolls,
            hooks.as_deref_mut(),
        );
        let DamageDecision::Apply(raw_damage) = decision else {
            continue;
        };
        let damage = clamp_damage(raw_damage);
        // `sub.w d1, curr_hp(a0)` — the stored value is allowed to go negative,
        // which is why a comparator reading enemy HP unsigned sees 65534.
        let fighter = roster.get_mut(target).expect("target present");
        if fighter.apply_damage(actor, verdict, damage, events) {
            died.push(target);
        }
    }

    // Battle_DoAttackEffect runs after all damage/death reactions. A plain
    // enemy attack can inflict poison or paralysis; every extracted nonzero
    // attack_status uses one of these two effects. Skills take another path.
    if actor.side() == Side::Enemy {
        for target in hit_targets {
            resolve_enemy_attack_status(roster, actor, target, rolls, events);
        }
    }

    Ok(died)
}

fn resolve_enemy_attack_status(
    roster: &mut Roster,
    actor: FighterId,
    target: FighterId,
    rolls: &mut impl Rolls,
    events: &mut Vec<BattleEvent>,
) {
    use super::stats::status;
    let Some(attacker) = roster.get(actor) else {
        return;
    };
    let effect = attacker.stats.max_tp;
    let bit = match effect {
        27 => status::POISONED,
        28 => status::PARALYZED,
        _ => return,
    };
    let strength = i16::from(attacker.stats.strength.battle);
    let Some(fighter) = roster.get_mut(target).filter(|f| f.is_alive()) else {
        return;
    };
    if fighter.stats.status & bit != 0 {
        return;
    }
    // AbilityEffect_Poison/Paralyze both pass $48 (poison property).
    // Effect_DoPhysicalAttack compares strength against strength, miss <=$70.
    let verdict = calculate_chances(
        strength,
        i16::from(fighter.stats.strength.battle),
        i16::from(fighter.stats.element_factor(13).unwrap_or(0)),
        0x70,
        effect as i16,
        rolls,
    );
    if verdict == Verdict::Miss {
        return;
    }
    fighter.stats.status |= bit;
    if bit == status::PARALYZED {
        fighter.stats.status &= !status::ASLEEP;
        fighter.stats.agility.battle = 1;
        fighter.stats.dexterity.battle = 1;
    }
    events.push(BattleEvent::StatusInflicted {
        actor,
        target,
        status: bit,
    });
}

#[cfg(test)]
#[path = "action_tests.rs"]
mod tests;
