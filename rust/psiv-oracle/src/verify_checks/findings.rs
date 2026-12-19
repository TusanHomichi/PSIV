//! Structural log checks for `oracle/verify.sh`.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::Path;

use serde_json::Value;

use super::chests::check_flags_and_chests;
use super::{
    field, fmt_i64_list, fmt_usize_list, frame_of, mark_frame, ok, parse_hex_u32, parse_i64,
    row_at, skip, text_tuple,
};
use crate::checks::{Row, by_frame, load, rng_calls};
use crate::paths::join_rel;

fn check_walk_timing(out_dir: &Path, out: &mut impl Write) -> Result<(), String> {
    // Walk timing: every leg of tape B must come out at 8 frames per 16px cell.
    let rows = load(&out_dir.join("verify_walk.csv"))?;
    let byf = by_frame(&rows)?;
    let mut mk = BTreeMap::new();
    for r in &rows {
        let mark = field(r, "mark")?;
        if mark.starts_with("walk_") {
            mk.insert(mark.to_owned(), frame_of(r)?);
        }
    }
    for (leg, ax) in [
        ("walk_down", "c1_y_px"),
        ("walk_right", "c1_x_px"),
        ("walk_up", "c1_y_px"),
        ("walk_left", "c1_x_px"),
    ] {
        let s = *mk
            .get(leg)
            .ok_or_else(|| format!("missing mark '{leg}' in verify_walk.csv"))?;
        let mut vals = Vec::new();
        for f in (s - 1)..(s + 200) {
            if let Some(r) = byf.get(&f) {
                vals.push((frame_of(r)?, parse_i64(r, ax)?));
            }
        }
        if vals.is_empty() {
            return Err(format!("{leg}: no movement recorded"));
        }
        let start = vals[0].1;
        let stop = (1..vals.len())
            .rev()
            .find(|&i| vals[i].1 != vals[i - 1].1)
            .map(|i| vals[i].0);
        let moved = (vals[vals.len() - 1].1 - start).abs();
        let Some(stop_frame) = stop else {
            return Err(format!("{leg}: no movement recorded"));
        };
        if moved == 0 {
            return Err(format!("{leg}: no movement recorded"));
        }
        let frames_elapsed = stop_frame - s + 1;
        // Exact equivalent of |(frames_elapsed / (moved / 16)) - 8| == 0.
        if frames_elapsed * 16 != 8 * moved {
            let fpc = (frames_elapsed as f64) / ((moved as f64) / 16.0);
            return Err(format!("{leg}: {fpc} frames/cell, expected exactly 8"));
        }
    }
    ok(
        out,
        "walk timing: 8.00 frames per 16px cell on all four legs of tape B",
    )
}

fn check_talk(out_dir: &Path, out: &mut impl Write) -> Result<(), String> {
    // Talking: Speak while facing an adjacent NPC must open a dialogue window.
    let rows = load(&out_dir.join("verify_talk.csv"))?;
    let byf = by_frame(&rows)?;
    let sp = mark_frame(&rows, "speak")?;
    let mut seg = Vec::new();
    for f in sp..(sp + 300) {
        if let Some(r) = byf.get(&f) {
            seg.push(*r);
        }
    }
    let mut opened = None;
    for &r in &seg {
        if field(r, "windows_opened")? != "0" {
            opened = Some(r);
            break;
        }
    }
    let Some(opened) = opened else {
        return Err("Speak while facing the NPC did not open a dialogue".to_owned());
    };
    let o = frame_of(opened)?;
    ok(
        out,
        &format!(
            "talk: Speak at f{sp} opens the dialogue at f{o} ({} frames later)",
            o - sp
        ),
    )?;
    // It must then stay open until a press closes it, never time out on its own.
    for &r in &seg {
        if frame_of(r)? > o && field(r, "windows_opened")? == "0" {
            let cf = field(r, "frame")?;
            return Err(format!("dialogue closed by itself at f{cf} with no press"));
        }
    }
    ok(
        out,
        "dialogue stays open for 300 frames with no press (does not auto-close)",
    )
}

fn check_rng(out_dir: &Path, out: &mut impl Write) -> Result<(), String> {
    // RNG. The transcription of UpdateRNGSeed must explain every frame transition
    // in the log as an exact number of calls; a single unexplained frame means the
    // algorithm as written in checks.rs is not what the cartridge runs.
    let rows = load(&out_dir.join("verify_rng.csv"))?;
    let byf = by_frame(&rows)?;
    let mut frames: Vec<i64> = byf.keys().copied().collect();
    frames.sort_unstable();
    let mut counts: BTreeMap<i64, Option<usize>> = BTreeMap::new();
    if frames.len() >= 2 {
        for &f in &frames[..frames.len() - 1] {
            if let (Some(a), Some(b)) = (byf.get(&f), byf.get(&(f + 1))) {
                counts.insert(
                    f,
                    rng_calls(
                        parse_hex_u32(a, "rng_seed")?,
                        parse_hex_u32(b, "rng_seed")?,
                        32,
                    ),
                );
            }
        }
    }
    let unexplained: Vec<i64> = counts
        .iter()
        .filter_map(|(&f, &c)| if c.is_none() { Some(f) } else { None })
        .collect();
    if !unexplained.is_empty() {
        return Err(format!(
            "{} frames not explained by UpdateRNGSeed (first at f{})",
            unexplained.len(),
            unexplained[0]
        ));
    }
    ok(
        out,
        &format!(
            "RNG: UpdateRNGSeed explains all {} frame transitions exactly",
            counts.len()
        ),
    )?;

    let phase_counts = |name: &str, span: i64| -> Result<Vec<usize>, String> {
        let s = mark_frame(&rows, name)?;
        let mut out_counts = Vec::new();
        for f in s..(s + span) {
            if let Some(Some(c)) = counts.get(&f) {
                out_counts.push(*c);
            }
        }
        Ok(out_counts)
    };
    let fi = phase_counts("field_idle", 300)?;
    let mi = phase_counts("menu_idle", 300)?;
    let wa = phase_counts("walk_a", 96)?;
    let fi_set: BTreeSet<usize> = fi.iter().copied().collect();
    let wa_set: BTreeSet<usize> = wa.iter().copied().collect();
    let mi_set: BTreeSet<usize> = mi.iter().copied().collect();
    if fi_set.iter().any(|&c| c != 2 && c != 3) {
        let vals: Vec<usize> = fi_set.into_iter().collect();
        return Err(format!(
            "field idle RNG calls/frame were {}, expected 2 (occasionally 3)",
            fmt_usize_list(&vals)
        ));
    }
    if wa_set.iter().any(|&c| c != 2 && c != 3) {
        let vals: Vec<usize> = wa_set.into_iter().collect();
        return Err(format!(
            "field walking RNG calls/frame were {}, expected 2 (occasionally 3)",
            fmt_usize_list(&vals)
        ));
    }
    if mi_set.len() != 1 || !mi_set.contains(&1) {
        let vals: Vec<usize> = mi_set.into_iter().collect();
        return Err(format!(
            "camp menu RNG calls/frame were {}, expected exactly 1",
            fmt_usize_list(&vals)
        ));
    }
    let fi2 = fi.iter().filter(|&&c| c == 2).count();
    let fi3 = fi.iter().filter(|&&c| c == 3).count();
    let wa2 = wa.iter().filter(|&&c| c == 2).count();
    let wa3 = wa.iter().filter(|&&c| c == 3).count();
    ok(
        out,
        &format!(
            "RNG per frame: field idle {fi2}x2/{fi3}x3, walking {wa2}x2/{wa3}x3, camp menu {}x1",
            mi.len()
        ),
    )?;
    ok(
        out,
        "RNG: walking does not advance the seed beyond the field-mode baseline",
    )
}

fn check_objects(out_dir: &Path, root: &Path, out: &mut impl Write) -> Result<(), String> {
    // NPC object columns: slot i must be the map's npc record i at spawn, and the
    // third field-mode RNG call must be a wander decision.
    let rows = load(&out_dir.join("verify_objects.csv"))?;
    let byf = by_frame(&rows)?;
    let rec = join_rel(root, "runtime-pack/maps/013_PiataAcademy_F1.json");
    if rec.exists() {
        let text =
            std::fs::read_to_string(&rec).map_err(|e| format!("reading {}: {e}", rec.display()))?;
        let doc: Value =
            serde_json::from_str(&text).map_err(|e| format!("parsing {}: {e}", rec.display()))?;
        let npcs = doc
            .get("npcs")
            .and_then(Value::as_array)
            .ok_or_else(|| format!("{} missing 'npcs' array", rec.display()))?;
        let mut spawn = None;
        for r in &rows {
            if field(r, "map_index")? == "0013" && field(r, "o00_id")? != "0000" {
                spawn = Some(r);
                break;
            }
        }
        let spawn =
            spawn.ok_or_else(|| "verify_objects.csv missing map 0013 spawn row".to_owned())?;
        for (i, npc) in npcs.iter().enumerate() {
            let x = parse_i64(spawn, &format!("o{i:02}_x_px"))?;
            let y = parse_i64(spawn, &format!("o{i:02}_y_px"))?;
            let oid = parse_hex_u32(spawn, &format!("o{i:02}_id"))? & 0x7FFF;
            let nx = npc
                .get("x_pixels")
                .and_then(Value::as_i64)
                .ok_or_else(|| format!("npcs[{i}] missing integer 'x_pixels'"))?;
            let ny = npc
                .get("y_pixels")
                .and_then(Value::as_i64)
                .ok_or_else(|| format!("npcs[{i}] missing integer 'y_pixels'"))?;
            let noid = npc
                .get("object_id")
                .and_then(Value::as_u64)
                .ok_or_else(|| format!("npcs[{i}] missing integer 'object_id'"))?
                as u32;
            if (x, y, oid) != (nx, ny, noid) {
                return Err(format!(
                    "object slot {i} is ({x},{y}) id {oid}, pack npcs[{i}] is ({nx},{ny}) id {noid}"
                ));
            }
        }
        ok(
            out,
            &format!(
                "object slot i == pack npcs[i] for all {} map $13 NPCs at spawn (f{})",
                npcs.len(),
                field(spawn, "frame")?
            ),
        )?;
    } else {
        skip(out, "slot/pack mapping (runtime-pack not built)")?;
    }

    let lo = 6456_i64;
    let hi = 7610_i64;
    let mut wander = Vec::new();
    for i in 0..32_usize {
        let id_col = format!("o{i:02}_id");
        let timer_col = format!("o{i:02}_timer");
        let mut wanders = false;
        for f in lo..hi {
            if let Some(r) = byf.get(&f)
                && field(r, &id_col)? != "0000"
                && field(r, &timer_col)? != "0"
            {
                wanders = true;
                break;
            }
        }
        if wanders {
            wander.push(i);
        }
    }
    let mut matched = 0_usize;
    let mut total = 0_usize;
    for f in lo..hi {
        let (Some(a), Some(b)) = (byf.get(&f), byf.get(&(f + 1))) else {
            continue;
        };
        let mut expired = 0_usize;
        for &i in &wander {
            if field(a, &format!("o{i:02}_id"))? != "0000"
                && field(a, &format!("o{i:02}_timer"))? == "0"
            {
                expired += 1;
            }
        }
        total += 1;
        if rng_calls(
            parse_hex_u32(a, "rng_seed")?,
            parse_hex_u32(b, "rng_seed")?,
            32,
        ) == Some(2 + expired)
        {
            matched += 1;
        }
    }
    if matched != total {
        return Err(format!(
            "wander RNG rule held on only {matched}/{total} field-control frames"
        ));
    }
    ok(
        out,
        &format!(
            "RNG in field control == 2 + (wandering objects with timer 0) on all {total} frames; {} of 8 map $13 objects wander",
            wander.len()
        ),
    )
}

/// Run the structural `findings` checks against CSV logs in `out_dir`.
pub fn check_findings(out_dir: &Path, root: &Path, out: &mut impl Write) -> Result<(), String> {
    let rows = load(&out_dir.join("verify_run1.csv"))?;
    let byf = by_frame(&rows)?;

    // Byte-order proof for 16-bit word accessor.
    let m = field(row_at(&byf, 640)?, "map_index")?;
    if m == "0011" {
        ok(
            out,
            &format!("word accessor: Field_Map_Index reads {m} at f640 (= MapID_PiataAcademy)"),
        )?;
    } else {
        return Err(format!("Field_Map_Index reads {m} at f640, expected 0011"));
    }

    // Byte-order proof for 8-bit accessor.
    let h = field(row_at(&byf, 401)?, "joy_held")?;
    if h == "80" {
        ok(
            out,
            &format!("byte accessor: Joypad_Held reads {h} on the first START frame (bit7=START)"),
        )?;
    } else {
        return Err(format!("Joypad_Held reads {h} at f401, expected 80"));
    }

    // First controllable frame of a new game.
    let n = rows.len();
    let mut first = None;
    for (i, r) in rows.iter().enumerate() {
        if frame_of(r)? < 6230 {
            continue;
        }
        if field(r, "game_mode")? == "000C" && field(r, "game_mode_routine")? == "0000" {
            let mut sustained = true;
            for later in &rows[i..(i + 120).min(n)] {
                if field(later, "game_mode_routine")? != "0000" {
                    sustained = false;
                    break;
                }
            }
            if sustained {
                first = Some(r);
                break;
            }
        }
    }
    let Some(first) = first else {
        return Err("tape A never reaches a sustained FieldRoutine_Controls frame".to_owned());
    };
    for (k, v) in [
        ("frame", "6456"),
        ("map_index", "0013"),
        ("c1_x_px", "768"),
        ("c1_y_px", "288"),
        ("c1_facing", "0"),
        ("party_slots", "00FFFFFF"),
    ] {
        let got = field(first, k)?;
        if got != v {
            return Err(format!("first control {k} is {got}, expected {v}"));
        }
    }
    ok(
        out,
        "first control at f6456: map $13, (768,288) = cell (48,18), facing DOWN, party = Chaz alone",
    )?;

    check_walk_timing(out_dir, out)?;
    check_talk(out_dir, out)?;
    check_rng(out_dir, out)?;
    check_objects(out_dir, root, out)?;

    // Alys joins at f7478 after first control.
    let mut alys_rows: Vec<Row> = Vec::new();
    for r in load(&out_dir.join("verify_alys.csv"))? {
        if frame_of(&r)? >= 6456 {
            alys_rows.push(r);
        }
    }
    let mut has_before = false;
    let mut first_after = None;
    for r in &alys_rows {
        let party = field(r, "party_slots")?;
        if party == "00FFFFFF" {
            has_before = true;
        }
        if first_after.is_none() && party == "0100FFFF" {
            first_after = Some(r);
        }
    }
    if !has_before || first_after.is_none() {
        return Err("tape 04 did not show the party going from 00FFFFFF to 0100FFFF".to_owned());
    }
    let j = frame_of(first_after.expect("checked Some"))?;
    if j != 7478 {
        return Err(format!("Alys joins at f{j}, expected f7478"));
    }
    let last_party = field(alys_rows.last().expect("non-empty"), "party_slots")?;
    if last_party != "0100FFFF" {
        return Err(format!("party ended as {last_party}, expected 0100FFFF"));
    }
    ok(
        out,
        &format!(
            "Alys joins at f{j}: Current_Party_Slots 00FFFFFF -> 0100FFFF (Alys slot 1, Chaz slot 2)"
        ),
    )?;

    // Beside press draws identical text to open-ground press.
    let rows = load(&out_dir.join("verify_beside.csv"))?;
    let byf = by_frame(&rows)?;
    let me = mark_frame(&rows, "speak_empty")?;
    let mb = mark_frame(&rows, "speak_beside")?;
    if text_tuple(row_at(&byf, me + 250)?)? != text_tuple(row_at(&byf, mb + 250)?)? {
        return Err(
            "the beside press drew different text from the open-ground press - it may have reached the NPC; re-check the staged geometry"
                .to_owned(),
        );
    }
    ok(
        out,
        &format!(
            "beside press at f{mb} (leader facing {}) draws the same text as the open-ground press: it hit 'nothing here', not the NPC",
            field(row_at(&byf, mb)?, "c1_facing")?
        ),
    )?;

    // Page advance is edge-triggered.
    let rows = load(&out_dir.join("verify_page.csv"))?;
    let byf = by_frame(&rows)?;
    let speak = mark_frame(&rows, "speak")?;
    let mut draws = Vec::new();
    for f in (speak + 1)..(speak + 1500) {
        if let (Some(cur), Some(prev)) = (byf.get(&f), byf.get(&(f - 1)))
            && text_tuple(cur)? != text_tuple(prev)?
        {
            draws.push(f);
        }
    }
    if draws.is_empty() {
        return Err("tape 16 recorded no text draws at all".to_owned());
    }
    let gap_set: BTreeSet<i64> = draws.windows(2).map(|w| w[1] - w[0]).collect();
    let gaps: Vec<i64> = gap_set.into_iter().collect();
    if !matches!(gaps.as_slice(), [1] | [1, 2] | [1, 2, 3] | [1, 3]) {
        return Err(format!(
            "tape 16 draw gaps were {}; holding Speak should draw one character per frame",
            fmt_i64_list(&gaps)
        ));
    }
    if let Some(&late) = draws.iter().find(|&&f| f > draws[0] + 300) {
        return Err(format!(
            "tape 16 drew text at f{late}, long after page 1 finished - a held button appears to have advanced the page"
        ));
    }
    ok(
        out,
        &format!(
            "page advance is edge-triggered: holding Speak drew page 1's {} characters at 1/frame (ending f{}) and never advanced to page 2",
            draws.len(),
            draws[draws.len() - 1]
        ),
    )?;

    check_flags_and_chests(out_dir, root, out)
}
