//! Shared party support effects: AbilityEffectsOffs (ps4.asm:9036-9086),
//! Effect_DoTechnique / Effect_DoSkill (9546-9610). Animation-owned death,
//! sleep and recovery remain with the command's dispatcher.

use super::technique::stat;
use super::{
    BattleEvent, FighterId, Rolls, Stats, TechniqueStat, Verdict, calculate_chances, status,
};

/// Parameters already loaded from the command's decoded record.
pub(super) struct Effect {
    pub effect: u8,
    pub power: u16,
    pub threshold: u8,
    pub resistance: u8,
    pub element: u8,
}

/// The effect pass's short circuits and chance draw. A zero resistance byte
/// bypasses RNG; sleep and sealing short circuit before that test.
pub(super) fn lands(stats: &Stats, effect: &Effect, rolls: &mut impl Rolls) -> bool {
    if (effect.effect == 7 && stats.status & (status::ASLEEP | status::PARALYZED) != 0)
        || (effect.effect == 8 && stats.status & status::TECH_SEALED != 0)
    {
        return false;
    }
    chance_lands(stats, effect, rolls)
}

/// The chance draw every ability effect shares (`Effect_DoTechnique`,
/// `Effect_DoSkill`, `Effect_DoEnemySkill`, `ps4.asm:9546-9610`): no roll and
/// a landing when the record names no resistance stat (`loc_6564`), otherwise
/// [`calculate_chances`] with the target's selected stat and element factor.
///
/// The resistance selector is read unmasked; `Effect_SetupSkillParams` masks
/// only the power selector (`ps4.asm:9604-9606`).
pub(super) fn chance_lands(stats: &Stats, effect: &Effect, rolls: &mut impl Rolls) -> bool {
    effect.resistance == 0
        || calculate_chances(
            effect.power as i16,
            stat(stats, effect.resistance) as i16,
            i16::from(stats.element_factor(effect.element).unwrap_or(0)),
            i16::from(effect.threshold),
            i16::from(effect.effect),
            rolls,
        ) != Verdict::Miss
}

/// Successful stat and sealing effects. Retail writes from the original
/// modified/derived value, so recasting replaces rather than stacks a buff.
///
/// `None`, with nothing written, for an effect id outside the support arms or
/// a resistance selector (effect 13's byte 3) that names no element slot. The
/// command dispatchers validate both before paying; a preview does not.
pub(super) fn support(
    stats: &mut Stats,
    actor: FighterId,
    target: FighterId,
    effect: &Effect,
    events: &mut Vec<BattleEvent>,
) -> Option<()> {
    let power = effect.power;
    let (stat, value) = match effect.effect {
        3 => {
            stats.attack.battle = stats.attack.derived.saturating_sub(power);
            (TechniqueStat::Attack, stats.attack.battle)
        }
        6 => {
            // SUB.B and BHI, not a widened or saturating subtraction
            // (AbilityEffect_AgilityDown, ps4.asm:9139-9150).
            stats.agility.battle = if stats.agility.modified > power as u8 {
                stats.agility.modified.wrapping_sub(power as u8)
            } else {
                1
            };
            (TechniqueStat::Agility, stats.agility.battle.into())
        }
        8 => {
            stats.status |= status::TECH_SEALED;
            events.push(BattleEvent::StatusInflicted {
                actor,
                target,
                status: status::TECH_SEALED,
            });
            return Some(());
        }
        9 => {
            stats.attack.battle = stats.attack.derived.wrapping_add(power);
            (TechniqueStat::Attack, stats.attack.battle)
        }
        10 => {
            stats.defence.battle = stats.defence.derived.wrapping_add(power);
            (TechniqueStat::Defence, stats.defence.battle)
        }
        11 => {
            stats.mental_defence.battle = stats.mental_defence.derived.wrapping_add(power);
            (TechniqueStat::MentalDefence, stats.mental_defence.battle)
        }
        12 => {
            stats.agility.battle = stats.agility.modified.wrapping_add(power as u8);
            (TechniqueStat::Agility, stats.agility.battle.into())
        }
        13 => {
            // AbilityEffect_ElementResistanceUp adds byte 3 to $2E WITHOUT
            // doubling (ps4.asm:9265-9276). FEEVE's odd selector changes a
            // shadow, not the live resistance. Keep the retail byte bug.
            let offset = usize::from(effect.threshold);
            let index = (offset / 2).checked_sub(1)?;
            let shadow = offset & 1 != 0;
            *if shadow {
                stats.element_shadow.get_mut(index)?
            } else {
                stats.element_props.get_mut(index)?
            } = 1;
            events.push(BattleEvent::ResistanceChanged {
                actor,
                target,
                element: (index + 1) as u8,
                shadow,
                value: 1,
            });
            return Some(());
        }
        38 => {
            stats.dexterity.battle = stats.dexterity.modified.wrapping_add(power as u8);
            (TechniqueStat::Dexterity, stats.dexterity.battle.into())
        }
        _ => return None,
    };
    events.push(BattleEvent::StatChanged {
        actor,
        target,
        stat,
        value,
    });
    Some(())
}

/// What a recovery effect can change on its recipient: HP, the status byte,
/// and the agility and dexterity a cure resets. Five bytes, copied before the
/// effect so the events can report the difference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct RecoverySnapshot {
    curr_hp: u16,
    status: u8,
    agility: u8,
    dexterity: u8,
}

impl RecoverySnapshot {
    pub(super) const fn of(stats: &Stats) -> RecoverySnapshot {
        RecoverySnapshot {
            curr_hp: stats.curr_hp,
            status: stats.status,
            agility: stats.agility.battle,
            dexterity: stats.dexterity.battle,
        }
    }

    /// Reports what the effect changed since the snapshot, in event order: a
    /// revival or a heal, the ailments removed, and — for a cure, which resets
    /// them — restored agility and dexterity. Returns whether anything changed.
    pub(super) fn report(
        self,
        stats: &Stats,
        (actor, target): (FighterId, FighterId),
        cure: bool,
        events: &mut Vec<BattleEvent>,
    ) -> bool {
        let before = self;
        if before.status & status::OUT != 0 && !stats.is_out() {
            events.push(BattleEvent::Revived {
                actor,
                target,
                remaining_hp: stats.curr_hp,
            });
        } else if stats.curr_hp > before.curr_hp {
            events.push(BattleEvent::Healed {
                actor,
                target,
                amount: stats.curr_hp.wrapping_sub(before.curr_hp),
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
        if cure
            && (before.agility != stats.agility.battle
                || before.dexterity != stats.dexterity.battle)
        {
            events.push(BattleEvent::StatsRestored { actor, target });
        }
        RecoverySnapshot::of(stats) != before
    }
}
