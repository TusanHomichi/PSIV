//! Assembling one fixture: the start state, the stream, and what it did.
//!
//! Direct port of `oracle/fixture/assembly.py`.

use std::collections::BTreeSet;

use serde::Serialize;

use super::commands::{CommandEntry, action_command, command_entry, inventory_at};
use super::enemies;
use super::errors::FixtureError;
use super::logs::{Log, RamMap};
use super::observations::{
    ActionEffects, ActionTarget, EnemyStart, PartyMember, ROLL_COLUMNS, action_effects,
    action_record, action_windows, battle_start, compact_leaf_arrays, decided_frame,
    enemies_loaded, round_frames, round_tail_frames, side_of, turn_order, victory_declared,
};
use super::roles;
use super::rolls::{
    DAMAGE_RUN, RollColumnReport, group_by_frame, roll_column_report, rolls_in_window,
};
use super::state::{RoundStateEntry, round_end_frame, round_state};
use super::vehicle::{self, VehicleSection};
use crate::checks::Row;

/// The log's `Character_Command_Data` target cell per party fighter id.
pub const COMMAND_TARGET_COLUMNS: &[(u16, &str)] = &[
    (1, "cmd0_target"),
    (2, "cmd1_target"),
    (3, "cmd2_target"),
    (4, "cmd3_target"),
    (5, "cmd4_target"),
];

/// `$FFFF` in a target cell is `-1`: whole-side attack reach.
pub const NO_TARGET: i64 = -1;

/// Provenance metadata supplied by the CLI or tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FixtureMeta {
    pub tape: String,
    pub core: String,
    pub patch: String,
    pub trace: String,
    pub trace_sha256: String,
    pub log_sha256: String,
    pub trace_header: Option<Vec<String>>,
    pub log_header: Option<Vec<String>>,
}

/// Durable party HP patch observation recorded in provenance.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct HpPatchNote {
    pub hp: i64,
    pub members: Vec<String>,
    pub vehicle: bool,
    pub source: &'static str,
}

/// Fixture provenance object (exact Python key order).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Provenance {
    pub tape: String,
    pub core: String,
    pub patch: String,
    pub trace: String,
    pub trace_sha256: String,
    pub log_sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trace_header: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log_header: Option<Vec<String>>,
    pub battle_frames: [i64; 2],
    pub start_frame: i64,
    pub priority_frame: Option<i64>,
    pub action_end_frame: i64,
    pub decided_frame: Option<i64>,
    pub rewards_frame: i64,
    pub round_frames: Vec<i64>,
    pub roll_frames: Vec<i64>,
    pub roll_count: usize,
    pub battle_roll_count: usize,
    pub outside_roll_count: usize,
    pub outside_roll_summary: Vec<String>,
    pub vehicle_battle: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hp_patch: Option<HpPatchNote>,
    pub roll_convention: &'static str,
    pub roll_column: RollColumnReport,
    pub damage_run: usize,
    pub undetermined: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_ram_sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_ram_frame: Option<i64>,
}

/// Formation header and seated enemies.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Formation {
    pub ambush_chance: i64,
    pub run_chance: i64,
    pub drop_rate: i64,
    pub drop_item: i64,
    pub enemy_count: i64,
    pub priority: i64,
    pub enemies: Vec<EnemyStart>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event_battle_index: Option<i64>,
}

/// One row of a roll table: `[frame, roll, role, target, pass, round, action]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RollRow {
    pub frame: i64,
    pub roll: u16,
    pub role: &'static str,
    pub target: Option<u16>,
    pub pass: u32,
    pub round: usize,
    pub action: u16,
}

impl Serialize for RollRow {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        let mut seq = serializer.serialize_seq(Some(7))?;
        seq.serialize_element(&self.frame)?;
        seq.serialize_element(&self.roll)?;
        seq.serialize_element(self.role)?;
        seq.serialize_element(&self.target)?;
        seq.serialize_element(&self.pass)?;
        seq.serialize_element(&self.round)?;
        seq.serialize_element(&self.action)?;
        seq.end()
    }
}

/// Roll table wrapper matching `{"columns": [...], "rows": [...]}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RollTable {
    pub columns: &'static [&'static str],
    pub rows: Vec<RollRow>,
}

/// One assembled action record inside a round (exact Python key order).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ActionRecord {
    pub actor: u16,
    pub start_frame: i64,
    pub end_frame: i64,
    pub hit_frame: Option<i64>,
    pub verdict_frame: i64,
    pub rolls: Vec<[i64; 2]>,
    pub roll_count: usize,
    pub targets: Vec<ActionTarget>,
    pub round: usize,
    pub living_opponents: Vec<u16>,
    pub effect: ActionEffects,
    pub ability: i64,
    pub ability_frame: Option<i64>,
    pub ability_written: bool,
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ability_cleared: Option<bool>,
}

/// One battle round.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RoundRecord {
    pub round: usize,
    pub order_frame: i64,
    pub order: Vec<u16>,
    pub ordering: Vec<i64>,
    pub commands: Vec<CommandEntry>,
    pub roll_count: usize,
    pub actions: Vec<ActionRecord>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state_after: Option<Vec<RoundStateEntry>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inventory_after: Option<Vec<i64>>,
}

/// Battle outcome summary.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Outcome {
    pub victory: bool,
    pub defeat: bool,
    pub truncated: bool,
    pub rounds_captured: usize,
    pub dead_enemy_ids: Vec<u16>,
    pub dead_party_ids: Vec<u16>,
    pub experience_total: i64,
    pub meseta: i64,
    pub end_frame: i64,
    pub victory_frame: i64,
}

/// Complete replay fixture (exact Python key order).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Fixture {
    pub format_version: u32,
    pub provenance: Provenance,
    pub formation: Formation,
    pub party: Vec<PartyMember>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inventory: Option<Vec<i64>>,
    pub animation_hit_pass_ids: Vec<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vehicle: Option<VehicleSection>,
    pub rolls: RollTable,
    pub outside_rolls: RollTable,
    pub rounds: Vec<RoundRecord>,
    pub outcome: Outcome,
}

impl Fixture {
    /// Format as 1-space-indented JSON with `compact_leaf_arrays` and trailing newline.
    pub fn to_json_pretty(&self) -> Result<String, FixtureError> {
        let mut buf = Vec::new();
        let formatter = serde_json::ser::PrettyFormatter::with_indent(b" ");
        let mut ser = serde_json::Serializer::with_formatter(&mut buf, formatter);
        self.serialize(&mut ser)
            .map_err(|err| FixtureError(format!("serializing fixture: {err}")))?;
        let text = String::from_utf8(buf)
            .map_err(|err| FixtureError(format!("fixture JSON is not UTF-8: {err}")))?;
        let mut compacted = compact_leaf_arrays(&text);
        compacted.push('\n');
        Ok(compacted)
    }

    /// Format as minified single-line JSON with trailing newline.
    pub fn to_json_minified(&self) -> Result<String, FixtureError> {
        let mut text = serde_json::to_string(self)
            .map_err(|err| FixtureError(format!("serializing fixture: {err}")))?;
        text.push('\n');
        Ok(text)
    }
}

fn round_of(starts: &[i64], frame: i64) -> usize {
    starts
        .iter()
        .enumerate()
        .filter(|&(_, &round_frame)| round_frame <= frame)
        .map(|(index, _)| index + 1)
        .next_back()
        .unwrap_or(0)
}

fn hp_patch_note(party: &[PartyMember], vehicle: Option<&VehicleSection>, hp: i64) -> HpPatchNote {
    let members = party
        .iter()
        .filter(|entry| entry.hp == hp && entry.max_hp == hp)
        .map(|entry| entry.name.to_ascii_lowercase())
        .collect();
    let on_vehicle = vehicle.is_some_and(|v| v.hp == hp);
    HpPatchNote {
        hp,
        members,
        vehicle: on_vehicle,
        source: "oracle/force/durable.py: the capture patched `alys_hp`/`alys_maxhp` \
                 (and the other members', $FFFFF50E + $80k) - or the vehicle's \
                 `vehicle_fighter_hp`/`vehicle_fighter_max_hp` ($FFFF470E/$FFFF4710) \
                 in a vehicle battle - so the battle's start state in this fixture \
                 is 999 HP, not the tape's",
    }
}

fn won(
    log: &Log,
    enemies: &[EnemyStart],
    frame: i64,
    columns: &std::collections::BTreeMap<u16, &'static str>,
) -> Result<bool, FixtureError> {
    if victory_declared(log, frame)? {
        return Ok(true);
    }
    if enemies.is_empty() {
        return Ok(false);
    }
    for entry in enemies {
        if log.signed(frame, columns[&entry.id])? > 0 {
            return Ok(false);
        }
    }
    Ok(true)
}

struct LabelledFrame<'a> {
    frame: i64,
    values: &'a [u16],
    labels: Vec<roles::CallLabel>,
    round: usize,
    actor: u16,
}

/// Assemble the whole fixture from the RNG trace, RAM log, and metadata.
#[expect(
    clippy::too_many_arguments,
    reason = "matches oracle/fixture/assembly.py build_fixture signature directly"
)]
pub fn build_fixture(
    trace_rows: &[Row],
    log: &Log,
    _ram_map: &RamMap,
    first: i64,
    mut last: i64,
    meta: FixtureMeta,
    max_rounds: usize,
    hp_patch: Option<i64>,
) -> Result<Fixture, FixtureError> {
    log.require_complete(first, last)?;
    let roll_column = roll_column_report(trace_rows)?;
    let start_frame = enemies_loaded(log, first, last)?;
    let mut starts = round_frames(log, start_frame, last);
    if starts.is_empty() {
        return Err(FixtureError(
            "Battle_Turn_Order never changes: no round was found".to_owned(),
        ));
    }
    let truncated = max_rounds != 0 && starts.len() > max_rounds;
    if truncated {
        last = starts[max_rounds] - 1;
        starts.truncate(max_rounds);
    }
    let frames = group_by_frame(&rolls_in_window(trace_rows, first, last)?);
    if frames.is_empty() {
        return Err(FixtureError(format!(
            "the trace has no rolls in {first}..{last}"
        )));
    }
    let (mut party, enemy_list) = battle_start(log, start_frame)?;
    let vehicle = vehicle::vehicle_of(log, start_frame)?;
    if vehicle.is_some() {
        party.clear();
    }
    let columns = vehicle::hp_columns(vehicle.as_ref());
    let opening: Vec<i64> = frames
        .iter()
        .map(|&(frame, _)| frame)
        .filter(|&frame| start_frame <= frame && frame < starts[0])
        .collect();
    if opening.len() > 1 {
        return Err(FixtureError(format!(
            "the trace holds {} call frames between the formation load at f{start_frame} \
             and the first round at f{}: the battle opens on at most one draw",
            opening.len(),
            starts[0]
        )));
    }
    let priority_frame = opening.first().copied();

    let occupied: BTreeSet<u16> = if let Some(ref v) = vehicle {
        std::iter::once(v.fighter_id)
            .chain(enemy_list.iter().map(|e| e.id))
            .collect()
    } else {
        party
            .iter()
            .map(|p| p.id)
            .chain(enemy_list.iter().map(|e| e.id))
            .collect()
    };

    let all_roll_frames: Vec<i64> = frames.iter().map(|&(f, _)| f).collect();
    let mut windows = action_windows(log, start_frame, last, &starts, &all_roll_frames)?;
    let tails = round_tail_frames(log, start_frame, last)?;
    if windows.is_empty() {
        return Err(FixtureError(format!(
            "no action starts between {start_frame} and {last}"
        )));
    }

    let party_side: Vec<u16> = if let Some(ref v) = vehicle {
        vec![v.fighter_id]
    } else {
        party.iter().map(|p| p.id).collect()
    };
    let enemy_ids: Vec<u16> = enemy_list.iter().map(|e| e.id).collect();
    let last_window_start = windows.last().map(|w| w.1).unwrap_or(start_frame);
    let decided = decided_frame(
        log,
        &enemy_ids,
        &party_side,
        last_window_start,
        last,
        Some(&columns),
    )?;
    let action_end = decided.unwrap_or(last);
    if let Some(last_win) = windows.last_mut() {
        last_win.2 = last_win.2.min(action_end);
    }

    let beyond = frames
        .iter()
        .map(|&(frame, _)| frame)
        .find(|&frame| frame > action_end);
    let battle_won = won(log, &enemy_list, action_end, &columns)?;
    if let Some(beyond_frame) = beyond
        && !battle_won
    {
        return Err(FixtureError(format!(
            "the trace draws at f{beyond_frame} after the battle was decided at f{action_end} \
             and no enemy was defeated: the game-over sequence is not a battle action"
        )));
    }

    let animation_pass = roles::animation_hit_pass_actors(&party);
    let mut records: Vec<(ActionRecord, u32)> = Vec::with_capacity(windows.len());
    for (actor, start, end) in windows {
        let action_rolls: Vec<(i64, usize)> = frames
            .iter()
            .filter(|&&(frame, _)| start <= frame && frame <= end)
            .map(|&(frame, ref values)| (frame, values.len()))
            .collect();
        let action_roll_frames: Vec<i64> = action_rolls.iter().map(|&(f, _)| f).collect();
        let raw = action_record(
            log,
            actor,
            start,
            end,
            &action_rolls,
            &occupied,
            Some(&columns),
            &action_roll_frames,
        )?;
        let round_num = round_of(&starts, start);
        let mut living_opponents = Vec::new();
        for &id in &occupied {
            if side_of(id) != side_of(actor) && log.signed(start, columns[&id])? > 0 {
                living_opponents.push(id);
            }
        }
        let effect = action_effects(log, start, end, &occupied, Some(&columns))?;
        let (ability, ability_frame, ability_written, mut kind) = if side_of(actor) == "enemy" {
            let reading = enemies::ability_used(log, actor - 5, start, end)?;
            let has_targets = !roles::resolved_targets(&raw.targets).is_empty();
            let k = enemies::kind_of(reading.ability, has_targets, Some(&effect));
            (reading.ability, reading.ability_frame, reading.written, k)
        } else {
            let command = action_command(log, actor, start)?;
            let ab = command.as_ref().map_or(0, |c| c.ability);
            let k = command.as_ref().and_then(|c| c.command).unwrap_or("attack");
            (ab, None, false, k)
        };
        let mut targets = raw.targets;
        if side_of(actor) == "party" && matches!(kind, "technique" | "item") {
            for target in &mut targets {
                target.hit = if target.damage.is_some() {
                    "00".to_owned()
                } else {
                    "FF".to_owned()
                };
            }
        }
        let has_targets = !targets.is_empty();
        let ability_cleared = if enemies::ability_was_cleared(
            log,
            actor,
            start,
            ability,
            has_targets,
            Some(&effect),
        )? {
            kind = "wasted";
            Some(true)
        } else {
            None
        };
        records.push((
            ActionRecord {
                actor,
                start_frame: raw.start_frame,
                end_frame: raw.end_frame,
                hit_frame: raw.hit_frame,
                verdict_frame: raw.verdict_frame,
                rolls: raw.rolls,
                roll_count: raw.roll_count,
                targets,
                round: round_num,
                living_opponents,
                effect,
                ability,
                ability_frame,
                ability_written,
                kind,
                ability_cleared,
            },
            0,
        ));
    }

    let mut labelled: Vec<LabelledFrame<'_>> = Vec::new();
    for (frame, values) in &frames {
        let frame = *frame;
        if frame < starts[0] {
            let role = if frame < start_frame {
                "formation"
            } else {
                "priority"
            };
            labelled.push(LabelledFrame {
                frame,
                values: values.as_slice(),
                labels: vec![(role, None, 0); values.len()],
                round: 0,
                actor: 0,
            });
            continue;
        }
        if frame > action_end {
            labelled.push(LabelledFrame {
                frame,
                values: values.as_slice(),
                labels: vec![("item_drop", None, 0); values.len()],
                round: 0,
                actor: 0,
            });
            continue;
        }
        let mut matched = false;
        for (record, passes_done) in &mut records {
            if record.start_frame <= frame && frame <= record.end_frame {
                let labels = roles::label_calls(
                    record.actor,
                    record.kind,
                    &record.targets,
                    &record.rolls,
                    *passes_done,
                    frame,
                    values.len(),
                );
                let max_pass = labels.iter().map(|&(_, _, p)| p).max().unwrap_or(0);
                *passes_done = (*passes_done).max(max_pass);
                labelled.push(LabelledFrame {
                    frame,
                    values: values.as_slice(),
                    labels,
                    round: record.round,
                    actor: record.actor,
                });
                matched = true;
                break;
            }
        }
        if !matched {
            let r = round_of(&starts, frame);
            let round_start = starts[r - 1];
            let role = if tails
                .iter()
                .any(|&tail| round_start <= tail && tail <= frame)
            {
                "wake"
            } else {
                "order"
            };
            labelled.push(LabelledFrame {
                frame,
                values: values.as_slice(),
                labels: vec![(role, None, 0); values.len()],
                round: r,
                actor: 0,
            });
        }
    }

    let mut rolls = Vec::new();
    let mut outside = Vec::new();
    for entry in &labelled {
        let is_outside = entry
            .labels
            .first()
            .is_some_and(|&(role, _, _)| role == "formation" || role == "item_drop");
        let dest = if is_outside { &mut outside } else { &mut rolls };
        for (&roll, &(role, target, pass)) in entry.values.iter().zip(entry.labels.iter()) {
            dest.push(RollRow {
                frame: entry.frame,
                roll,
                role,
                target,
                pass,
                round: entry.round,
                action: entry.actor,
            });
        }
    }

    // Extract owned ActionRecords from tuples.
    let action_records: Vec<ActionRecord> = records.into_iter().map(|(rec, _)| rec).collect();
    let mut rounds = Vec::with_capacity(starts.len());
    for (idx, &round_frame) in starts.iter().enumerate() {
        let number = idx + 1;
        let actions: Vec<ActionRecord> = action_records
            .iter()
            .filter(|rec| rec.round == number)
            .cloned()
            .collect();
        let order_pairs = turn_order(log, round_frame)?;
        let mut commands = Vec::new();
        for &(fighter, _) in &order_pairs {
            if fighter <= 5 {
                commands.push(command_entry(log, fighter, round_frame)?);
            }
        }
        let raw_end = if number < starts.len() {
            last.min(starts[number] - 1)
        } else {
            last
        };
        let end_frame = round_end_frame(log, round_frame, raw_end)?;
        let state_after = round_state(log, end_frame, &occupied)?;
        let inventory_after = if inventory_at(log, round_frame)?.is_some() {
            inventory_at(log, end_frame)?
        } else {
            None
        };
        let roll_count = labelled
            .iter()
            .filter(|entry| entry.round == number)
            .map(|entry| entry.values.len())
            .sum();
        rounds.push(RoundRecord {
            round: number,
            order_frame: round_frame,
            order: order_pairs.iter().map(|&(f, _)| f).collect(),
            ordering: order_pairs.iter().map(|&(_, v)| v).collect(),
            commands,
            roll_count,
            actions,
            state_after,
            inventory_after,
        });
    }
    if rounds.iter().any(|r| r.actions.is_empty()) {
        return Err(FixtureError(
            "a round has no action: the windows and the queue fills disagree".to_owned(),
        ));
    }

    let mut dead_party_ids = Vec::new();
    for &id in &party_side {
        if log.signed(action_end, columns[&id])? <= 0 {
            dead_party_ids.push(id);
        }
    }
    let mut dead_enemy_ids = Vec::new();
    for entry in &enemy_list {
        if log.signed(action_end, columns[&entry.id])? <= 0 {
            dead_enemy_ids.push(entry.id);
        }
    }
    let final_exp = log.num(last, "battle_exp_total")?;
    let mut rewards_frame = action_end;
    for frame in action_end..=last {
        if log.contains_frame(frame) && log.num(frame, "battle_exp_total")? == final_exp {
            rewards_frame = frame;
            break;
        }
    }

    let mut undetermined = Vec::new();
    if !log.has("cmd0_index") {
        undetermined.push(
            "command identity: this legacy log has no command cells; \
             the tape and observed physical actions establish attack"
                .to_owned(),
        );
    }
    undetermined.push(
        "a miss and an untargeted slot both read $FF in Fighters_Hit_Flags, \
         so a $FF slot with an unmoved damage word is reported raw rather than guessed"
            .to_owned(),
    );
    undetermined.push(
        "a damage word rewritten to the value it already held is invisible, \
         so `damage_frame: null` means unobserved, not unwritten"
            .to_owned(),
    );
    undetermined.push(
        "hp is sampled once a frame and retail subtracts inside the animation \
         state machine, so a slot's HP reading is the value at the end of its action's window"
            .to_owned(),
    );
    undetermined.push(
        "an enemy action's `kind` is the log's reading of the ability id and \
         what it left behind (damage, or nothing), not the routine the cartridge ran: \
         an ability whose effect no slot shows is `wasted` whether it spent the turn \
         by the FloatMine fall-through or by resolving against a target the log cannot see"
            .to_owned(),
    );
    if let Some(ref v) = vehicle {
        undetermined.push(format!(
            "a vehicle battle's fields: {}",
            v.undetermined.join("; ")
        ));
    }

    let total_roll_count: usize = frames.iter().map(|(_, values)| values.len()).sum();
    let battle_roll_count = rolls.len();
    let outside_roll_count = outside.len();
    let outside_roll_summary: Vec<String> = outside
        .iter()
        .map(|row| format!("{} at frame {}", row.role, row.frame))
        .collect();
    let hp_patch_note = hp_patch.map(|hp| hp_patch_note(&party, vehicle.as_ref(), hp));
    let start_inventory = inventory_at(log, start_frame)?;
    let formation_priority = log.num(priority_frame.unwrap_or(start_frame), "battle_priority")?;

    Ok(Fixture {
        format_version: 1,
        provenance: Provenance {
            tape: meta.tape,
            core: meta.core,
            patch: meta.patch,
            trace: meta.trace,
            trace_sha256: meta.trace_sha256,
            log_sha256: meta.log_sha256,
            trace_header: meta.trace_header,
            log_header: meta.log_header,
            battle_frames: [first, last],
            start_frame,
            priority_frame,
            action_end_frame: action_end,
            decided_frame: decided,
            rewards_frame,
            round_frames: starts,
            roll_frames: all_roll_frames,
            roll_count: total_roll_count,
            battle_roll_count,
            outside_roll_count,
            outside_roll_summary,
            vehicle_battle: vehicle.is_some(),
            hp_patch: hp_patch_note,
            roll_convention: "roll = (hv + frame_count - the word at $FFFFEF0C) & $FFFF; \
                              the subtrahend is the seed longword's high half, which is \
                              what a 68000 reads at (RNG_Seed).w, and every row of the \
                              trace's own roll column is checked against it",
            roll_column,
            damage_run: DAMAGE_RUN,
            undetermined,
            start_ram_sha256: None,
            start_ram_frame: None,
        },
        formation: Formation {
            ambush_chance: log.num(start_frame, "enemy_ambush_chance")?,
            run_chance: log.num(start_frame, "enemy_run_chance")?,
            drop_rate: log.num(start_frame, "item_drop_rate")?,
            drop_item: log.num(start_frame, "dropped_item")?,
            enemy_count: log.num(start_frame, "enemy_count")?,
            priority: formation_priority,
            enemies: enemy_list,
            event_battle_index: None,
        },
        party,
        inventory: start_inventory,
        animation_hit_pass_ids: animation_pass.into_iter().collect(),
        vehicle,
        rolls: RollTable {
            columns: ROLL_COLUMNS,
            rows: rolls,
        },
        outside_rolls: RollTable {
            columns: ROLL_COLUMNS,
            rows: outside,
        },
        outcome: Outcome {
            victory: battle_won,
            defeat: !party_side.is_empty() && dead_party_ids.len() == party_side.len(),
            truncated,
            rounds_captured: rounds.len(),
            dead_enemy_ids,
            dead_party_ids,
            experience_total: log.num(rewards_frame, "battle_exp_total")?,
            meseta: log.num(rewards_frame, "battle_meseta_total")?,
            end_frame: action_end,
            victory_frame: action_end,
        },
        rounds,
    })
}
