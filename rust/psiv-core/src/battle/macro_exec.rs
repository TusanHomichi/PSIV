//! Retail battle macro turn-order enforcement and dynamic auto-targeting
//! (`loc_55DE`, `MacroSpecialActionTable @ 0x5838`, `MacroSpecialActionOffs`,
//! `loc_5A98`, `ps4.asm:7824-8409`).

use crate::state::{MacroCommand, MacroRecord};

use super::action::{Reach, weapon_reach};
use super::engine::Command;
use super::fighters::{Fighter, FighterId, Roster, Side};
use super::item::ItemSource;
use super::order::QueueEntry;
use super::records::BattleData;
use super::retarget::{AimSource, Deficit, deficit_for_effect, scan_enemies};
use super::rng::Rolls;
use super::stats::status;
use super::targeting::{is_single_target, target_range};

/// `loc_55DE` (`ps4.asm:7836-7927`): adjusts the sorted agility turn queue so
/// consecutive active characters listed in `macro_rec` execute in macro order.
///
/// For each adjacent active pair `(first, second)` in `macro_rec`, if `first`
/// sits after `second` in `queue`, `second` is rotated down into `first`'s
/// slot (preserving the slower participant's position in the round and keeping
/// macro participants consecutive for Combination Attacks).
pub(super) fn reorder_queue_for_macro(
    queue: &mut [QueueEntry],
    roster: &Roster,
    macro_rec: &MacroRecord,
) {
    let mut active_fighters = Vec::with_capacity(macro_rec.commands.len());
    for cmd in &macro_rec.commands {
        if cmd.command_index == 0 {
            break;
        }
        let Some(fighter) = roster
            .side(Side::Party)
            .find(|f| f.character == Some(cmd.character_id))
        else {
            continue;
        };
        if !fighter.is_alive() || !fighter.stats.can_act() || fighter.transient {
            continue;
        }
        if queue.iter().any(|e| e.fighter == fighter.id) {
            active_fighters.push(fighter.id);
        }
    }

    for pair in active_fighters.windows(2) {
        let [first, second] = [pair[0], pair[1]];
        let Some(pos_first) = queue.iter().position(|e| e.fighter == first) else {
            continue;
        };
        let Some(pos_second) = queue.iter().position(|e| e.fighter == second) else {
            continue;
        };
        if pos_first > pos_second {
            let moved = queue[pos_second];
            queue.copy_within(pos_second + 1..=pos_first, pos_second);
            queue[pos_first] = moved;
        }
    }
}

/// Finds the active `MacroCommand` for `actor` (matched by `character_id`).
pub(super) fn command_entry(
    roster: &Roster,
    actor: FighterId,
    macro_rec: &MacroRecord,
) -> Option<MacroCommand> {
    let character_id = roster.get(actor)?.character?;
    macro_rec
        .commands
        .iter()
        .copied()
        .take_while(|c| c.command_index != 0)
        .find(|c| c.character_id == character_id)
}

/// The plain attack `Event_AddMacro` (`ps4.asm:133467`) writes for a joiner.
const MACRO_ATTACK: u8 = 1;

/// Translates `actor`'s entry in `macro_rec` into a concrete [`Command`] with
/// retail macro auto-targeting (`MacroSpecialActionTable` + `loc_5A98`), and
/// who chose its aim: [`AimSource::Scanned`] only when this turn's deficit scan
/// did, so the resolver does not scan again.
///
/// A member the macro has no command for takes the plain attack
/// `Event_AddMacro` gives every joiner; only a macro that was already full,
/// which the cartridge traps on, can lack one (the macro traps in
/// `docs/source-notes/README.md`).
pub(super) fn resolve_macro_command(
    roster: &Roster,
    inventory: &crate::Inventory,
    actor: FighterId,
    macro_rec: &MacroRecord,
    data: &BattleData,
    rolls: &mut impl Rolls,
) -> (Command, AimSource) {
    let (command_index, id) = command_entry(roster, actor, macro_rec)
        .map_or((MACRO_ATTACK, 0), |entry| {
            (entry.command_index, entry.ability_id)
        });
    match command_index {
        MACRO_ATTACK => macro_swing(roster, actor, data, rolls),
        2 => {
            let record = data.technique(id).map(|t| (t.targeting, t.effect));
            let (target, source) = ability_aim(roster, actor, (2, id), record, rolls);
            let command = Command::Technique {
                technique: id,
                target,
            };
            (command, source)
        }
        3 => {
            let record = data.skill(id).map(|s| (s.targeting, s.effect));
            let (target, source) = ability_aim(roster, actor, (3, id), record, rolls);
            (Command::Skill { skill: id, target }, source)
        }
        4 => {
            let item_source = find_item_source(roster, inventory, actor, id);
            let record = data.battle_item(id).map(|i| (i.targeting, i.effect));
            let (target, source) = ability_aim(roster, actor, (4, id), record, rolls);
            let command = Command::Item {
                item: id,
                source: item_source,
                target,
            };
            (command, source)
        }
        5 => (Command::Defend, AimSource::Commanded),
        _ => (Command::Attack, AimSource::Commanded),
    }
}

/// A macro swing: a multi-target weapon has no aim, and a single-target one
/// takes `loc_5A98`'s largest-deficit scan, which `Battle_Macro_Flag` sends
/// every swing to (`ps4.asm:8328-8329`).
fn macro_swing(
    roster: &Roster,
    actor: FighterId,
    data: &BattleData,
    rolls: &mut impl Rolls,
) -> (Command, AimSource) {
    let multi = roster
        .get(actor)
        .and_then(|f| weapon_reach(&f.stats, data).ok().flatten())
        == Some(Reach::All);
    if multi {
        return (Command::Attack, AimSource::Commanded);
    }
    match scan_aim(roster, Deficit::Largest, rolls) {
        (Some(target), source) => (Command::AttackTarget(target), source),
        (None, source) => (Command::Attack, source),
    }
}

/// The aim of macro ability `(cmd, id)`: `MacroSpecialActionTable`'s handler
/// when it has one, else [`fallback_target`] on the ability's own
/// `(targeting, effect)` record.
fn ability_aim(
    roster: &Roster,
    actor: FighterId,
    (cmd, id): (u8, u8),
    record: Option<(u8, u8)>,
    rolls: &mut impl Rolls,
) -> (Option<FighterId>, AimSource) {
    if let Some(target) = special_target(cmd, id, roster, actor) {
        return (Some(target), AimSource::Commanded);
    }
    record.map_or((None, AimSource::Commanded), |record| {
        fallback_target(roster, actor, record, rolls)
    })
}

/// The aim of a macro ability `MacroSpecialActionTable` has no handler for: a
/// single-enemy record takes `loc_5A98`'s scan for its effect, any other
/// single-target record aims at the actor, and a group record has no aim.
fn fallback_target(
    roster: &Roster,
    actor: FighterId,
    (targeting, effect): (u8, u8),
    rolls: &mut impl Rolls,
) -> (Option<FighterId>, AimSource) {
    if !is_single_target(targeting) {
        (None, AimSource::Commanded)
    } else if target_range(targeting) == 1 {
        scan_aim(roster, deficit_for_effect(effect), rolls)
    } else {
        (Some(actor), AimSource::Commanded)
    }
}

/// `loc_5A98`'s scan made for this turn: its winner is final
/// ([`AimSource::Scanned`]); a scan that finds no living enemy aims nowhere.
fn scan_aim(
    roster: &Roster,
    deficit: Deficit,
    rolls: &mut impl Rolls,
) -> (Option<FighterId>, AimSource) {
    match scan_enemies(roster, deficit, rolls) {
        Some(target) => (Some(target), AimSource::Scanned),
        None => (None, AimSource::Commanded),
    }
}

/// `loc_4D96` (`ps4.asm:7099-7131`): equipment slots first, then shared pack.
fn find_item_source(
    roster: &Roster,
    inventory: &crate::Inventory,
    actor: FighterId,
    item_id: u8,
) -> ItemSource {
    if let Some(fighter) = roster.get(actor)
        && let Some(slot) = fighter.stats.equipment.iter().position(|&id| id == item_id)
    {
        return ItemSource::Equipment(slot as u8);
    }
    if let Some(slot) = inventory.slots().iter().position(|&id| id == item_id) {
        return ItemSource::Inventory(slot as u8);
    }
    ItemSource::Inventory(0)
}

/// `MacroSpecialActionTable` (`0x005838`, `ps4.asm:8095-8116`) +
/// `MacroSpecialActionOffs` (`ps4.asm:8079-8086`).
fn special_target(cmd: u8, id: u8, roster: &Roster, actor: FighterId) -> Option<FighterId> {
    let handler = match (cmd, id) {
        // Techniques: Res (24), Gires (25), Nares (26) -> 0; Shift (30) -> 1;
        // Anti (34) -> 2; Rimpa (35) -> 3; Rever (36), Regen (37) -> 4.
        (2, 24..=26) => 0,
        (2, 30) => 1,
        (2, 34) => 2,
        (2, 35) => 3,
        (2, 36 | 37) => 4,
        // Skills: Medice (43) -> 5.
        (3, 43) => 5,
        // Items: WoodCane (16), Monomate (125), Dimate (126), Trimate (127),
        // ShortCake (145), Perolymate (147) -> 0; Antidote (128) -> 2;
        // CureParal (129) -> 3; MoonDew (130), SolDew (134) -> 4;
        // RepairKit (144) -> 6.
        (4, 16 | 125..=127 | 145 | 147) => 0,
        (4, 128) => 2,
        (4, 129) => 3,
        (4, 130 | 134) => 4,
        (4, 144) => 6,
        _ => return None,
    };
    Some(match handler {
        0 => target_largest_hp_diff_human(roster),
        1 => target_smallest_hp_diff_human(roster),
        2 => target_poisoned(roster, actor),
        3 => target_paralyzed(roster, actor),
        4 => target_dead(roster),
        5 => target_largest_hp_diff_any(roster),
        6 => target_largest_hp_diff_android(roster),
        _ => actor,
    })
}

fn default_party_id(roster: &Roster) -> FighterId {
    roster
        .side(Side::Party)
        .next()
        .map_or_else(|| FighterId::new(1).expect("slot 1"), |f| f.id)
}

/// `max_hp - curr_hp`, the deficit every `Macro_Target*HPDiff` routine reads.
fn hp_deficit(fighter: &Fighter) -> i32 {
    i32::from(fighter.stats.max_hp) - i32::from(fighter.stats.curr_hp)
}

/// The party member `eligible` admits with the largest HP deficit, the later
/// slot winning a tie (`cmp.w d0, d1 / bgt`), from a running best of zero; the
/// first party member when nobody is admitted.
fn largest_hp_deficit(roster: &Roster, eligible: impl Fn(&Fighter) -> bool) -> FighterId {
    let mut best_diff: i32 = 0;
    let mut best_id = default_party_id(roster);
    for fighter in roster.side(Side::Party).filter(|f| eligible(f)) {
        let diff = hp_deficit(fighter);
        if diff >= best_diff {
            best_diff = diff;
            best_id = fighter.id;
        }
    }
    best_id
}

/// A living human: neither an android nor dead (`StatusDead`).
fn living_human(fighter: &Fighter) -> bool {
    !fighter.stats.is_android() && fighter.stats.status & status::DEAD == 0
}

/// `Macro_TargetLargestHPDiff` (`ps4.asm:8122`): living human with largest `max_hp - curr_hp`.
fn target_largest_hp_diff_human(roster: &Roster) -> FighterId {
    largest_hp_deficit(roster, living_human)
}

/// `Macro_TargetSmallestHPDiff` (`ps4.asm:8150`): matches retail's `d1 = 0`, `cmp.w d0, d1 / ble`.
fn target_smallest_hp_diff_human(roster: &Roster) -> FighterId {
    let mut best_diff: i32 = 0;
    let mut best_id = default_party_id(roster);
    for fighter in roster.side(Side::Party).filter(|f| living_human(f)) {
        let diff = hp_deficit(fighter);
        if diff < best_diff {
            best_diff = diff;
            best_id = fighter.id;
        }
    }
    best_id
}

/// `Macro_TargetPoisoned` (`ps4.asm:8178`): first living poisoned member, else actor.
fn target_poisoned(roster: &Roster, actor: FighterId) -> FighterId {
    roster
        .side(Side::Party)
        .find(|f| f.stats.status & status::DEAD == 0 && f.stats.status & status::POISONED != 0)
        .map_or(actor, |f| f.id)
}

/// `Macro_TargetParalyzed` (`ps4.asm:8203`): first living paralyzed member, else actor.
fn target_paralyzed(roster: &Roster, actor: FighterId) -> FighterId {
    roster
        .side(Side::Party)
        .find(|f| f.stats.status & status::DEAD == 0 && f.stats.status & status::PARALYZED != 0)
        .map_or(actor, |f| f.id)
}

/// `Macro_TargetDead` (`ps4.asm:8228`): dead human, else living paralyzed, else largest HP diff.
fn target_dead(roster: &Roster) -> FighterId {
    if let Some(dead) = roster
        .side(Side::Party)
        .find(|f| f.stats.status & status::DEAD != 0)
    {
        return dead.id;
    }
    if let Some(paralyzed) = roster
        .side(Side::Party)
        .find(|f| f.stats.status & status::DEAD == 0 && f.stats.status & status::PARALYZED != 0)
    {
        return paralyzed.id;
    }
    target_largest_hp_diff_human(roster)
}

/// `Macro_TargetLargestHPDiff2` (`ps4.asm:8268`): living human or android with largest HP deficit.
fn target_largest_hp_diff_any(roster: &Roster) -> FighterId {
    largest_hp_deficit(roster, |f| f.stats.status & status::OUT == 0)
}

/// `Macro_TargetLargestHPDiff3` (`ps4.asm:8296`): living android with largest HP deficit.
fn target_largest_hp_diff_android(roster: &Roster) -> FighterId {
    largest_hp_deficit(roster, |f| {
        f.stats.is_android() && f.stats.status & status::ANDROID_DEAD == 0
    })
}

#[cfg(test)]
#[path = "macro_exec_tests.rs"]
mod tests;
