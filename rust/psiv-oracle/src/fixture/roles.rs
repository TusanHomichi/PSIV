//! What each of an action's RNG calls was for.
//!
//! Direct port of `oracle/fixture/roles.py`.

use std::collections::BTreeSet;

use super::observations::PartyMember;
use super::observations::effects::ActionTarget;
use super::rolls::{DAMAGE_RUN, HIT_NOT_TARGETED};

/// The names whose attack route runs the close-range animation's `loc_B6A2`
/// pass as well as `Character_Attack`'s own (`CharAttack_AlysKyra`,
/// `ps4.asm:13958`).
pub const ANIMATION_HIT_PASS_NAMES: &[&str] = &["ALYS", "KYRA"];

/// The party-side fighter ids: ids `1..=5` are the party (`cmpi.w #5, d0 / bgt`).
pub const PARTY_SIDE_MAX: u16 = 5;

/// Label tuple `(role, target, pass)` for one RNG call.
pub type CallLabel = (&'static str, Option<u16>, u32);

/// The one-based slot ids whose swings take `loc_B6A2`'s second pass.
#[must_use]
pub fn animation_hit_pass_actors(party: &[PartyMember]) -> BTreeSet<u16> {
    party
        .iter()
        .filter(|entry| match entry.character_id {
            Some(char_id) => char_id == 1 || char_id == 9,
            None => ANIMATION_HIT_PASS_NAMES.contains(&entry.name.as_str()),
        })
        .map(|entry| entry.id)
        .collect()
}

/// The slots the log shows this action resolving something on, in order.
#[must_use]
pub fn resolved_targets(targets: &[ActionTarget]) -> Vec<&ActionTarget> {
    let damaged: Vec<&ActionTarget> = targets.iter().filter(|t| t.damage.is_some()).collect();
    if !damaged.is_empty() {
        return damaged;
    }
    targets
        .iter()
        .filter(|t| t.hit != HIT_NOT_TARGETED)
        .collect()
}

/// The hit-pass calls one frame of a party swing holds.
#[must_use]
pub fn hit_pass_labels(
    count: usize,
    known: &[&ActionTarget],
    first_pass: u32,
) -> Option<Vec<CallLabel>> {
    if count == 0 {
        return None;
    }
    let (per_pass, covered): (usize, Vec<Option<u16>>) = if !known.is_empty() {
        let len = known.len();
        if !count.is_multiple_of(len) {
            return None;
        }
        (len, known.iter().map(|t| Some(t.id)).collect())
    } else {
        (count, vec![None; count])
    };
    Some(
        (0..count)
            .map(|index| {
                let pass = first_pass + (index / per_pass) as u32;
                ("hit", covered[index % per_pass], pass)
            })
            .collect(),
    )
}

/// Compute `[(role, target, pass)]` for the `count` calls one frame held.
#[must_use]
pub fn label_calls(
    actor: u16,
    kind: &str,
    targets: &[ActionTarget],
    action_rolls: &[[i64; 2]],
    passes_done: u32,
    frame: i64,
    count: usize,
) -> Vec<CallLabel> {
    if count != 0 && count.is_multiple_of(DAMAGE_RUN) {
        let resolved = resolved_targets(targets);
        let target_ids: Vec<u16> = resolved.iter().map(|t| t.id).collect();
        let prior: usize = action_rolls
            .iter()
            .filter(|entry| entry[0] < frame)
            .map(|entry| entry[1] as usize)
            .sum();
        let seen = prior / DAMAGE_RUN;
        let mut labels = Vec::with_capacity(count);
        for index in 0..(count / DAMAGE_RUN) {
            let target = target_ids.get(seen + index).copied();
            for _ in 0..DAMAGE_RUN {
                labels.push(("damage", target, 0));
            }
        }
        return labels;
    }
    if actor <= PARTY_SIDE_MAX {
        if kind != "attack" {
            return vec![("action", None, 0); count];
        }
        let resolved = resolved_targets(targets);
        if let Some(labels) = hit_pass_labels(count, &resolved, passes_done + 1) {
            return labels;
        }
        return vec![("action", None, 0); count];
    }
    if count == 0 {
        return Vec::new();
    }
    if kind == "attack" {
        let resolved = resolved_targets(targets);
        let hit_target = resolved.first().map(|t| t.id);
        let mut labels = Vec::with_capacity(count.max(2));
        labels.push(("ability", None, 0));
        for _ in 0..count.saturating_sub(2) {
            labels.push(("ability_reroll", None, 0));
        }
        labels.push(("hit", hit_target, 1));
        labels.truncate(count);
        return labels;
    }
    let mut labels = Vec::with_capacity(count);
    labels.push(("ability", None, 0));
    for _ in 0..count.saturating_sub(1) {
        labels.push(("ability_reroll", None, 0));
    }
    labels
}
