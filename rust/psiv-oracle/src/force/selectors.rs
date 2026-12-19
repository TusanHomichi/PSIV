//! How a group is forced, and which vehicle fights it.
//!
//! Direct port of `oracle/force/selectors.py`.

use super::errors::ForceError;
use super::pack::Pack;

/// `VehicleData`'s records, in `Vehicle_Index` order (`ps4.constants.asm:604`).
pub const VEHICLE_NAMES: &[(i64, &str)] = &[(1, "Land Rover"), (2, "Ice Digger"), (3, "Hydrofoil")];
/// First valid `Vehicle_Index` value.
pub const VEHICLE_INDEX_FIRST: i64 = 1;
/// Last valid `Vehicle_Index` value.
pub const VEHICLE_INDEX_LAST: i64 = 3;

/// `Field_Map_Index` for Motavia (`MapID_Motavia`, `ps4.constants.asm:1067`).
pub const MOTA_MAP_INDEX: i64 = 0;
/// `Field_Map_Index` for Dezolis (`MapID_Dezolis`, `ps4.constants.asm:1068`).
pub const DEZO_MAP_INDEX: i64 = 1;

/// `{group: Field_Map_Index}` for the four vehicle tables (`ps4.asm:11825-11839`).
pub const VEHICLE_TABLES: &[(i64, i64)] = &[
    (8, MOTA_MAP_INDEX),
    (9, MOTA_MAP_INDEX),
    (10, MOTA_MAP_INDEX),
    (13, DEZO_MAP_INDEX),
];

/// Vehicles mountable in each region (boarding flags `ps4.asm:117189-117197`
/// and `Cutscene_DarkForce1Defeated` `ps4.asm:156378`).
pub const REGION_VEHICLES: &[(i64, &[i64])] =
    &[(MOTA_MAP_INDEX, &[1, 2, 3]), (DEZO_MAP_INDEX, &[2])];

/// Default vehicle per region when `--vehicle` is omitted.
pub const REGION_DEFAULT_VEHICLE: &[(i64, i64)] = &[(MOTA_MAP_INDEX, 1), (DEZO_MAP_INDEX, 2)];

/// `Mota_Battle_BG_Index` per Motavia vehicle table (`ps4.asm:11833-11838`).
pub const MOTA_BATTLE_BG_INDEX: &[(i64, i64)] = &[(9, 1), (10, 3)];

#[must_use]
pub fn vehicle_name(index: i64) -> &'static str {
    VEHICLE_NAMES
        .iter()
        .find_map(|&(id, name)| (id == index).then_some(name))
        .unwrap_or("")
}

#[must_use]
pub fn vehicle_table_region(group: i64) -> Option<i64> {
    VEHICLE_TABLES
        .iter()
        .find_map(|&(g, region)| (g == group).then_some(region))
}

#[must_use]
pub fn region_allowed_vehicles(region: i64) -> &'static [i64] {
    REGION_VEHICLES
        .iter()
        .find_map(|&(r, allowed)| (r == region).then_some(allowed))
        .unwrap_or(&[])
}

#[must_use]
pub fn region_default_vehicle(region: i64) -> i64 {
    REGION_DEFAULT_VEHICLE
        .iter()
        .find_map(|&(r, v)| (r == region).then_some(v))
        .unwrap_or(1)
}

#[must_use]
pub fn mota_bg_index(group: i64) -> i64 {
    MOTA_BATTLE_BG_INDEX
        .iter()
        .find_map(|&(g, bg)| (g == group).then_some(bg))
        .unwrap_or(0)
}

/// How a group is forced, and which RAM cells that takes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selector {
    pub group: i64,
    /// `"map"`, `"grid"`, `"vehicle"`, or `"event"`.
    pub kind: String,
    pub label: String,
    /// `(ram_map field, value)` written one frame after the encounter fires.
    pub cells: Vec<(String, i64)>,
    /// Which of those cells are restored one frame after the draw.
    pub restore: Vec<String>,
    /// Vehicle index seated by a `"vehicle"` selector, else `0`.
    pub vehicle: i64,
}

impl Selector {
    #[must_use]
    pub fn vehicle_name(&self) -> &'static str {
        vehicle_name(self.vehicle)
    }
}

/// Reject a `--vehicle` value `VehicleData` has no record for (`ps4.asm:11295-11307`).
pub fn check_vehicle(vehicle: i64) -> Result<(), ForceError> {
    if (VEHICLE_INDEX_FIRST..=VEHICLE_INDEX_LAST).contains(&vehicle) {
        return Ok(());
    }
    let records = VEHICLE_NAMES
        .iter()
        .map(|&(index, name)| format!("{index} ({name})"))
        .collect::<Vec<_>>()
        .join(", ");
    let what = if vehicle == 0 {
        "the on-foot path - `FillBattleStats` branches away from the \
         vehicle build for zero (ps4.asm:11273-11274)"
    } else {
        "past the table's last record, which `loc_77AE` reads anyway: it \
         indexes by `Vehicle_Index - 1` with a 26-byte stride and no \
         bounds check (ps4.asm:11295-11307)"
    };
    Err(ForceError(format!(
        "--vehicle {vehicle} is not a VehicleData record ({records}): \
         Vehicle_Index {vehicle} is {what}"
    )))
}

/// Reject a vehicle the group's region cannot be ridden on.
pub fn check_vehicle_for_group(group: i64, vehicle: i64) -> Result<(), ForceError> {
    check_vehicle(vehicle)?;
    let region = vehicle_table_region(group)
        .ok_or_else(|| ForceError(format!("group {group} is not a vehicle table")))?;
    let allowed_list = region_allowed_vehicles(region);
    if allowed_list.contains(&vehicle) {
        return Ok(());
    }
    let region_name = if region == MOTA_MAP_INDEX {
        "Motavia"
    } else {
        "Dezolis"
    };
    let allowed = allowed_list
        .iter()
        .map(|&index| format!("{index} ({})", vehicle_name(index)))
        .collect::<Vec<_>>()
        .join(", ");
    let detail = if region == DEZO_MAP_INDEX {
        "no item boards a vehicle there (VehicleBoardingFlags' low nibble \
         1 is $00, ps4.asm:117189-117197, with the `Field_Map_Index & \
         $FFF0 == 0` gate at ps4.asm:123419-123465) and the only event \
         that mounts one is the Ice Digger's (Cutscene_DarkForce1Defeated, \
         ps4.asm:156378, which writes MapID_Dezolis at 156773 and \
         VehicleID_IceDigger at 156790)"
    } else {
        "VehicleBoardingFlags' low nibble 0 is $07 (ps4.asm:117189-117197)"
    };
    let cmp = if region == MOTA_MAP_INDEX {
        "== 0"
    } else {
        "!= 0"
    };
    Err(ForceError(format!(
        "--vehicle {vehicle} ({}) cannot fight the {region_name} vehicle table \
         (group {group}): that table is picked on Field_Map_Index {cmp} \
         (ps4.asm:11825-11839), and {region_name} is ridden on {allowed} - {detail}",
        vehicle_name(vehicle)
    )))
}

/// The vehicle a vehicle-table group is forced with.
pub fn region_vehicle(group: i64, vehicle: Option<i64>) -> Result<i64, ForceError> {
    let region = vehicle_table_region(group)
        .ok_or_else(|| ForceError(format!("group {group} is not a vehicle table")))?;
    match vehicle {
        None => Ok(region_default_vehicle(region)),
        Some(v) => {
            check_vehicle_for_group(group, v)?;
            Ok(v)
        }
    }
}

/// How this one group can be forced, if it can be.
pub fn selector_for_group(
    pack: &Pack,
    group: i64,
    vehicle: Option<i64>,
) -> Result<Option<Selector>, ForceError> {
    if let Some((&map_id, record)) = pack
        .maps
        .iter()
        .find(|(_, record)| record.in_table && record.group == Some(group))
    {
        return Ok(Some(Selector {
            group,
            kind: "map".to_owned(),
            label: format!(
                "map {map_id} ({}), whose Battle_EnemyFormationIndexes byte is the group index",
                record.map_symbol
            ),
            cells: vec![("map_index".to_owned(), map_id)],
            restore: vec!["map_index".to_owned()],
            vehicle: 0,
        }));
    }
    for world in [MOTA_MAP_INDEX, DEZO_MAP_INDEX] {
        let Some((x, y)) = pack.grid_cell(world, group) else {
            continue;
        };
        let grid = if world == MOTA_MAP_INDEX {
            "Battle_MotaFormationGroupIndexes"
        } else {
            "Battle_DezoFormationGroupIndexes"
        };
        return Ok(Some(Selector {
            group,
            kind: "grid".to_owned(),
            label: format!("world map {world}, position-grid cell ({x},{y}) of {grid}"),
            cells: vec![
                ("map_index".to_owned(), world),
                ("c1_x_px".to_owned(), x * 64),
                ("c1_y_px".to_owned(), y * 64),
            ],
            restore: vec![
                "map_index".to_owned(),
                "c1_x_px".to_owned(),
                "c1_y_px".to_owned(),
            ],
            vehicle: 0,
        }));
    }
    if let Some(region) = vehicle_table_region(group) {
        let index = region_vehicle(group, vehicle)?;
        return Ok(Some(Selector {
            group,
            kind: "vehicle".to_owned(),
            label: format!(
                "vehicle table {group} (Vehicle_Index {index}, {}): a battle the vehicle fights alone",
                vehicle_name(index)
            ),
            cells: vec![
                ("map_index".to_owned(), region),
                ("vehicle_index".to_owned(), index),
                ("mota_battle_bg_index".to_owned(), mota_bg_index(group)),
            ],
            restore: vec!["map_index".to_owned(), "mota_battle_bg_index".to_owned()],
            vehicle: index,
        }));
    }
    Ok(None)
}

/// Force an event battle: write `Event_Battle_Index`, nothing else
/// (`ps4.asm:11813-11819`).
#[must_use]
pub fn event_selector(index: i64) -> Selector {
    Selector {
        group: -1,
        kind: "event".to_owned(),
        label: format!(
            "Event_Battle_Index = {index}: the boss formation, with no group and no draw"
        ),
        cells: vec![("event_battle_index".to_owned(), index)],
        restore: Vec::new(),
        vehicle: 0,
    }
}

fn format_group_list(groups: &[i64]) -> String {
    let inner = groups
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    format!("[{inner}]")
}

/// Force this formation's group through the least invasive selector.
pub fn choose_selector(
    pack: &Pack,
    formation: i64,
    vehicle: Option<i64>,
) -> Result<Selector, ForceError> {
    let entries = pack.entries_for(formation);
    if entries.is_empty() {
        return Err(ForceError(format!(
            "formation {formation} (#${formation:02X}) is in no group of \
             battle/formations.json's encounter_groups, so no encounter can draw it"
        )));
    }
    let groups: Vec<i64> = entries.keys().copied().collect();
    let mut candidates = Vec::new();
    if let Some(v) = vehicle {
        check_vehicle(v)?;
        let tables: Vec<i64> = groups
            .iter()
            .copied()
            .filter(|&g| vehicle_table_region(g).is_some())
            .collect();
        if tables.is_empty() {
            let all_tables: Vec<i64> = VEHICLE_TABLES.iter().map(|&(g, _)| g).collect();
            return Err(ForceError(format!(
                "--vehicle {v} needs a vehicle-table formation, but formation {formation} \
                 sits in group(s) {} and none of them is one of the four vehicle tables {}: \
                 those are the only groups Battle_SetupEnemyData picks a vehicle for \
                 (ps4.asm:11825-11839)",
                format_group_list(&groups),
                format_group_list(&all_tables)
            )));
        }
        for group in tables {
            if let Some(sel) = selector_for_group(pack, group, Some(v))? {
                candidates.push(sel);
            }
        }
    } else {
        for group in &groups {
            if let Some(sel) = selector_for_group(pack, *group, None)? {
                candidates.push(sel);
            }
        }
        if candidates.is_empty() {
            return Err(ForceError(format!(
                "formation {formation} sits in group(s) {} and none of them is reachable: \
                 no map carries the group, neither position grid has a cell for it, and \
                 it is not a vehicle table",
                format_group_list(&groups)
            )));
        }
    }
    let rank = |kind: &str| match kind {
        "map" => 0,
        "grid" => 1,
        "vehicle" => 2,
        _ => 3,
    };
    candidates.sort_by_key(|sel| rank(&sel.kind));
    Ok(candidates.remove(0))
}
