//! Temp event flag and chest checks for `oracle/verify.sh`.

use std::io::Write;
use std::path::Path;

use serde_json::Value;

use super::{
    field, fmt_str_list, format_hex_obj_id, frame_of, mark_frame, ok, parse_hex_u32, parse_i64,
};
use crate::checks::{Row, load};
use crate::paths::join_rel;

pub(super) fn check_flags_and_chests(
    out_dir: &Path,
    root: &Path,
    out: &mut impl Write,
) -> Result<(), String> {
    // Temp event flags land at $F140 (not $F156).
    let rows = load(&out_dir.join("verify_flags.csv"))?;
    let mut setf = None;
    for pair in rows.windows(2) {
        if field(&pair[0], "chestb2")? == "00" && field(&pair[1], "chestb2")? == "10" {
            setf = Some(frame_of(&pair[1])?);
            break;
        }
    }
    let Some(setf) = setf else {
        return Err(
            "tape 17 never set $FFFFF142 bit 4 - TempEveFlag_Xanafalgue did not land in the $F140 bank"
                .to_owned(),
        );
    };
    let mut dead = Vec::new();
    for k in ["tempb0", "tempb1", "tempb2", "tempb3"] {
        let mut touched = false;
        for r in &rows {
            if field(r, k)? != "00" {
                touched = true;
                break;
            }
        }
        if touched {
            dead.push(k.to_owned());
        }
    }
    if !dead.is_empty() {
        return Err(format!(
            "the $F156 bank was written ({}); retail should never touch it",
            fmt_str_list(&dead)
        ));
    }
    for r in &rows {
        if field(r, "extb3")? != "00" {
            return Err(
                "$FFFFF123 changed - a basement chest was opened, so the byte-2 bit cannot be attributed to the temp-flag write"
                    .to_owned(),
            );
        }
    }
    for r in &rows {
        if field(r, "game_mode_routine")? == "0024" {
            return Err(
                "FieldRoutine_ItemFound ran - a chest was opened during tape 17".to_owned(),
            );
        }
    }
    ok(
        out,
        &format!(
            "TempEveFlag_Xanafalgue ($13) sets $FFFFF142 bit 4 at f{setf}; the $F156 bank stays 00 and no chest was opened"
        ),
    )?;

    // Round trip: bit clears on leaving, Xanafalgue respawns on return.
    let rows = load(&out_dir.join("verify_roundtrip.csv"))?;
    let mut seq: Vec<(i64, String)> = Vec::new();
    let mut prev: Option<&str> = None;
    for r in &rows {
        let cur = field(r, "chestb2")?;
        if prev != Some(cur) {
            seq.push((frame_of(r)?, cur.to_owned()));
            prev = Some(cur);
        }
    }
    let vals: Vec<String> = seq.iter().map(|(_, v)| v.clone()).collect();
    if vals.len() < 3 || vals[0] != "00" || vals[1] != "10" || vals[2] != "00" {
        let shown: Vec<String> = vals.into_iter().take(5).collect();
        return Err(format!(
            "chestb2 did not go 00 -> 10 -> 00 across the round trip; saw {}",
            fmt_str_list(&shown)
        ));
    }
    let cleared = seq[2].0;
    let mut back_frame = None;
    for r in &rows {
        if frame_of(r)? > cleared
            && field(r, "map_index")? == "0015"
            && (parse_hex_u32(r, "o00_id")? & 0x7FFF) == 388
        {
            back_frame = Some(field(r, "frame")?);
            break;
        }
    }
    let Some(back_frame) = back_frame else {
        return Err(
            "the Xanafalgue never respawned after re-entering with the flag clear".to_owned(),
        );
    };
    ok(
        out,
        &format!(
            "round trip: $FFFFF142 bit 4 clears at f{cleared} on leaving, and the Xanafalgue respawns at f{back_frame} on return - the set/clear cycle is repeatable"
        ),
    )?;

    // Object slots on a chest map and opening the first chest.
    let rows = load(&out_dir.join("verify_chestmap.csv"))?;
    let settle = mark_frame(&rows, "settle")?;
    let mut spawn = None;
    for r in &rows {
        if frame_of(r)? >= settle
            && field(r, "map_index")? == "0015"
            && field(r, "o02_id")? != "0000"
        {
            spawn = Some(r);
            break;
        }
    }
    let Some(spawn) = spawn else {
        return Err("verify_chestmap.csv missing settled map 0015 spawn row".to_owned());
    };
    if (parse_hex_u32(spawn, "o00_id")? & 0x7FFF) != 388 {
        return Err(format!(
            "map $15 slot 0 is {}, expected the Xanafalgue (388)",
            field(spawn, "o00_id")?
        ));
    }
    for slot in [1_usize, 2] {
        let got = parse_hex_u32(spawn, &format!("o{slot:02}_id"))? & 0x7FFF;
        if got != 0xA0 {
            return Err(format!(
                "map $15 slot {slot} is {}, expected a chest ($A0)",
                format_hex_obj_id(got)
            ));
        }
        let timer = field(spawn, &format!("o{slot:02}_timer"))?;
        if timer != "0" {
            return Err(format!(
                "chest in slot {slot} has a non-zero wander timer ({timer}) - chests must never wander"
            ));
        }
    }
    ok(
        out,
        "chest map object pool: slot 0 is the NPC (388), slots 1-2 are chests ($A0) in record order, both with timer 0",
    )?;

    let op = mark_frame(&rows, "open_chest")?;
    let mut grant = None;
    for r in &rows {
        if frame_of(r)? >= op && field(r, "inv0")? == "7D" {
            grant = Some(frame_of(r)?);
            break;
        }
    }
    let Some(grant) = grant else {
        return Err("opening the chest never put the Dimate ($7D) in Inventory[0]".to_owned());
    };
    let mut wrote = None;
    for r in &rows {
        if field(r, "extb3")? == "80" {
            wrote = Some(frame_of(r)?);
            break;
        }
    }
    let Some(w) = wrote else {
        return Err(
            "$FFFFF123 bit 7 was never set - the chest flag write did not land in the $F120 bank"
                .to_owned(),
        );
    };
    if w != grant {
        return Err(format!(
            "chest flag set at f{w} but the item was granted at f{grant}; they were measured as simultaneous"
        ));
    }
    for r in &rows {
        if field(r, "chestb3")? != "00" {
            return Err(
                "$FFFFF143 changed - chest flags were measured to live at $F120, not $F140; re-check the README's chest section"
                    .to_owned(),
            );
        }
    }
    ok(
        out,
        &format!(
            "chest open: Dimate reaches Inventory[0] and chest flag 24 sets $FFFFF123 bit 7, both at f{grant}; $FFFFF143 stays 00"
        ),
    )?;

    // Tape 20: same chest pressed twice and revisited.
    let rows = load(&out_dir.join("verify_chesttrip.csv"))?;
    let pack = join_rel(root, "runtime-pack/manifest.json");
    let mut preload = None;
    for r in &rows {
        if frame_of(r)? >= 1000 {
            preload = Some(r);
            break;
        }
    }
    let preload =
        preload.ok_or_else(|| "verify_chesttrip.csv missing frame >= 1000 row".to_owned())?;
    let mut live = String::with_capacity(64);
    let mut set_bits = 0_u32;
    for n in 0..32_usize {
        let col = format!("extb{n}");
        let raw = field(preload, &col)?;
        live.push_str(&raw.to_ascii_lowercase());
        set_bits += u32::from_str_radix(raw.trim(), 16)
            .map_err(|_| format!("invalid hex value {raw:?} in column '{col}'"))?
            .count_ones();
    }
    if pack.is_file() {
        let text = std::fs::read_to_string(&pack)
            .map_err(|e| format!("reading {}: {e}", pack.display()))?;
        let doc: Value =
            serde_json::from_str(&text).map_err(|e| format!("parsing {}: {e}", pack.display()))?;
        let want = doc
            .pointer("/game_start/flag_banks/extended_event_flags/raw_hex")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                format!(
                    "{} missing game_start.flag_banks.extended_event_flags.raw_hex",
                    pack.display()
                )
            })?
            .to_ascii_lowercase();
        if live != want {
            return Err(format!(
                "$F120-$F13F reads {live} at f{} but the pack's game_start snapshot says {want}",
                field(preload, "frame")?
            ));
        }
        ok(
            out,
            &format!(
                "new-game preload: $F120-$F13F matches the pack's game_start snapshot byte for byte ({set_bits} ids set)"
            ),
        )?;
    }

    let rp = mark_frame(&rows, "repress_same_visit")?;
    let mut after: Vec<&Row> = Vec::new();
    for r in &rows {
        let f = frame_of(r)?;
        if f >= rp && f <= rp + 120 {
            after.push(r);
        }
    }
    let mut entered_item_found = false;
    for r in &after {
        if field(r, "game_mode_routine")? == "0024" {
            entered_item_found = true;
            break;
        }
    }
    if !entered_item_found {
        return Err(
            "re-pressing an opened chest never entered FieldRoutine_ItemFound ($24) - the guard would then be at the spawn site, not in ItemFound"
                .to_owned(),
        );
    }
    for r in &after {
        if field(r, "inv1")? != "00" {
            return Err("re-pressing an opened chest granted a second item".to_owned());
        }
    }
    for r in &after {
        if field(r, "extb3")? != "80" {
            return Err("re-pressing an opened chest moved $FFFFF123".to_owned());
        }
    }
    ok(
        out,
        &format!(
            "same-visit re-press at f{rp}: ItemFound is entered, no item is granted and $FFFFF123 stays $80 - the guard is the flag test inside ItemFound"
        ),
    )?;

    let ret = mark_frame(&rows, "returned")?;
    let mut spawn = None;
    for r in &rows {
        if frame_of(r)? > ret && field(r, "map_index")? == "0015" && field(r, "o01_id")? != "0000" {
            spawn = Some(r);
            break;
        }
    }
    let Some(spawn) = spawn else {
        return Err("verify_chesttrip.csv missing returned map 0015 spawn row".to_owned());
    };
    if field(spawn, "o01_facing")? != "4" {
        return Err(format!(
            "chest slot 1 respawned facing {} at f{}; an opened chest must come back open (facing 4)",
            field(spawn, "o01_facing")?,
            field(spawn, "frame")?
        ));
    }
    if field(spawn, "o02_facing")? != "0" {
        return Err(format!(
            "chest slot 2 respawned facing {}; the untouched chest must come back closed (facing 0)",
            field(spawn, "o02_facing")?
        ));
    }
    if field(spawn, "extb3")? != "80" {
        return Err("$FFFFF123 bit 7 did not survive the map transition".to_owned());
    }
    for r in &rows {
        if field(r, "chestb3")? != "00" {
            return Err("$FFFFF143 moved during the chest round trip".to_owned());
        }
    }
    ok(
        out,
        &format!(
            "leave and return: the opened chest respawns open at f{} (facing 4) while the untouched one respawns closed, and $FFFFF143 never moves",
            field(spawn, "frame")?
        ),
    )?;

    // Tape 21: second chest sets bit 6 of $FFFFF123 and pays 100 meseta.
    let rows = load(&out_dir.join("verify_chest2.csv"))?;
    let op = mark_frame(&rows, "open_chest")?;
    let mut hit = None;
    for r in &rows {
        if frame_of(r)? >= op && field(r, "extb3")? == "40" {
            hit = Some(field(r, "frame")?);
            break;
        }
    }
    let Some(hit_frame) = hit else {
        return Err(
            "opening chest flag 25 did not set $FFFFF123 bit 6 - the bit rule base $F120, byte id>>3, mask 1 << (7 - (id & 7)) does not hold"
                .to_owned(),
        );
    };
    for r in &rows {
        if field(r, "chestb3")? != "00" {
            return Err("$FFFFF143 moved while opening chest 25".to_owned());
        }
    }
    let mut before = None;
    for r in &rows {
        if frame_of(r)? == op - 1 {
            before = Some(r);
            break;
        }
    }
    let before = before.ok_or_else(|| format!("verify_chest2.csv missing frame {} row", op - 1))?;
    let last = rows
        .last()
        .ok_or_else(|| "verify_chest2.csv is empty".to_owned())?;
    let paid = parse_i64(last, "current_money")? - parse_i64(before, "current_money")?;
    if paid != 100 {
        return Err(format!("chest 25 paid {paid} meseta, expected 100"));
    }
    ok(
        out,
        &format!(
            "chest flag 25 sets $FFFFF123 bit 6 at f{hit_frame} and pays 100 meseta - two ids, two neighbouring bits, one bank: the chest system's door is $F120"
        ),
    )
}
