//! What the RAM log shows: the fighters, the queue, and one action's effects.
//!
//! Direct port of `oracle/fixture/observations.py`, split into focused
//! submodules so every non-test file stays comfortably under 1,000 lines.

pub mod effects;
pub mod windows;

use serde::Serialize;

use super::errors::FixtureError;
use super::logs::Log;

pub use effects::{
    ActionEffects, ActionTarget, EFFECT_FIELDS, HIT_FLAG_VALUES, HIT_FLAGS, NOT_TARGETED,
    RawActionRecord, STATUS_EFFECT_BITS, action_effects, action_record, hit_flag_column, hit_flags,
    pass_frame,
};
pub use windows::{
    ORDER_ENTRIES, action_windows, decided_frame, enemies_loaded, enemy_slots, round_frames,
    round_tail_frames, turn_order, victory_declared, wiped_out,
};

/// `loc_266C` clamps every stored damage to this range.
pub const DAMAGE_STORED: (i64, i64) = (1, 999);

/// The roll table's columns, in order.
pub const ROLL_COLUMNS: &[&str] = &["frame", "roll", "role", "target", "pass", "round", "action"];

/// Party stat column suffixes read at battle start.
pub const PARTY_NAMES: &[&str] = &[
    "level", "hp", "maxhp", "tp", "maxtp", "status", "str", "agi", "agi_bat", "dex", "atk", "dfs",
    "men", "exp",
];

/// One-based fighter ids for party slots 1..=5.
pub const PARTY_IDS: &[(&str, u16)] = &[
    ("alys", 1),
    ("chaz", 2),
    ("hahn", 3),
    ("party4", 4),
    ("party5", 5),
];

/// Enemy stat column suffixes read at battle start.
pub const ENEMY_NAMES: &[&str] = &[
    "id", "hp", "maxhp", "status", "agi_bat", "atk", "dfs", "str_bat", "men_bat", "dex_bat",
];

/// Default HP column name per one-based fighter id.
pub const HP_COLUMNS: &[(u16, &str)] = &[
    (1, "alys_hp"),
    (2, "chaz_hp"),
    (3, "hahn_hp"),
    (4, "party4_hp"),
    (5, "party5_hp"),
    (6, "e1_hp"),
    (7, "e2_hp"),
    (8, "e3_hp"),
    (9, "e4_hp"),
];

/// One party member's live state at battle start (plus optional start RAM fields).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PartyMember {
    pub id: u16,
    pub name: String,
    pub level: i64,
    pub hp: i64,
    pub max_hp: i64,
    pub tp: i64,
    pub max_tp: i64,
    pub status: i64,
    pub strength: i64,
    pub mental: i64,
    pub agility: i64,
    pub dexterity: i64,
    pub attack: i64,
    pub defence: i64,
    pub experience: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub character_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub record: Option<Vec<u8>>,
}

/// One enemy's live state at battle start.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct EnemyStart {
    pub formation_slot: u16,
    pub id: u16,
    pub enemy_id: i64,
    pub hp: i64,
    pub max_hp: i64,
    pub status: i64,
    pub strength: i64,
    pub mental: i64,
    pub agility: i64,
    pub dexterity: i64,
    pub attack: i64,
    pub defence: i64,
}

/// The log's HP column for a one-based fighter id, when it has one.
#[must_use]
pub fn hp_column(fighter_id: u16) -> Option<&'static str> {
    HP_COLUMNS
        .iter()
        .find_map(|&(id, col)| (id == fighter_id).then_some(col))
}

/// `cmpi.w #5, d0 / bgt`: ids `1..=5` are `"party"`, `6..=9` are `"enemy"`.
#[must_use]
pub const fn side_of(fighter_id: u16) -> &'static str {
    if fighter_id <= 5 { "party" } else { "enemy" }
}

/// Read `{field: value}` for one fighter's columns at `frame`.
pub fn stat_block<'a>(
    log: &Log,
    frame: i64,
    prefix: &str,
    names: &[&'a str],
) -> Result<std::collections::HashMap<&'a str, i64>, FixtureError> {
    let mut out = std::collections::HashMap::with_capacity(names.len());
    for &name in names {
        out.insert(name, log.num(frame, &format!("{prefix}_{name}"))?);
    }
    Ok(out)
}

/// The party's and enemies' live state at the battle's first frame.
pub fn battle_start(
    log: &Log,
    frame: i64,
) -> Result<(Vec<PartyMember>, Vec<EnemyStart>), FixtureError> {
    let mut party = Vec::new();
    for &(prefix, index) in PARTY_IDS {
        if index > 3 && !log.has(&format!("{prefix}_hp")) {
            continue;
        }
        let block = stat_block(log, frame, prefix, PARTY_NAMES)?;
        let mut member = PartyMember {
            id: index,
            name: prefix.to_ascii_uppercase(),
            level: block["level"],
            hp: block["hp"],
            max_hp: block["maxhp"],
            tp: block["tp"],
            max_tp: block["maxtp"],
            status: block["status"],
            strength: block["str"],
            mental: block["men"],
            agility: block["agi_bat"],
            dexterity: block["dex"],
            attack: block["atk"],
            defence: block["dfs"],
            experience: block["exp"],
            character_id: None,
            record: None,
        };
        if log.has(&format!("{prefix}_player_str_bat")) {
            member.character_id = Some(log.num(frame, &format!("menu_party_{}", index - 1))?);
            member.strength = log.num(frame, &format!("{prefix}_player_str_bat"))?;
            member.mental = log.num(frame, &format!("{prefix}_player_men_bat"))?;
            member.dexterity = log.num(frame, &format!("{prefix}_player_dex_bat"))?;
            member.attack = log.num(frame, &format!("{prefix}_player_atk_bat"))?;
            member.defence = log.num(frame, &format!("{prefix}_player_dfs_bat"))?;
        }
        party.push(member);
    }
    let mut enemies = Vec::new();
    for slot in 1..=4u16 {
        let prefix = format!("e{slot}");
        let max_hp = log.num(frame, &format!("{prefix}_maxhp"))?;
        let hp = log.num(frame, &format!("{prefix}_hp"))?;
        if max_hp == 0 || !(0 < hp && hp <= max_hp) {
            continue;
        }
        let block = stat_block(log, frame, &prefix, ENEMY_NAMES)?;
        enemies.push(EnemyStart {
            formation_slot: slot,
            id: slot + 5,
            enemy_id: block["id"],
            hp: block["hp"],
            max_hp: block["maxhp"],
            status: block["status"],
            strength: block["str_bat"],
            mental: block["men_bat"],
            agility: block["agi_bat"],
            dexterity: block["dex_bat"],
            attack: block["atk"],
            defence: block["dfs"],
        });
    }
    Ok((party, enemies))
}

/// Join every array that holds only scalars onto one line.
///
/// Mirrors `oracle/fixture/observations.py`'s `compact_leaf_arrays`.
#[must_use]
pub fn compact_leaf_arrays(text: &str) -> String {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        if line.trim_end().ends_with('[') {
            let mut depth: usize = 1;
            let mut in_string = false;
            let mut escaped = false;
            let mut end_offset = None;
            for (offset, candidate) in lines.iter().enumerate().skip(index + 1) {
                for ch in candidate.chars() {
                    if in_string {
                        if escaped {
                            escaped = false;
                        } else if ch == '\\' {
                            escaped = true;
                        } else if ch == '"' {
                            in_string = false;
                        }
                    } else if ch == '"' {
                        in_string = true;
                    } else if ch == '[' {
                        depth += 1;
                    } else if ch == ']' {
                        depth = depth.saturating_sub(1);
                    }
                }
                if depth == 0 {
                    end_offset = Some(offset);
                    break;
                }
            }
            if let Some(close_idx) = end_offset {
                let body: Vec<&str> = lines[index + 1..close_idx]
                    .iter()
                    .map(|entry| entry.trim())
                    .collect();
                if !body.is_empty()
                    && !body
                        .iter()
                        .any(|entry| entry.starts_with('{') || entry.starts_with('['))
                {
                    let joined = body
                        .iter()
                        .map(|entry| entry.trim_end_matches(','))
                        .collect::<Vec<&str>>()
                        .join(", ");
                    let close_trimmed = lines[close_idx].trim();
                    let tail = close_trimmed.strip_prefix(']').unwrap_or(close_trimmed);
                    out.push(format!("{} {joined} ]{tail}", line.trim_end()));
                    index = close_idx + 1;
                    continue;
                }
            }
        }
        out.push(line.to_owned());
        index += 1;
    }
    out.join("\n")
}
