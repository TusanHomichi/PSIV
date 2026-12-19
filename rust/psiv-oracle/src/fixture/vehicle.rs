//! A vehicle battle: the party side is one fighter, and it is the vehicle.
//!
//! Direct port of `oracle/fixture/vehicle.py`.

use std::collections::BTreeMap;

use serde::Serialize;

use super::errors::FixtureError;
use super::logs::Log;
use super::observations::HP_COLUMNS;

/// The party-side slot `loc_78EE` gives the vehicle.
pub const VEHICLE_FIGHTER_ID: u16 = 1;

/// The party-side HP column in a vehicle battle, and the log's `Vehicle_Index`.
pub const VEHICLE_HP_COLUMN: &str = "vehicle_fighter_hp";
pub const VEHICLE_INDEX_COLUMN: &str = "vehicle_index";

/// Column names for `Saved_Vehicle_Stats` (`$FFFFFA80 + (index - 1) * $20`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SavedVehicleColumns {
    pub hp: &'static str,
    pub max_hp: &'static str,
    pub skill_mask: &'static str,
    pub skill1_current: &'static str,
    pub skill1_max: &'static str,
}

/// Values read from `Saved_Vehicle_Stats`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SavedVehicleRecord {
    pub hp: Option<i64>,
    pub max_hp: Option<i64>,
    pub skill_mask: Option<i64>,
    pub skill1_current: Option<i64>,
    pub skill1_max: Option<i64>,
}

/// The fixture's `vehicle` section.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct VehicleSection {
    pub index: i64,
    pub name: String,
    pub fighter_id: u16,
    pub hp: i64,
    pub max_hp: Option<i64>,
    pub hp_matches_saved_record: bool,
    pub saved_record: SavedVehicleRecord,
    pub saved_record_columns: SavedVehicleColumns,
    pub hp_column: &'static str,
    pub derivation: &'static str,
    pub undetermined: Vec<String>,
}

const LAND_ROVER_COLUMNS: SavedVehicleColumns = SavedVehicleColumns {
    hp: "vehicle_land_hp",
    max_hp: "vehicle_land_max_hp",
    skill_mask: "vehicle_land_skill_mask",
    skill1_current: "vehicle_land_skill1_current",
    skill1_max: "vehicle_land_skill1_max",
};

const ICE_DIGGER_COLUMNS: SavedVehicleColumns = SavedVehicleColumns {
    hp: "vehicle_ice_hp",
    max_hp: "vehicle_ice_max_hp",
    skill_mask: "vehicle_ice_skill_mask",
    skill1_current: "vehicle_ice_skill1_current",
    skill1_max: "vehicle_ice_skill1_max",
};

fn saved_record_columns(index: i64) -> (&'static SavedVehicleColumns, bool) {
    match index {
        1 => (&LAND_ROVER_COLUMNS, true),
        2 => (&ICE_DIGGER_COLUMNS, true),
        _ => (&LAND_ROVER_COLUMNS, false),
    }
}

fn vehicle_name(index: i64) -> String {
    match index {
        0 => "on foot".to_owned(),
        1 => "Land Rover".to_owned(),
        2 => "Ice Digger".to_owned(),
        3 => "Hydrofoil".to_owned(),
        other => format!("Vehicle_Index {other}"),
    }
}

/// The log's HP column per one-based fighter id.
#[must_use]
pub fn hp_columns(vehicle: Option<&VehicleSection>) -> BTreeMap<u16, &'static str> {
    let mut columns: BTreeMap<u16, &'static str> = HP_COLUMNS.iter().copied().collect();
    if vehicle.is_some() {
        columns.insert(VEHICLE_FIGHTER_ID, VEHICLE_HP_COLUMN);
    }
    columns
}

fn read_opt_num(log: &Log, frame: i64, col: &str) -> Result<Option<i64>, FixtureError> {
    if log.has(col) {
        log.num(frame, col).map(Some)
    } else {
        Ok(None)
    }
}

/// The fixture's `vehicle` section, or `None` for a battle on foot.
pub fn vehicle_of(log: &Log, start: i64) -> Result<Option<VehicleSection>, FixtureError> {
    if !log.has(VEHICLE_INDEX_COLUMN) || !log.has(VEHICLE_HP_COLUMN) {
        return Ok(None);
    }
    let index = log.num(start, VEHICLE_INDEX_COLUMN)?;
    if index == 0 {
        return Ok(None);
    }
    let (columns, has_dedicated_columns) = saved_record_columns(index);
    let saved = SavedVehicleRecord {
        hp: read_opt_num(log, start, columns.hp)?,
        max_hp: read_opt_num(log, start, columns.max_hp)?,
        skill_mask: read_opt_num(log, start, columns.skill_mask)?,
        skill1_current: read_opt_num(log, start, columns.skill1_current)?,
        skill1_max: read_opt_num(log, start, columns.skill1_max)?,
    };
    let hp = log.signed(start, VEHICLE_HP_COLUMN)?;
    let matches = saved.hp == Some(hp);
    let mut undetermined = vec![
        "the battle copy's own maximum HP and skill cells: the log's \
         vehicle_*_hp/_max_hp/_skill_mask/_skill1_* columns are \
         Saved_Vehicle_Stats ($FFFFFA80 + (index - 1) * $20), and \
         the battle's copy ($FFFF4700) has its own layout - only \
         vehicle_fighter_hp is logged for it"
            .to_owned(),
        "the vehicle fighter's attack, defence, agility, element \
         properties and skills, which the battle reads from \
         Vehicle_Stats; the port's own profiles carry them and the \
         replay's HP readings are the check"
            .to_owned(),
        "the party members: nothing loads their stats or HP columns in a \
         vehicle battle, so the fixture records none of them"
            .to_owned(),
    ];
    if !has_dedicated_columns {
        undetermined.push(format!(
            "the saved record itself: no columns are logged for \
             Vehicle_Index {index}, so the reading above is the first \
             record's (Land_Rover_Stats) and `hp_matches_saved_record` is \
             how it is known not to be this vehicle's"
        ));
    }
    Ok(Some(VehicleSection {
        index,
        name: vehicle_name(index),
        fighter_id: VEHICLE_FIGHTER_ID,
        hp,
        max_hp: if matches { saved.max_hp } else { None },
        hp_matches_saved_record: matches,
        saved_record: saved,
        saved_record_columns: columns.clone(),
        hp_column: VEHICLE_HP_COLUMN,
        derivation: "the party side is `loc_78EE`'s vehicle fighter (ps4.asm:11408): \
                     its HP is `Vehicle_Stats + curr_hp` ($FFFF470E), logged as \
                     vehicle_fighter_hp; `Vehicle_Index` ($FFFFF43C) names the \
                     vehicle, and the saved record it was built from is \
                     Saved_Vehicle_Stats ($FFFFFA80 + (index - 1) * $20)",
        undetermined,
    }))
}
