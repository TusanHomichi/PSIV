//! `Character_Command_Data`, as written by the cartridge's own menus.
//!
//! Direct port of `oracle/fixture/commands.py`.

use serde::Serialize;

use super::errors::FixtureError;
use super::logs::Log;

/// Command bytes: ATTACK/TECH/SKILL/ITEM/DEFEND = 1..5
/// (`Battle_PickedCommandsOffs`, `ps4.asm:2225-2230`).
#[must_use]
pub const fn command_kind_name(index: i64) -> Option<&'static str> {
    match index {
        1 => Some("attack"),
        2 => Some("technique"),
        3 => Some("skill"),
        4 => Some("item"),
        5 => Some("defend"),
        _ => None,
    }
}

/// The selected item's source slot in the compacted equipment-first list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemSource {
    Equipment(usize),
    Inventory(usize),
}

/// One party fighter's command entry captured at a round's order frame.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CommandEntry {
    pub id: u16,
    pub command: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ability: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<ItemSource>,
}

/// Currently executing party command word at `frame`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionCommand {
    pub command: Option<&'static str>,
    pub ability: i64,
}

/// Read fighter `fighter`'s command entry at `frame`.
pub fn command_entry(log: &Log, fighter: u16, frame: i64) -> Result<CommandEntry, FixtureError> {
    let slot = fighter - 1;
    let index_col = format!("cmd{slot}_index");
    let mut command = "attack";
    let mut ability = None;
    if log.has(&index_col) {
        let index = log.num(frame, &index_col)?;
        let Some(name) = command_kind_name(index) else {
            return Err(FixtureError(format!(
                "fighter {fighter} has unknown command index {index} at f{frame}"
            )));
        };
        command = name;
        if matches!(index, 2..=4) {
            ability = Some(log.num(frame, &format!("cmd{slot}_id"))?);
        }
    }
    let target_col = format!("cmd{slot}_target");
    let target = if log.has(&target_col) {
        let value = log.num(frame, &target_col)?;
        Some(if value > 0x7FFF {
            value - 0x1_0000
        } else {
            value
        })
    } else {
        None
    };
    let source = if command == "item" {
        let source_col = format!("menu_item_source_{slot}");
        if !log.has(&source_col) {
            return Err(FixtureError(
                "item command needs the script's source-slot observation".to_owned(),
            ));
        }
        let character = log.num(frame, &format!("menu_party_{slot}"))?;
        let mut sources = Vec::new();
        for i in 0..4usize {
            let item = log.num(frame, &format!("menu_equipment_{character}_{i}"))?;
            if item != 0 {
                sources.push(ItemSource::Equipment(i));
            }
        }
        let inventory = inventory_at(log, frame)?.unwrap_or_default();
        for (i, item) in inventory.into_iter().enumerate() {
            if item != 0 {
                sources.push(ItemSource::Inventory(i));
            }
        }
        let selected = log.num(frame, &format!("menu_item_cursor_{slot}"))?;
        let Ok(selected_idx) = usize::try_from(selected) else {
            return Err(FixtureError(format!(
                "item cursor {selected} is outside the live item list"
            )));
        };
        let Some(chosen) = sources.get(selected_idx).cloned() else {
            return Err(FixtureError(format!(
                "item cursor {selected} is outside the live item list"
            )));
        };
        Some(chosen)
    } else {
        None
    };
    Ok(CommandEntry {
        id: fighter,
        command: command.to_owned(),
        ability,
        target,
        source,
    })
}

/// Read `current_command` for party actor `actor` at `frame`.
pub fn action_command(
    log: &Log,
    actor: u16,
    frame: i64,
) -> Result<Option<ActionCommand>, FixtureError> {
    if actor > 5 || !log.has("current_command") {
        return Ok(None);
    }
    let word = log.num(frame, "current_command")?;
    Ok(Some(ActionCommand {
        command: command_kind_name(word >> 8),
        ability: word & 255,
    }))
}

/// Read the 40-slot inventory at `frame`, when the log carries `menu_inventory_0`.
pub fn inventory_at(log: &Log, frame: i64) -> Result<Option<Vec<i64>>, FixtureError> {
    if !log.has("menu_inventory_0") {
        return Ok(None);
    }
    let mut items = Vec::with_capacity(40);
    for slot in 0..40 {
        items.push(log.num(frame, &format!("menu_inventory_{slot}"))?);
    }
    Ok(Some(items))
}
