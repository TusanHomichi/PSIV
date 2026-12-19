//! What an enemy's turn did: the ability it rolled, and what that left behind.
//!
//! Direct port of `oracle/fixture/enemies.py`.

use super::errors::FixtureError;
use super::logs::Log;
use super::observations::effects::ActionEffects;

/// What an action was: a physical attack, a resolved ability, or an ability
/// that left the log with nothing to show.
pub const KINDS: &[&str] = &["attack", "ability", "wasted"];

/// Observed ability byte for one enemy action window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AbilityReading {
    pub ability: i64,
    pub ability_frame: Option<i64>,
    pub written: bool,
}

/// The log's column for enemy `slot`'s executed ability id (`slot` in `1..=4`).
#[must_use]
pub fn ability_column(slot: u16) -> String {
    format!("e{slot}_ability")
}

/// The ability id enemy `slot` executed, and the frame the byte moved in.
pub fn ability_used(
    log: &Log,
    slot: u16,
    start: i64,
    end: i64,
) -> Result<AbilityReading, FixtureError> {
    let column = ability_column(slot);
    if !log.has(&column) {
        return Err(FixtureError(format!(
            "the log has no {column} column: rerun the oracle with the enemy group \
             to extract an enemy's ability"
        )));
    }
    let mut first_moved = None;
    for frame in start..=end {
        if log.contains_frame(frame) && log.changed(frame, &column) {
            first_moved = Some(frame);
            break;
        }
    }
    Ok(AbilityReading {
        ability: log.num(start, &column)?,
        ability_frame: first_moved,
        written: first_moved.is_some(),
    })
}

/// What the log's readings make of one enemy action.
#[must_use]
pub fn kind_of(ability: i64, has_targets: bool, effects: Option<&ActionEffects>) -> &'static str {
    if ability == 0 {
        return "attack";
    }
    if has_targets || moved(effects) {
        return "ability";
    }
    "wasted"
}

/// The no-object arms' snapshot signature, not an invented ability id.
///
/// `loc_10406` (`ps4.asm:22781-22787`) and `loc_10468` (`22807-22813`) clear
/// `Current_Target_Index` and ability, set `Battle_Routine` `$16` and leave
/// every hit byte `$FF`.
pub fn ability_was_cleared(
    log: &Log,
    actor: u16,
    start: i64,
    ability: i64,
    has_targets: bool,
    effects: Option<&ActionEffects>,
) -> Result<bool, FixtureError> {
    if actor <= 5 || ability != 0 || has_targets || moved(effects) {
        return Ok(false);
    }
    if !log.has("battle_routine") || !log.has("current_target") {
        return Ok(false);
    }
    let carrier = log.num(start, &format!("e{}_id", actor - 5))?;
    if !matches!(carrier, 41 | 42 | 44 | 45 | 46 | 50) {
        return Ok(false);
    }
    if log.num(start, "battle_routine")? != 0x16 || log.num(start, "current_target")? != 0 {
        return Ok(false);
    }
    for i in 0..9 {
        if log.raw(start, &format!("hit_{i:02}"))? != "FF" {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Whether any fighter's HP, status or battle stat cell moved.
fn moved(effects: Option<&ActionEffects>) -> bool {
    let Some(effects) = effects else {
        return false;
    };
    !effects.hp.is_empty() || !effects.status.is_empty() || !effects.stats.is_empty()
}
