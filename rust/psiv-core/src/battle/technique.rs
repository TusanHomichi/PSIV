//! Player techniques from the eight-byte cartridge records.
//!
//! Damage: $281E -> $26F8 -> $266C. Healing: $2EC4 -> $2F02.
//! Support effects: AbilityEffectsOffs ($61BE), Effect_DoTechnique ($654A).
//! Damage techniques do not take physical hit/critical rolls ($B75A).
//! Unsupported effects fail before payment; they never become an attack.

use super::fighters::{multi_target_bit, reaction};
use super::player_effect::{self, Effect};
use super::retarget::{self, AimSource};
use super::targeting::target_range;
use super::{BattleData, BattleEvent, FighterId, Roster, Side, Stats, Verdict};
use super::{Rolls, calc_healing, calculate_damage, clamp_damage, status};

#[cfg(test)]
#[path = "technique_tests.rs"]
mod tests;

/// Normalized technique data, owned by the engine rather than its JSON loader.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Technique {
    /// One-based cartridge id.
    pub id: u8,
    /// Cartridge display name.
    pub name: String,
    /// AbilityEffectsOffs index.
    pub effect: u8,
    /// TP charged on execution.
    pub cost: u8,
    /// Byte 2: usability and target mode.
    pub targeting: u8,
    /// Byte 3: damage/healing power or effect miss threshold.
    pub power: u8,
    /// Byte 4: target stat selector.
    pub resistance: u8,
    /// Byte 5: element selector.
    pub element: u8,
}

impl Technique {
    /// Only dispatch effects implemented here, with valid battle parameters.
    #[must_use]
    pub const fn supported(&self) -> bool {
        matches!(self.targeting >> 4, 1 | 3)
            && target_range(self.targeting) <= 9
            && self.resistance <= 7
            && self.element <= 14
            && matches!(self.effect, 1 | 2 | 3 | 6..=14 | 18..=22)
            && (self.effect != 13 || matches!(self.power, 2..=29))
    }

    /// Whether command selection needs a target cursor.
    #[must_use]
    pub const fn single_target(&self) -> bool {
        super::targeting::is_single_target(self.targeting)
    }
}

/// Why a technique could not execute. Late sealing is the retail exception
/// that consumes TP; other rejections spend nothing and consume no RNG.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TechniqueRejection {
    /// No definition or effect dispatcher.
    Unavailable,
    /// The actor has not learned this id.
    NotLearned,
    /// The current TP balance cannot cover the cost.
    InsufficientTp,
    /// The selected fighter is outside the technique's range.
    InvalidTarget,
    /// Techniques were sealed before the actor's turn.
    Sealed,
}

/// Battle-only stat changed by a support technique.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TechniqueStat {
    /// Attack power.
    Attack,
    /// Defense power.
    Defence,
    /// Mental defense.
    MentalDefence,
    /// Agility.
    Agility,
    /// Dexterity (also used by skill support effects).
    Dexterity,
}

pub(super) fn in_range(stats: &Stats, id: FighterId, actor: FighterId, range: u8) -> bool {
    match super::targeting::target_range(range) {
        0 => true,
        1 | 2 => id.side() == actor.side().opposing(),
        3 => id == actor,
        4 | 5 => id.side() == actor.side() && !stats.is_android(),
        6 | 7 => id.side() == actor.side() && stats.is_android(),
        8 | 9 => id.side() == actor.side(),
        _ => false,
    }
}

/// Whether a single-target command's aim is one its range accepts.
///
/// A single-enemy aim (range 1) is checked by side alone: `loc_5A98` sends a
/// slot that no longer holds a fighter — one Fusion or COMBINE emptied this
/// round — to the re-aim scan rather than refusing the command (`tst.w (a0)` /
/// `beq.s loc_5ACE`, `ps4.asm:8330-8340`), and [`retarget::ability_target`]
/// is that scan. Every other range needs a fighter in the slot.
pub(super) fn commanded_in_range(
    roster: &Roster,
    actor: FighterId,
    intended: Option<FighterId>,
    targeting: u8,
) -> bool {
    let Some(target) = intended else {
        return false;
    };
    if super::targeting::target_range(targeting) == 1 {
        return target.side() == actor.side().opposing();
    }
    roster
        .get(target)
        .is_some_and(|f| in_range(&f.stats, f.id, actor, targeting))
}

/// Eligible targets, in fighter-id order. Revival also permits downed allies.
/// Shared with command menus; an ineligible living REVER target still spends TP.
#[must_use]
pub fn technique_targets(roster: &Roster, actor: FighterId, tech: &Technique) -> Vec<FighterId> {
    roster
        .iter()
        .filter(|f| {
            (f.is_alive() || matches!(tech.effect, 21 | 22))
                && in_range(&f.stats, f.id, actor, tech.targeting)
        })
        .map(|f| f.id)
        .collect()
}

/// The fighter stat a record's selector byte names (the `loc_275A` table,
/// `ps4.asm:3797-3812`): 1 strength, 2 mental, 3 agility, 4 dexterity, 5
/// attack, 6 defence, 7 mental defence, anything else 0.
#[must_use]
pub fn stat(stats: &Stats, selector: u8) -> u16 {
    match selector {
        1 => stats.strength.battle.into(),
        2 => stats.mental.battle.into(),
        3 => stats.agility.battle.into(),
        4 => stats.dexterity.battle.into(),
        5 => stats.attack.battle,
        6 => stats.defence.battle,
        7 => stats.mental_defence.battle,
        _ => 0,
    }
}

pub(super) fn resolve_technique(
    roster: &mut Roster,
    actor: FighterId,
    id: u8,
    (intended, source): (Option<FighterId>, AimSource),
    data: &BattleData,
    rolls: &mut impl Rolls,
    events: &mut Vec<BattleEvent>,
) -> Vec<FighterId> {
    let Some(caster) = roster.get(actor) else {
        return Vec::new();
    };
    let tech = data.technique(id);
    let rejection = match tech {
        None => Some(TechniqueRejection::Unavailable),
        Some(t) if !t.supported() => Some(TechniqueRejection::Unavailable),
        Some(_) if actor.side() != Side::Party || !caster.stats.techniques.contains(&id) => {
            Some(TechniqueRejection::NotLearned)
        }
        Some(t) if caster.stats.curr_tp < u16::from(t.cost) => {
            Some(TechniqueRejection::InsufficientTp)
        }
        Some(t)
            if t.single_target() && !commanded_in_range(roster, actor, intended, t.targeting) =>
        {
            Some(TechniqueRejection::InvalidTarget)
        }
        _ => None,
    };
    if let Some(reason) = rejection {
        events.push(BattleEvent::TechniqueRejected {
            actor,
            technique: id,
            reason,
        });
        return Vec::new();
    }
    let tech = tech.expect("validated");
    let power = u16::from(caster.stats.mental.battle);
    let sealed = caster.stats.status & status::TECH_SEALED != 0;
    let intended = retarget::ability_target(
        roster,
        intended,
        target_range(tech.targeting),
        tech.effect,
        source,
        rolls,
    );
    let caster = roster.get_mut(actor).expect("present");
    caster.stats.curr_tp -= u16::from(tech.cost);
    events.push(BattleEvent::TechniqueUsed {
        actor,
        technique: id,
        name: tech.name.clone(),
        remaining_tp: caster.stats.curr_tp,
    });
    // Retail pays in CharTech_CheckTPCost, then tests sealing in CharTech_Cast.
    // A seal landing after selection therefore still costs TP.
    if sealed {
        events.push(BattleEvent::TechniqueRejected {
            actor,
            technique: id,
            reason: TechniqueRejection::Sealed,
        });
        return Vec::new();
    }
    if tech.effect == 1 {
        super::player_animation::technique(id, rolls);
    }
    let mut targets = technique_targets(roster, actor, tech);
    if tech.single_target() {
        // The shared turn-time aim check never re-aims party recovery ranges.
        targets = intended
            .filter(|chosen| targets.contains(chosen))
            .into_iter()
            .collect();
    }
    let mut died = Vec::new();
    for target in targets {
        let fighter = roster.get_mut(target).expect("selected");
        if tech.effect == 14 && fighter.stats.status & status::ASLEEP != 0 {
            // `AbilityEffect_WakeUp` (`ps4.asm:9360-9364`) sets status bit 7
            // on a sleeping target before the animation wakes it.
            fighter.transient = true;
        }
        let stats = &mut fighter.stats;
        match tech.effect {
            1 => {
                // `loc_27D4` (`ps4.asm:3989-3992`) and `loc_281E`
                // (`ps4.asm:4025`) on the way into `Character_DamageEnemy`,
                // which only the damage pass reaches: a technique marks the
                // enemy it damages, and bit 4 joins when the command covered
                // the whole side (`Current_Target_Index` negative).
                if target.side() == Side::Enemy {
                    fighter.reaction_flags |= reaction::MAGIC
                        | reaction::TECHNIQUE
                        | multi_target_bit(tech.single_target());
                }
                let element = u16::from(stats.element_factor(tech.element).unwrap_or(0));
                let damage = clamp_damage(calculate_damage(
                    power,
                    stat(stats, tech.resistance),
                    element,
                    u16::from(tech.power),
                    rolls,
                ));
                stats.curr_hp = stats.curr_hp.saturating_sub(damage);
                events.push(BattleEvent::Resolved {
                    actor,
                    target,
                    verdict: Verdict::Normal,
                    damage: Some(damage),
                    remaining_hp: stats.curr_hp,
                });
                if fighter.stats.curr_hp == 0 {
                    fighter.mark_defeated();
                    events.push(BattleEvent::Died { fighter: target });
                    died.push(target);
                }
            }
            18 => {
                let before = stats.curr_hp;
                stats.curr_hp = stats
                    .curr_hp
                    .saturating_add(calc_healing(power, u16::from(tech.power), rolls))
                    .min(stats.max_hp);
                events.push(BattleEvent::Healed {
                    actor,
                    target,
                    amount: stats.curr_hp - before,
                    remaining_hp: stats.curr_hp,
                });
            }
            19..=22 => resolve_recovery(stats, actor, target, tech.effect, events),
            14 => {
                // The animation, not the effect pass, clears bit 3 in every
                // character record. See the final roster-wide pass below.
            }
            effect => {
                let effect = Effect {
                    effect,
                    power,
                    threshold: tech.power,
                    resistance: tech.resistance,
                    element: tech.element,
                };
                if !player_effect::lands(stats, &effect, rolls) {
                    if (effect.effect == 7
                        && stats.status & (status::ASLEEP | status::PARALYZED) != 0)
                        || (effect.effect == 8 && stats.status & status::TECH_SEALED != 0)
                    {
                        events.push(BattleEvent::TechniqueIneffective { actor, target });
                    } else {
                        events.push(BattleEvent::Resolved {
                            actor,
                            target,
                            verdict: Verdict::Miss,
                            damage: None,
                            remaining_hp: stats.curr_hp,
                        });
                    }
                    continue;
                }
                match effect.effect {
                    2 => {
                        // BROSE/VOL/SAVOL completion: loc_39068 (74089-74106).
                        fighter.mark_defeated();
                        events.push(BattleEvent::Died { fighter: target });
                        died.push(target);
                    }
                    7 => {
                        // BattleObj_RimitMain (74244-74252) keeps AGI unchanged.
                        stats.status |= status::ASLEEP;
                        events.push(BattleEvent::FellAsleep { actor, target });
                    }
                    _ => {
                        let applied = player_effect::support(stats, actor, target, &effect, events);
                        debug_assert!(applied.is_some(), "Technique::supported admits the effect");
                    }
                }
            }
        }
    }
    if tech.effect == 14 {
        // loc_39494 (ps4.asm:74439-74448): every character, including dead
        // androids and off-party records. It does not restore agility.
        for fighter in roster.iter_mut().filter(|f| f.id.side() == Side::Party) {
            let removed = fighter.stats.status & status::ASLEEP;
            fighter.stats.status &= !status::ASLEEP;
            if removed != 0 {
                events.push(BattleEvent::StatusRestored {
                    actor,
                    target: fighter.id,
                    removed,
                });
            }
        }
        events.push(BattleEvent::CharacterSleepCleared);
    }
    died
}

/// Ability_ProcessRange and BattleObj_StatusHeal/BattleObj_Rever. The effect
/// pass resets AGI/DEX even if no ailment is present (US bugfixes=0). The
/// animation's completion clears the corresponding flags and restores HP.
fn resolve_recovery(
    stats: &mut Stats,
    actor: FighterId,
    target: FighterId,
    effect: u8,
    events: &mut Vec<BattleEvent>,
) {
    if effect == 21 && !stats.is_out() {
        events.push(BattleEvent::TechniqueIneffective { actor, target });
        return;
    }
    let before = stats.clone();
    stats.agility.battle = stats.agility.modified;
    stats.dexterity.battle = stats.dexterity.modified;
    match effect {
        19 => stats.status &= !status::POISONED,
        20 => stats.status &= !status::PARALYZED,
        21 | 22 => {
            // loc_395A4: both REVER and REGEN clear all but tech seal and
            // the transient sprite bit. The latter is represented by Revived.
            stats.status &= status::TECH_SEALED;
            stats.curr_hp = if effect == 21 {
                stats.max_hp / 4
            } else {
                stats.max_hp
            };
        }
        _ => unreachable!("recovery effects only"),
    }
    if before.is_out() && !stats.is_out() {
        events.push(BattleEvent::Revived {
            actor,
            target,
            remaining_hp: stats.curr_hp,
        });
    } else if stats.curr_hp > before.curr_hp {
        events.push(BattleEvent::Healed {
            actor,
            target,
            amount: stats.curr_hp - before.curr_hp,
            remaining_hp: stats.curr_hp,
        });
    }
    let removed = before.status & !stats.status;
    if removed != 0 {
        events.push(BattleEvent::StatusRestored {
            actor,
            target,
            removed,
        });
    }
    if before.agility.battle != stats.agility.battle
        || before.dexterity.battle != stats.dexterity.battle
    {
        events.push(BattleEvent::StatsRestored { actor, target });
    }
    if *stats == before {
        events.push(BattleEvent::TechniqueIneffective { actor, target });
    }
}
