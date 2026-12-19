//! Validate and tabulate priority-opening captures without runtime constants.
//!
//! Ported from the retired Python `priority_measurement` module. Only ROM offsets, lengths,
//! and digests are stored here.

use std::collections::{BTreeMap, HashMap};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::checks::{Row, update_rng_seed};
use crate::rng_trace;

pub const ROM_SHA: &str = "511f35cc11f88316f8b8940e28ab298bd75a4da193672a80172884d6eb913b6a";
pub const ROM_LEN: usize = 3_145_728;

pub const WINDOWS: &[(&str, usize, usize, &str)] = &[
    (
        "priority",
        0xB62A,
        0x78,
        "f78fb3cc419b0def584fae32d8b076945da3f7663029f1153844f68aa2bb2e14",
    ),
    (
        "opening",
        0x52C2,
        0xA4,
        "3e0ff8ba33788321967d390db1169dcea59c28b17e2a4d488569b501a74f53cc",
    ),
    (
        "surprise",
        0x48F6,
        0xB6,
        "790b67355e1b9d233c9551b80bf3dfedd429ef050174d97d6a5cbc6133fae079",
    ),
    (
        "windows",
        0xFBE,
        0x6A,
        "ee64da603aa16a67f775b2631da739baac8c17606dce7c436b1c6bfc04600817",
    ),
    (
        "options",
        0x1228,
        0x54,
        "f9592a4b17e984e883992c1d0009cf90e9a6eb8d883ad6ae31e70258facbaf19",
    ),
    (
        "menu_dispatch",
        0x5380,
        0x62,
        "d6e9193078712e7a9a98fb8cafec8a1e4afd2d1626071c9cde85904750c073dd",
    ),
    (
        "order",
        0x54CC,
        0x224,
        "c286482e8b79046f758abd30c6b6ad3b4e0466b6e0b040a33d7174d6c8b819fd",
    ),
    (
        "seed",
        0x4236C,
        0x44,
        "c7a1b38f635144c48558f0dee5409cdc40d31f89a9ec2482e5f942740fa9a503",
    ),
];

/// Parsed instruction-trace event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TraceEvent {
    pub frame: i64,
    pub pc: u32,
    pub cycles: i64,
}

impl TraceEvent {
    fn to_json(self) -> Value {
        json!({
            "frame": self.frame,
            "pc": self.pc,
            "cycles": self.cycles,
        })
    }
}

/// Fail with `message` when `condition` is false.
pub fn require(condition: bool, message: impl Into<String>) -> Result<(), String> {
    if condition {
        Ok(())
    } else {
        Err(message.into())
    }
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Verify SHA-256 digests of the specified ROM byte windows.
pub fn verify_windows(data: &[u8], windows: &[(&str, usize, usize, &str)]) -> Result<(), String> {
    for &(name, start, length, expected) in windows {
        let end = start.saturating_add(length);
        let window = data.get(start..end).unwrap_or(&[]);
        require(
            window.len() == length,
            format!("truncated US window: {name}"),
        )?;
        require(
            sha256_hex(window) == expected,
            format!("US window mismatch: {name}"),
        )?;
    }
    Ok(())
}

/// Verify full US retail ROM size, digest, and instruction windows.
pub fn verify_rom(data: &[u8]) -> Result<(), String> {
    require(
        data.len() == ROM_LEN && sha256_hex(data) == ROM_SHA,
        "not the verified US ROM",
    )?;
    verify_windows(data, WINDOWS)
}

fn number(row: &Row, key: &str) -> Result<u32, String> {
    let raw = row
        .get(key)
        .ok_or_else(|| format!("missing column {key:?}"))?
        .trim();
    let stripped = raw
        .strip_prefix("0x")
        .or_else(|| raw.strip_prefix("0X"))
        .unwrap_or(raw);
    u32::from_str_radix(stripped, 16).map_err(|_| format!("invalid hex {key}: {raw:?}"))
}

fn dec(row: &Row, key: &str) -> Result<i64, String> {
    let raw = row
        .get(key)
        .ok_or_else(|| format!("missing column {key:?}"))?
        .trim();
    raw.parse::<i64>()
        .map_err(|_| format!("invalid integer {key}: {raw:?}"))
}

/// Parse instruction trace rows and verify non-decreasing frame order.
pub fn events(rows: &[Row]) -> Result<Vec<TraceEvent>, String> {
    let mut result = Vec::with_capacity(rows.len());
    for row in rows {
        result.push(TraceEvent {
            frame: dec(row, "frame")?,
            pc: number(row, "pc")?,
            cycles: dec(row, "cycles")?,
        });
    }
    require(!result.is_empty(), "empty instruction trace")?;
    require(
        result.windows(2).all(|w| w[0].frame <= w[1].frame),
        "instruction trace reordered across frames",
    )?;
    Ok(result)
}

/// Return all events matching `pc`.
#[must_use]
pub fn at(trace: &[TraceEvent], pc: u32) -> Vec<TraceEvent> {
    trace.iter().copied().filter(|r| r.pc == pc).collect()
}

/// Return the single event matching `pc`.
pub fn one(trace: &[TraceEvent], pc: u32) -> Result<TraceEvent, String> {
    let found = at(trace, pc);
    require(
        found.len() == 1,
        format!("expected one boundary {pc:06X}, got {}", found.len()),
    )?;
    Ok(found[0])
}

/// Return unique events matching `pcs` in strictly increasing trace order.
pub fn ordered(trace: &[TraceEvent], pcs: &[u32]) -> Result<Vec<TraceEvent>, String> {
    let mut indices = Vec::with_capacity(pcs.len());
    let mut found = Vec::with_capacity(pcs.len());
    for &pc in pcs {
        let matches: Vec<usize> = trace
            .iter()
            .enumerate()
            .filter_map(|(i, ev)| (ev.pc == pc).then_some(i))
            .collect();
        require(
            matches.len() == 1,
            format!("expected one boundary {pc:06X}, got {}", matches.len()),
        )?;
        indices.push(matches[0]);
        found.push(trace[matches[0]]);
    }
    require(
        indices.windows(2).all(|w| w[0] < w[1]),
        "routine boundaries missing or misordered",
    )?;
    Ok(found)
}

/// Verify the frame-by-frame RNG seed schedule from `start..=end`.
pub fn seed_schedule(
    frames: &[Row],
    rolls: &[Row],
    trace: &[TraceEvent],
    start: i64,
    end: i64,
    patched_high: u32,
) -> Result<Vec<Value>, String> {
    let log = rng_trace::by_frame(frames)?;
    require(log.len() == frames.len(), "duplicate frame sample")?;
    let calls = rng_trace::group_frames(rolls)?;
    let mut pc_calls: HashMap<i64, usize> = HashMap::new();
    for ev in at(trace, 0x4239E) {
        *pc_calls.entry(ev.frame).or_insert(0) += 1;
    }

    let mut result = Vec::new();
    for frame in start..=end {
        let (Some(&previous), Some(&current)) = (log.get(&(frame - 1)), log.get(&frame)) else {
            return Err(format!("missing frame sample {frame}"));
        };
        let mut before = number(previous, "rng_seed")?;
        if frame == start {
            before = (patched_high << 16) | (before & 0xFFFF);
        }
        let cur_count = dec(current, "main_frame_count")?;
        let prev_count = dec(previous, "main_frame_count")?;
        let delta = ((cur_count - prev_count) & 0xFFFF) as u32;
        require(
            delta == 0 || delta == 1,
            format!("Main_Frame_Count discontinuity at {frame}"),
        )?;
        let these_calls = calls.get(&frame).map(Vec::as_slice).unwrap_or(&[]);
        let pc_count = pc_calls.get(&frame).copied().unwrap_or(0);
        require(
            pc_count == these_calls.len(),
            format!("HV/PC call coverage mismatch at {frame}"),
        )?;
        if !these_calls.is_empty() {
            let mut adapted_prev = previous.clone();
            adapted_prev.insert("rng_seed".to_owned(), format!("{before:08X}"));
            let mut adapted: HashMap<i64, &Row> = log.clone();
            adapted.insert(frame - 1, &adapted_prev);
            let mut state = rng_trace::CheckState::default();
            rng_trace::check_frame(frame, these_calls, &adapted, &mut state)?;
            require(state.skipped == 0, "unanchored HV calls")?;
        } else {
            let expected = if delta != 0 {
                update_rng_seed(before)
            } else {
                before
            };
            require(
                number(current, "rng_seed")? == expected,
                format!("unexplained seed at {frame}"),
            )?;
        }
        let cur_seed = current
            .get("rng_seed")
            .ok_or_else(|| "missing rng_seed".to_owned())?;
        result.push(json!({
            "frame": frame,
            "offset": frame - start,
            "main_frame_count": cur_count,
            "counted_vint": delta,
            "lag_vint": 1 - delta,
            "hv_calls": these_calls.len(),
            "seed": cur_seed,
            "opening_seed": format!("{before:08X}"),
        }));
    }
    Ok(result)
}

fn widths(
    trace: &[TraceEvent],
    log: &HashMap<i64, &Row>,
    pc: u32,
    expected: &[u32],
) -> Result<Vec<i64>, String> {
    let samples = at(trace, pc);
    let mut got = Vec::with_capacity(samples.len());
    for ev in &samples {
        let row = log
            .get(&ev.frame)
            .ok_or_else(|| format!("missing RAM row for frame {}", ev.frame))?;
        got.push(number(row, "opening_window_width")?);
    }
    require(
        got == expected,
        format!("incomplete window passes at {pc:06X}"),
    )?;
    Ok(samples.into_iter().map(|ev| ev.frame).collect())
}

fn summarize(schedule: &[Value], first: i64, last: i64) -> Value {
    let mut samples = 0usize;
    let mut counted = 0i64;
    let mut hv_calls = 0i64;
    let mut lag_frames = Vec::new();
    for row in schedule {
        let frame = row["frame"].as_i64().unwrap_or(0);
        if frame >= first && frame <= last {
            samples += 1;
            counted += row["counted_vint"].as_i64().unwrap_or(0);
            hv_calls += row["hv_calls"].as_i64().unwrap_or(0);
            if row["lag_vint"].as_i64().unwrap_or(0) != 0 {
                lag_frames.push(frame);
            }
        }
    }
    json!({
        "first": first,
        "last": last,
        "samples": samples,
        "counted": counted,
        "lag_frames": lag_frames,
        "hv_calls": hv_calls,
    })
}

/// Analyze a captured priority-opening trace (`"preemptive"` or `"ambush"`).
pub fn analyze(
    frames: &[Row],
    pc_rows: &[Row],
    rolls: &[Row],
    kind: &str,
) -> Result<Value, String> {
    require(
        kind == "preemptive" || kind == "ambush",
        "unknown signed-priority path",
    )?;
    let trace = events(pc_rows)?;
    let start = one(&trace, 0xB62A)?.frame;
    let endpoint_pc = if kind == "preemptive" { 0x1246 } else { 0x56D8 };
    let endpoints = at(&trace, endpoint_pc);
    require(
        !endpoints.is_empty(),
        "capture ended before the first command/queue endpoint",
    )?;
    let endpoint = endpoints[0];
    let mut selected: Vec<TraceEvent> = trace
        .iter()
        .copied()
        .filter(|r| start <= r.frame && r.frame <= endpoint.frame)
        .collect();
    let end_pos = selected
        .iter()
        .position(|&ev| ev == endpoint)
        .expect("endpoint in selected");
    selected.truncate(end_pos + 1);
    require(
        one(&selected, 0x52D6)?.frame == start,
        "dispatch differs from roll frame",
    )?;
    let log = rng_trace::by_frame(frames)?;
    require(
        log.contains_key(&start) && log.contains_key(&endpoint.frame),
        "trace endpoint lacks RAM",
    )?;
    let (priority, high) = if kind == "preemptive" {
        (1u32, 0x58B4u32)
    } else {
        (255u32, 0x58B3u32)
    };
    require(
        number(log[&start], "battle_priority")? == priority,
        "wrong priority branch",
    )?;

    let (boundaries, phases) = if kind == "preemptive" {
        let boundaries = ordered(
            &selected,
            &[
                0xB62A, 0xB650, 0xB670, 0x52D6, 0x530E, 0x5316, 0x491E, 0x499C, 0x5380, 0x123C,
                0x1246,
            ],
        )?;
        require(
            at(&selected, 0x5326).is_empty() && at(&selected, 0x54CC).is_empty(),
            "mixed priority paths",
        )?;
        let grow_expected: Vec<u32> = (2..19).step_by(2).collect();
        let close_expected: Vec<u32> = (0..=16).rev().step_by(2).collect();
        let grow = widths(&selected, &log, 0x48F6, &grow_expected)?;
        let close = widths(&selected, &log, 0xFF8, &close_expected)?;
        let options = widths(&selected, &log, 0x1228, &[2, 4, 6, 8])?;
        let delay = number(log[&start], "opening_message_delay")?;
        let dwell = at(&selected, 0x4974);
        require(
            dwell.len() == delay as usize + close.len(),
            "message timer/pass count differs",
        )?;
        let expected_timers: Vec<u32> = (0..dwell.len())
            .map(|i| delay.wrapping_sub(i as u32).wrapping_sub(1) & 0xFFFF)
            .collect();
        let actual_timers: Vec<u32> = dwell
            .iter()
            .map(|ev| number(log[&ev.frame], "opening_message_timer"))
            .collect::<Result<Vec<_>, _>>()?;
        require(
            actual_timers == expected_timers,
            "message timer progression differs",
        )?;
        let close_frames: Vec<i64> = at(&selected, 0x497A)
            .into_iter()
            .map(|ev| ev.frame)
            .collect();
        require(
            close_frames == close,
            "message close begins outside negative timer",
        )?;
        require(
            one(&selected, 0x491E)?.frame == *grow.last().expect("grow non-empty")
                && one(&selected, 0x499C)?.frame == *close.last().expect("close non-empty"),
            "window continuation differs",
        )?;
        let phases = vec![
            ("transient_growth", grow[0], *grow.last().unwrap()),
            ("nonnegative_timer", dwell[0].frame, close[0] - 1),
            ("transient_close", close[0], *close.last().unwrap()),
            ("options_growth", options[0], *options.last().unwrap()),
            ("first_command_poll", endpoint.frame, endpoint.frame),
        ];
        (boundaries, phases)
    } else {
        let boundaries = ordered(
            &selected,
            &[
                0xB62A, 0xB650, 0xB670, 0x52D6, 0x530E, 0x5326, 0x5350, 0x52CA, 0x54CC, 0x550A,
                0x554E, 0x56A8, 0x56D8,
            ],
        )?;
        require(
            [0x5316, 0x48F6, 0xFBE, 0x1246]
                .iter()
                .all(|&pc| at(&selected, pc).is_empty()),
            "ambush opened a message or command window",
        )?;
        let row = log[&start];
        require(
            number(row, "opening_continuation")? == 14
                && number(row, "party_fighter_routine")? == 4
                && number(row, "name_routine")? == 5,
            "ambush routine parking differs",
        )?;
        require(
            at(&selected, 0xB662).len() == 2
                && (number(row, "enemy_6_reaction")? & 8) != 0
                && (number(row, "enemy_7_reaction")? & 8) != 0,
            "ambush reaction writes missing",
        )?;
        let timer = at(&selected, 0x52C2);
        let timer_vals: Vec<u32> = timer
            .iter()
            .map(|ev| number(log[&ev.frame], "opening_timer"))
            .collect::<Result<Vec<_>, _>>()?;
        require(
            timer_vals == [7, 6, 5, 4, 3, 2, 1, 0, 65535],
            "ambush timer progression differs",
        )?;
        let queue_row = log[&endpoint.frame];
        let mut queue = Vec::new();
        for i in (0..18).step_by(2) {
            let key = format!("turn_{i:02}");
            let val = number(queue_row, &key)?;
            if val != 0 {
                queue.push(val);
            }
        }
        queue.sort_unstable();
        require(queue == [6, 7], "queue is not the two enemies alone")?;
        require(
            number(queue_row, "battle_routine")? == 16
                && number(queue_row, "battle_priority")? == 0,
            "enemy queue continuation differs",
        )?;
        let first_ev = one(&selected, 0x554E)?;
        let middle_ev = one(&selected, 0x56A8)?;
        let first = selected.iter().position(|&ev| ev == first_ev).unwrap();
        let middle = selected.iter().position(|&ev| ev == middle_ev).unwrap();
        require(
            at(&selected[first..middle], 0x4239E).len() == 9
                && at(&selected[middle..], 0x4239E).len() == 4,
            "queue calls do not split into nine agility and four target calls",
        )?;
        let phases = vec![
            ("timer", timer[0].frame, timer.last().unwrap().frame),
            ("enemy_only_queue", endpoint.frame, endpoint.frame),
        ];
        (boundaries, phases)
    };

    let schedule = seed_schedule(frames, rolls, &selected, start, endpoint.frame, high)?;
    require(
        schedule[0]["hv_calls"].as_i64() == Some(1),
        "priority must have exactly one roll",
    )?;
    let total_hv: i64 = schedule
        .iter()
        .map(|r| r["hv_calls"].as_i64().unwrap_or(0))
        .sum();
    if kind == "preemptive" {
        require(total_hv == 1, "unexpected opening rolls")?;
    } else {
        let queue_calls = schedule
            .last()
            .and_then(|r| r["hv_calls"].as_i64())
            .unwrap_or(0);
        require(
            queue_calls == 13 && total_hv == 14,
            "queue draw count differs (nine agility plus four target calls)",
        )?;
    }

    let phase_values: Vec<Value> = phases
        .into_iter()
        .map(|(name, first, last)| {
            let mut obj = summarize(&schedule, first, last)
                .as_object()
                .expect("summary is object")
                .clone();
            obj.insert("name".to_owned(), json!(name));
            Value::Object(obj)
        })
        .collect();
    let boundary_values: Vec<Value> = boundaries.into_iter().map(TraceEvent::to_json).collect();
    let mut output = BTreeMap::new();
    output.insert("kind", json!(kind));
    output.insert("origin", json!(start));
    output.insert("endpoint", endpoint.to_json());
    output.insert(
        "total_including_origin",
        summarize(&schedule, start, endpoint.frame),
    );
    output.insert(
        "after_origin",
        summarize(&schedule, start + 1, endpoint.frame),
    );
    output.insert("phases", json!(phase_values));
    output.insert("boundaries", json!(boundary_values));
    output.insert("schedule", json!(schedule));
    Ok(Value::Object(
        output.into_iter().map(|(k, v)| (k.to_owned(), v)).collect(),
    ))
}
