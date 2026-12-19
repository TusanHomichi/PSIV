//! The list: which formations the Motavia sweep captures, computed from the pack.
//!
//! `Battle_SetupEnemyData` (`ps4.asm:11813`) picks a group and then an entry in it,
//! so "which formations can the Motavia overworld and its vehicle tables draw" is
//! the union of the ids the eleven Motavia groups hold:
//!
//! * groups **0-7** are the overworld's own - a map's
//!   `Battle_EnemyFormationIndexes` byte, or the position grid's cell for the
//!   chunk the party stands on (`loc_7E4C`, `ps4.asm:11841-11859`);
//! * groups **8, 9, 10** are the Motavia vehicle tables, which
//!   `Battle_SetupEnemyData` picks by region when the map byte is `<= 1` and
//!   `Vehicle_Index` is nonzero (`ps4.asm:11825-11839`); group 13 is Dezolis's and
//!   is not part of this sweep.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::force::{ForceError, MOTA_MAP_INDEX, Pack, REGION_DEFAULT_VEHICLE};

/// The Motavia overworld's own groups: on foot.
pub const FOOT_GROUPS: &[i64] = &[0, 1, 2, 3, 4, 5, 6, 7];
/// The Motavia vehicle tables (`ps4.asm:11825-11839`).
pub const VEHICLE_GROUPS: &[i64] = &[8, 9, 10];
/// All Motavia encounter groups (on-foot followed by vehicle tables).
pub const MOTAVIA_GROUPS: &[i64] = &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10];

/// One formation the sweep captures, and how it is reached.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Formation {
    pub formation: i64,
    /// Every Motavia group holding it, ascending.
    pub groups: Vec<i64>,
    /// `"foot"` for a formation reachable in groups 0-7, `"vehicle"` for one
    /// that is only in a vehicle table.
    pub kind: String,
    /// The `--vehicle` the capture is told to use, for `kind == "vehicle"`.
    pub vehicle: Option<i64>,
}

impl Formation {
    /// Hex formatting matching the sweep records (`0x05`, `0x1A`).
    #[must_use]
    pub fn hex(&self) -> String {
        format!("0x{:02X}", self.formation)
    }

    /// JSON representation matching the Python sweep record shape.
    #[must_use]
    pub fn as_json(&self) -> Value {
        json!({
            "formation": self.formation,
            "hex": self.hex(),
            "groups": self.groups,
            "kind": self.kind,
            "vehicle": self.vehicle,
        })
    }
}

/// Every distinct formation id in the Motavia groups, in id order.
pub fn list_formations(pack: &Pack) -> Result<Vec<Formation>, ForceError> {
    let mut foot: BTreeMap<i64, BTreeSet<i64>> = BTreeMap::new();
    let mut vehicle: BTreeMap<i64, BTreeSet<i64>> = BTreeMap::new();
    let mut all_ids: BTreeSet<i64> = BTreeSet::new();

    for &group in MOTAVIA_GROUPS {
        let Some(entries) = pack.groups.get(&group) else {
            return Err(ForceError(format!(
                "battle/formations.json's encounter_groups has no group {group}: \
                 the sweep's Motavia groups are 0-7 (on foot) and 8, 9, 10 (the vehicle tables)"
            )));
        };
        let is_foot = FOOT_GROUPS.contains(&group);
        let seen = if is_foot { &mut foot } else { &mut vehicle };
        for &formation in entries {
            seen.entry(formation).or_default().insert(group);
            all_ids.insert(formation);
        }
    }

    let default_vehicle = REGION_DEFAULT_VEHICLE
        .iter()
        .find_map(|&(map, vehicle)| (map == MOTA_MAP_INDEX).then_some(vehicle));
    let mut formations = Vec::with_capacity(all_ids.len());
    for formation in all_ids {
        let mut groups: BTreeSet<i64> = BTreeSet::new();
        let on_foot = if let Some(gs) = foot.get(&formation) {
            groups.extend(gs.iter().copied());
            true
        } else {
            false
        };
        if let Some(gs) = vehicle.get(&formation) {
            groups.extend(gs.iter().copied());
        }
        // A formation the overworld draws is captured on foot: the group is
        // what picks the table, and a vehicle only reaches one when the party
        // is mounted.
        let index = if on_foot { None } else { default_vehicle };
        formations.push(Formation {
            formation,
            groups: groups.into_iter().collect(),
            kind: if on_foot { "foot" } else { "vehicle" }.to_owned(),
            vehicle: index,
        });
    }
    Ok(formations)
}

/// Write the computed formation list JSON under `path`.
pub fn write_list(path: &Path, formations: &[Formation], source: &Value) -> Result<(), ForceError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|err| ForceError(format!("creating {}: {err}", parent.display())))?;
    }
    let body = json!({
        "source": source,
        "count": formations.len(),
        "formations": formations.iter().map(Formation::as_json).collect::<Vec<_>>(),
    });
    let mut text = serde_json::to_string_pretty(&body)
        .map_err(|err| ForceError(format!("serializing list: {err}")))?;
    text.push('\n');
    fs::write(path, text).map_err(|err| ForceError(format!("writing {}: {err}", path.display())))
}
