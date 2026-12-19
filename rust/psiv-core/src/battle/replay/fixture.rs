//! The fixture's shape, as `oracle.fixture` writes it.
//!
//! The schema is additive: everything the forced captures added - an action's
//! `kind` and `ability`, the `vehicle` section, an outcome's `defeat` and
//! `dead_party_ids` - is optional, so a fixture extracted before them still
//! reads, and `format_version` stays 1. Those older fields keep their meaning:
//! an action with no `kind` is a physical attack (`Kind::Attack`).

use serde::Deserialize;

/// The one fixture version this harness reads.
pub(crate) const FORMAT_VERSION: u32 = 1;

#[derive(Debug, Deserialize)]
pub(crate) struct Fixture {
    pub(crate) format_version: u32,
    pub(crate) provenance: Provenance,
    pub(crate) formation: Formation,
    pub(crate) party: Vec<PartyEntry>,
    /// The live forty-byte inventory, including holes, for scripted ITEM commands.
    #[serde(default)]
    pub(crate) inventory: Option<Vec<u8>>,
    /// A vehicle battle's party side (`loc_78EE`, `ps4.asm:11408`).
    #[serde(default)]
    pub(crate) vehicle: Option<VehicleSection>,
    pub(crate) rolls: RollTable,
    pub(crate) outside_rolls: RollTable,
    pub(crate) rounds: Vec<Round>,
    pub(crate) outcome: OutcomeEntry,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Provenance {
    pub(crate) trace_sha256: String,
    /// The frame the opening draw landed on, or `null` for a battle that drew
    /// none - a vehicle battle rolls no `loc_B62A`.
    #[serde(default)]
    #[expect(
        dead_code,
        reason = "deserialized from oracle battle fixture JSON schema"
    )]
    pub(crate) priority_frame: Option<u32>,
    pub(crate) roll_count: u32,
    pub(crate) battle_roll_count: u32,
    pub(crate) roll_column: RollColumn,
    /// The capture's own durable party patch, when it had one: the party-side
    /// fighter's two HP cells were written the same value at the battle's start
    /// (`rust/psiv-oracle/src/force/durable.rs`), so the start state the fixture carries is
    /// the capture's rather than the tape's.
    #[serde(default)]
    pub(crate) hp_patch: Option<HpPatch>,
    #[expect(
        dead_code,
        reason = "deserialized from oracle battle fixture JSON schema"
    )]
    pub(crate) undetermined: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct HpPatch {
    /// The HP the capture wrote to both cells.
    pub(crate) hp: u16,
    /// The members (or, in a vehicle battle, the vehicle) the extractor saw
    /// reading that HP; which entry a patch landed on is read off its cells.
    #[serde(default)]
    #[expect(
        dead_code,
        reason = "deserialized from oracle battle fixture JSON schema"
    )]
    pub(crate) members: Vec<String>,
    #[serde(default)]
    #[expect(
        dead_code,
        reason = "deserialized from oracle battle fixture JSON schema"
    )]
    pub(crate) vehicle: bool,
}

#[derive(Debug, Deserialize)]
pub(crate) struct RollColumn {
    pub(crate) agrees: u32,
    pub(crate) subtracts_low_word: u32,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Formation {
    pub(crate) ambush_chance: u8,
    pub(crate) run_chance: u8,
    pub(crate) drop_rate: u8,
    pub(crate) priority: u16,
    /// The `Event_Battle_Index` a forced event capture wrote
    /// (`psiv-oracle fixture --event-battle`); absent for an encounter.
    #[serde(default)]
    pub(crate) event_battle_index: Option<u8>,
    pub(crate) enemies: Vec<FormationEnemyEntry>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct FormationEnemyEntry {
    pub(crate) formation_slot: u8,
    pub(crate) id: u8,
    pub(crate) enemy_id: u16,
    pub(crate) hp: u16,
    pub(crate) status: u8,
    pub(crate) strength: u16,
    pub(crate) mental: u16,
    pub(crate) agility: u16,
    pub(crate) dexterity: u16,
    pub(crate) attack: u16,
    pub(crate) defence: u16,
}

#[derive(Debug, Deserialize)]
pub(crate) struct PartyEntry {
    #[serde(default)]
    pub(crate) character_id: Option<u8>,
    /// Independently observed $80-byte record; decoded by the retail codec.
    #[serde(default)]
    pub(crate) record: Option<Vec<u8>>,
    pub(crate) id: u8,
    pub(crate) name: String,
    pub(crate) level: u16,
    pub(crate) hp: u16,
    pub(crate) max_hp: u16,
    pub(crate) tp: u16,
    pub(crate) max_tp: u16,
    pub(crate) status: u8,
    pub(crate) strength: u16,
    pub(crate) mental: u16,
    pub(crate) agility: u16,
    pub(crate) dexterity: u16,
    pub(crate) attack: u16,
    pub(crate) defence: u16,
}

/// A vehicle battle's party side: the one fighter `loc_78EE` (`ps4.asm:11408`)
/// seats from `Vehicle_Stats`, and the saved record the log shows behind it.
#[derive(Debug, Deserialize)]
pub(crate) struct VehicleSection {
    /// `Vehicle_Index` (`$FFFFF43C`): 1 Land Rover, 2 Ice Digger,
    /// 3 Hydrofoil (`constants:2385`).
    pub(crate) index: u16,
    /// The party-side slot the vehicle fights from.
    pub(crate) fighter_id: u8,
    /// `Vehicle_Stats + curr_hp` (`$FFFF470E`) at the battle's first frame.
    pub(crate) hp: i32,
    /// The battle copy's maximum: `null` unless the saved record's own HP
    /// equalled the fighter's at the battle's first frame, which is what makes
    /// the saved record the copy's source rather than a coincidence.
    #[serde(default)]
    pub(crate) max_hp: Option<u16>,
    pub(crate) saved_record: SavedRecord,
}

#[derive(Debug, Deserialize)]
pub(crate) struct SavedRecord {
    #[serde(default)]
    pub(crate) hp: Option<i32>,
    #[serde(default)]
    #[expect(
        dead_code,
        reason = "deserialized from oracle battle fixture JSON schema"
    )]
    pub(crate) max_hp: Option<u16>,
    #[serde(default)]
    pub(crate) skill_mask: Option<u8>,
    #[serde(default)]
    pub(crate) skill1_current: Option<u8>,
    #[serde(default)]
    pub(crate) skill1_max: Option<u8>,
}

/// The fixture's roll table: one row per call, and the column names it was
/// written with so a reader cannot mix them up silently.
#[derive(Debug, Deserialize)]
pub(crate) struct RollTable {
    pub(crate) columns: Vec<String>,
    pub(crate) rows: Vec<RollRow>,
}

/// `[frame, roll, role, target, pass, round, action]`. A tuple rather than a
/// map: the table is 134 rows, and `json.dump` puts every array element on its
/// own line.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct RollRow(
    pub(crate) u32,
    pub(crate) u16,
    pub(crate) String,
    pub(crate) Option<u8>,
    pub(crate) u8,
    pub(crate) u16,
    pub(crate) u8,
);

#[derive(Debug, Clone)]
pub(crate) struct Roll {
    pub(crate) frame: u32,
    pub(crate) roll: u16,
    pub(crate) role: String,
    pub(crate) target: Option<u8>,
    pub(crate) pass_number: u8,
    pub(crate) round: u16,
    pub(crate) action: u8,
}

pub(crate) const ROLL_COLUMNS: [&str; 7] =
    ["frame", "roll", "role", "target", "pass", "round", "action"];

impl RollTable {
    pub(crate) fn rolls(&self) -> Vec<Roll> {
        assert_eq!(self.columns, ROLL_COLUMNS, "the roll table's columns");
        self.rows
            .iter()
            .map(|row| Roll {
                frame: row.0,
                roll: row.1,
                role: row.2.clone(),
                target: row.3,
                pass_number: row.4,
                round: row.5,
                action: row.6,
            })
            .collect()
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct Round {
    pub(crate) round: u16,
    pub(crate) order_frame: u32,
    pub(crate) order: Vec<u8>,
    pub(crate) ordering: Vec<u16>,
    /// What each party-side fighter was told to do this round, one entry per
    /// fighter the queue held (`rust/psiv-oracle/src/fixture/assembly.rs`'s `command_entry`).
    ///
    /// The entries are the cartridge's own `Character_Command_Data` cells
    /// (`constants:2005-2011`): the `id` is the party-side fighter id and
    /// `target` the cell the command phase left, `-1` for an attack whose reach
    /// is the whole side (`ps4.asm:8464`). A capture taken before the `bcmd`
    /// group existed carries no `target` at all, which is not the same claim as
    /// `-1` and is why the field is an `Option`.
    #[serde(default)]
    pub(crate) commands: Vec<CommandEntry>,
    pub(crate) roll_count: u32,
    pub(crate) actions: Vec<Action>,
    #[serde(default)]
    pub(crate) inventory_after: Option<Vec<u8>>,
    #[serde(default)]
    pub(crate) state_after: Option<Vec<EndState>>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct EndState {
    pub(crate) id: u8,
    pub(crate) hp: u16,
    pub(crate) status: u8,
    pub(crate) tp: Option<u16>,
    pub(crate) enemy_id: Option<u16>,
    pub(crate) mental_defence: Option<u16>,
    #[serde(default)]
    pub(crate) str_bat: Option<u8>,
    #[serde(default)]
    pub(crate) men_bat: Option<u8>,
    #[serde(default)]
    pub(crate) agi_bat: Option<u8>,
    #[serde(default)]
    pub(crate) dex_bat: Option<u8>,
    #[serde(default)]
    pub(crate) atk_bat: Option<u16>,
    #[serde(default)]
    pub(crate) dfs_bat: Option<u16>,
    #[serde(default)]
    pub(crate) mdfs_bat: Option<u16>,
    #[serde(default)]
    pub(crate) elements: Option<[u8; 14]>,
    #[serde(default)]
    pub(crate) shadows: Option<[u8; 14]>,
    #[serde(default)]
    pub(crate) uses: Option<[u8; 8]>,
}

/// One party member's round command, as `Character_Command_Data` held it.
#[derive(Debug, Deserialize)]
pub(crate) struct CommandEntry {
    /// The one-based party-side fighter id the command belongs to.
    pub(crate) id: u8,
    /// The selected cartridge command, not an inferred default attack.
    pub(crate) command: String,
    #[serde(default)]
    pub(crate) ability: Option<u8>,
    #[serde(default)]
    pub(crate) source: Option<CommandSource>,
    /// The command's target cell, absent for a capture with no `bcmd` columns.
    #[serde(default)]
    pub(crate) target: Option<i16>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum CommandSource {
    Inventory(u8),
    Equipment(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Kind {
    /// A physical attack - and what every action of the older fixtures is, the
    /// `kind` field being one the forced captures added.
    #[default]
    Attack,
    /// An enemy's ability, resolved on the slots the log shows it moving.
    Ability,
    /// An enemy's ability that spent the turn without an effect.
    Wasted,
    Technique,
    Skill,
    Item,
    Defend,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Action {
    pub(crate) actor: u8,
    pub(crate) start_frame: u32,
    pub(crate) end_frame: u32,
    #[expect(
        dead_code,
        reason = "deserialized from oracle battle fixture JSON schema"
    )]
    pub(crate) hit_frame: Option<u32>,
    pub(crate) roll_count: u32,
    #[serde(default)]
    pub(crate) kind: Kind,
    /// The ability id the log's `eN_ability` byte held for this action.
    #[serde(default)]
    pub(crate) ability: Option<u8>,
    /// The cited no-object arm's clear-and-return snapshot: the stored id
    /// is zero, not the chosen id. The extractor retains that uncertainty.
    #[serde(default)]
    pub(crate) ability_cleared: bool,
    pub(crate) targets: Vec<Target>,
    /// The party-side fighters alive when the action opened; the comparator
    /// reads the targets it resolves, so this is the fixture's own record of
    /// what the log had to aim at.
    #[expect(
        dead_code,
        reason = "deserialized from oracle battle fixture JSON schema"
    )]
    pub(crate) living_opponents: Vec<u8>,
    /// What the action moved on any fighter, either side. `targets` is the
    /// acting side's opponents, which is what a swing can touch; an enemy
    /// ability can touch its own side, and a status or stat effect leaves its
    /// mark in a byte rather than in a damage word
    /// (`rust/psiv-oracle/src/fixture/observations/`'s `action_effects`).
    #[serde(default)]
    pub(crate) effect: Effect,
}

/// An action's effects, as the log shows them.
///
/// The status bytes are compared both ways (the bits the log gained are the
/// bits the port's `StatusInflicted` events carry), and so are the battle
/// cells (`agi_bat`, `atk_bat`, `dfs_bat`) and the deaths (a fighter whose HP
/// the action took to zero is one the port's turn reports as `Died`). The HP a
/// swing or a damage ability leaves is also compared through each target's
/// `hp_after`; the other stat cells are recorded for a reader and for the extractor's own reading of *whether* an ability resolved
/// (`rust/psiv-oracle/src/fixture/enemies.rs`) - the extractor logs the *derived* attack and
/// defence cells (`$24`, `$28`), which a battle buff never moves, so an attack
/// or defence change shows only in the damage a later action deals.
#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct Effect {
    /// `[fighter id, status before, status after]` for every fighter whose
    /// status byte the action moved.
    #[serde(default)]
    pub(crate) status: Vec<(u8, u32, u32)>,
    /// `[fighter id, hp before, hp after]` for every fighter whose HP the
    /// action moved.
    #[serde(default)]
    pub(crate) hp: Vec<(u8, i32, i32)>,
    /// `[fighter id, field, before, after]` for every battle stat cell the
    /// action moved.
    #[serde(default)]
    pub(crate) stats: Vec<(u8, String, i32, i32)>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Target {
    pub(crate) id: u8,
    pub(crate) hit: String,
    pub(crate) damage: Option<u16>,
    #[expect(
        dead_code,
        reason = "deserialized from oracle battle fixture JSON schema"
    )]
    pub(crate) damage_frame: Option<u32>,
    pub(crate) hp_after: i32,
    pub(crate) died: bool,
}

#[derive(Debug, Deserialize)]
pub(crate) struct OutcomeEntry {
    pub(crate) victory: bool,
    #[serde(default)]
    pub(crate) defeat: bool,
    /// The capture stopped at `--max-rounds` with the battle still running:
    /// neither side fell inside the fixture's rounds, and the replay compares
    /// exactly those rounds rather than expecting an outcome.
    #[serde(default)]
    pub(crate) truncated: bool,
    #[serde(default)]
    #[expect(
        dead_code,
        reason = "deserialized from oracle battle fixture JSON schema"
    )]
    pub(crate) rounds_captured: u32,
    pub(crate) dead_enemy_ids: Vec<u8>,
    #[serde(default)]
    #[expect(
        dead_code,
        reason = "deserialized from oracle battle fixture JSON schema"
    )]
    pub(crate) dead_party_ids: Vec<u8>,
    pub(crate) experience_total: u16,
    pub(crate) meseta: u16,
}

/// A fixture, parsed and checked for the version this harness reads.
pub(crate) fn fixture(json: &str) -> Fixture {
    let parsed: Fixture =
        serde_json::from_str(json).expect("the fixture is the extractor's output");
    assert_eq!(
        parsed.format_version, FORMAT_VERSION,
        "a fixture version this test reads"
    );
    parsed
}
