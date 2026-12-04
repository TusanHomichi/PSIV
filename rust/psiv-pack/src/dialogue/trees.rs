//! `dialogue/trees.json`: the port of `extract_dialogue` in
//! `psiv_tools/text.py`, of [retired flow](https://github.com/TusanHomichi/PSIV/blob/902868b517fd6b8eb0aee15b5dd500623cc7954c/psiv_tools/dialogue_pack/flow.py) (control
//! segments, `RunText_CharacterLoop` as pagination, the system messages) and
//! `selection.py`, and of `window_json` and `interaction_json` in
//! [retired window](https://github.com/TusanHomichi/PSIV/blob/902868b517fd6b8eb0aee15b5dd500623cc7954c/psiv_tools/dialogue_pack/window.py). Those modules' docs give the reasons.

use sha2::{Digest, Sha256};

use super::{DIALOGUE_CRAM_LINE, FORMAT_VERSION, refuse, slice};
use crate::decode::{Call, Decodes};
use crate::json::Json;
use crate::text::{
    DIALOGUE, DIALOGUE_BLOB_ALIGNMENT, DIALOGUE_REGION_START, WINDOW, decode_string,
    dialogue_tree_specs, split_terminated, trim_tree_alignment,
};
use crate::{PackError, png};

/// `TALK_DIALOGUE_TREES`: trees whose `$F4` carries a second operand.
const TALK_TREES: [usize; 2] = [31, 32];
const CHARS_PER_LINE: usize = 32;
const LINES_PER_WINDOW: usize = 2;
const TILE_PIXELS: usize = 8;

/// `CTRL_NAMES` and `CTRL_NOTES`: the retail meaning of each control code.
const CONTROLS: [(u8, &str, &str); 16] = [
    (
        0xF0,
        "null",
        "TextCtrlCode_Null is an rts: it ends the message",
    ),
    (
        0xF1,
        "null",
        "TextCtrlCode_Null is an rts: it ends the message",
    ),
    (0xF2, "action", "TextActionsOffs sub-dispatch; see `action`"),
    (
        0xF3,
        "keep_npc_facing",
        "preamble only: the NPC does not turn to face the player",
    ),
    (
        0xF4,
        "portrait",
        "load portrait `id` into VRAM $55C and show it; id 0 hides it",
    ),
    (
        0xF5,
        "yes_no",
        "yes/no window; the chosen operand is an entry id in this tree",
    ),
    (
        0xF6,
        "event",
        "preamble only: fire event `id` instead of showing the message",
    ),
    (
        0xF7,
        "close",
        "close the window and yield; the caller resumes after this byte",
    ),
    (
        0xF8,
        "null",
        "TextCtrlCode_Null is an rts: it ends the message",
    ),
    (0xF9, "delay", "wait `frames` frames"),
    (
        0xFA,
        "flag_check",
        "if event flag `flag` is set, continue at entry `then_entry`",
    ),
    (
        0xFB,
        "null",
        "not a retail code: the jump table sends it to TextCtrlCode_Null",
    ),
    (
        0xFC,
        "newline",
        "newline; does not check the two-line limit",
    ),
    (
        0xFD,
        "wait",
        "show the scroll arrow, wait, clear the window, start at line 0",
    ),
    (0xFE, "terminate", "end the message"),
    (
        0xFF,
        "terminate",
        "end the message; also the entry delimiter",
    ),
];

/// `WinTiles_PlayerNothingMsg`: one line per playable character.
const SYSTEM_MESSAGES: usize = 0x1FE660;
const SYSTEM_MESSAGE_COUNT: usize = 11;
const SYSTEM_MESSAGES_LABEL: &str = "WinTiles_PlayerNothingMsg";
const SYSTEM_MESSAGES_PAD: u8 = 1;
/// `Event_GettingOffVehicle`'s `lea (CannotGetOffString).l, a0`.
const CANNOT_GET_OFF_LEA: usize = 0x06BFEC;
const CANNOT_GET_OFF_LABEL: &str = "CannotGetOffString";
const LEA_ABS_A0: [u8; 2] = [0x41, 0xF9];
/// `DIALOGUE_PORTRAIT_SYMBOLS` 1..=11: the system messages' speakers.
const SPEAKERS: [&str; 11] = [
    "Chaz", "Alys", "Hahn", "Rune", "Gryz", "Rika", "Demi", "Wren", "Raja", "Kyra", "Seth",
];

/// `Interaction_DisplayDialogue`: its opcode runs, pinned by length and
/// digest, and the data between them (the cutoff, the override offset and
/// the table pointer) read from the ROM.
const SELECTION: usize = 0x058844;
const SELECTION_PINS: [(usize, usize, &str); 4] = [
    (
        0,
        18,
        "bd22f58d82d598811b289763156ba3ff71d70e5a1c38e29a90e0687c1a6213e1",
    ),
    (
        20,
        4,
        "d83cc5cb75686878810ffa58c0682b59c3a1eacc6584d3fbcf49f6f496f04735",
    ),
    (
        26,
        2,
        "df8a7fada9461dc56be0853d003ebb3bc2a4436093c0bdaf84c4ed8c64471417",
    ),
    (
        32,
        14,
        "b11de8a6ab939268cfda45b94a49f7eabb3f0572d01b9ba1180e07f276954130",
    ),
];
const WORLD_COUNT: usize = 6;

fn hex6(value: usize) -> String {
    format!("0x{value:06X}")
}

fn sha256(bytes: &[u8]) -> String {
    png::hex(&Sha256::digest(bytes))
}

fn string<'a>(value: &'a Json, key: &str) -> Option<&'a str> {
    match value.get(key) {
        Some(Json::Str(s)) => Some(s),
        _ => None,
    }
}

fn list(value: &Json, key: &str) -> Vec<Json> {
    match value.get(key) {
        Some(Json::Array(items)) => items.clone(),
        _ => Vec::new(),
    }
}

fn operands(segment: &Json) -> Result<Vec<i128>, PackError> {
    list(segment, "operands")
        .iter()
        .map(|o| match o {
            Json::Int(n) => Ok(*n),
            other => refuse(format!("control operand {other:?} is not a byte")),
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Segments
// ---------------------------------------------------------------------------

/// `control_segment`: a decoded control record as a typed renderer segment.
fn control_segment(segment: &Json) -> Result<Json, PackError> {
    let code_text =
        string(segment, "ctrl").ok_or_else(|| PackError("a control segment has no code".into()))?;
    let code = code_text
        .strip_prefix("0x")
        .and_then(|hex| u8::from_str_radix(hex, 16).ok())
        .ok_or_else(|| PackError(format!("control code {code_text:?} is not a 0x byte")))?;
    if code == 0xFB {
        return refuse(
            "control code $FB occurs in the script, but the retail jump table sends $FB to \
             TextCtrlCode_Null (an rts) and the retail interaction preamble has no $FB branch; \
             psiv_tools.text decodes it with the Grand Cross handler's three operand bytes, \
             which would be wrong here"
                .into(),
        );
    }
    let name = CONTROLS
        .iter()
        .find(|(c, _, _)| *c == code)
        .map(|(_, name, _)| *name)
        .ok_or_else(|| PackError(format!("control code {code_text} has no retail handler")))?;
    let ops = operands(segment)?;
    let op = |i: usize| {
        ops.get(i)
            .copied()
            .ok_or_else(|| PackError(format!("control code {code_text} has no operand {i}")))
    };
    // A big-endian word from the first two operands.
    let word = || Ok::<_, PackError>((op(0)? << 8) | op(1)?);
    let present = |key: &str| {
        segment
            .get(key)
            .cloned()
            .ok_or_else(|| PackError(format!("control code {code_text} has no {key}")))
    };
    let mut out = Json::object()
        .with("ctrl", name)
        .with("code", code_text)
        .with(
            "operands",
            Json::Array(ops.iter().map(|&n| Json::Int(n)).collect()),
        );
    match code {
        0xF2 => {
            let action = string(segment, "action")
                .ok_or_else(|| PackError(format!("control code {code_text} has no action")))?;
            out.insert("action", action);
            out.insert("action_id", present("action_id")?);
            match action {
                "load_panel" => out.insert("panel", word()?),
                "load_sound" | "load_sound_2" => out.insert("sound", op(0)?),
                "set_event_flag" => out.insert("flag", op(0)?),
                _ => {}
            }
        }
        0xF4 => {
            out.insert("id", present("portrait_id")?);
            // A one-byte $F4 names no position.
            out.insert(
                "position",
                segment
                    .get("portrait_location")
                    .cloned()
                    .unwrap_or(Json::Null),
            );
        }
        0xF5 => {
            out.insert("yes_entry", op(0)?);
            out.insert("no_entry", op(1)?);
        }
        0xF6 => out.insert("id", word()?),
        0xF9 => {
            // `subq.b #1,d7` then `dbf`: a zero operand waits 256 frames.
            let frames = op(0)?;
            out.insert(
                "frames",
                Json::Int(if frames == 0 { 0x100 } else { frames }),
            );
        }
        0xFA => {
            out.insert("scope", "event_flag");
            out.insert("flag", op(0)?);
            out.insert("then_entry", op(1)?);
        }
        _ => {}
    }
    Ok(out)
}

/// `entry_segments`.
fn entry_segments(segments: &[Json]) -> Result<Vec<Json>, PackError> {
    segments
        .iter()
        .map(|s| {
            if s.get("text").is_some() {
                Ok(s.clone())
            } else {
                control_segment(s)
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Pagination
// ---------------------------------------------------------------------------

fn ctrl(segment: Option<&Json>) -> Option<&str> {
    segment
        .filter(|s| s.get("text").is_none())
        .and_then(|s| string(s, "ctrl"))
}

/// `split_preamble`: what the interaction code eats, and whether it is an
/// event.
fn split_preamble(segments: &[Json]) -> (usize, bool) {
    let mut index = 0;
    while ctrl(segments.get(index)) == Some("0xFA") {
        index += 1;
    }
    match ctrl(segments.get(index)) {
        Some("0xF6") => (index + 1, true),
        Some("0xF3") => (index + 1, false),
        _ => (index, false),
    }
}

/// `paginate`'s state: the pages so far and the window being filled.
struct Pager<'a> {
    segments: &'a [Json],
    index: usize,
    pages: Vec<Json>,
    lines: Vec<String>,
    line: usize,
    column: usize,
}

impl Pager<'_> {
    fn close(&mut self, end: &str) {
        let lines = std::mem::replace(&mut self.lines, vec![String::new()]);
        self.pages
            .push(Json::object().with("lines", lines).with("end", end));
        self.line = 0;
        self.column = 0;
    }

    fn peek(&self) -> Option<&str> {
        ctrl(self.segments.get(self.index))
    }

    /// `TextCtrlCode_Interrupt`: returns whether the message ended here.
    fn interrupt(&mut self, waited: &str) -> bool {
        if self.index >= self.segments.len() {
            self.close("end");
            return true;
        }
        match self.peek() {
            Some("0xF7") => {
                self.index += 1;
                self.close("close");
                return false;
            }
            Some("0xFD") => self.index += 1,
            _ => {}
        }
        self.close(waited);
        false
    }
}

/// `paginate`: one entry split into windows exactly as
/// `RunText_CharacterLoop` does.
fn paginate(segments: &[Json]) -> Result<Vec<Json>, PackError> {
    let (start, is_event) = split_preamble(segments);
    if is_event {
        return Ok(Vec::new());
    }
    let mut p = Pager {
        segments,
        index: start,
        pages: Vec::new(),
        lines: vec![String::new()],
        line: 0,
        column: 0,
    };
    while p.index < segments.len() {
        let segment = &segments[p.index];
        p.index += 1;
        if let Some(Json::Str(run)) = segment.get("text") {
            let chars: Vec<char> = run.chars().collect();
            for (position, c) in chars.iter().enumerate() {
                p.lines[p.line].push(*c);
                p.column += 1;
                if p.column < CHARS_PER_LINE {
                    continue;
                }
                p.column = 0;
                let at_run_end = position == chars.len() - 1;
                if at_run_end && p.peek() == Some("0xF5") {
                    p.index += 1;
                    p.close("choice");
                    return Ok(p.pages);
                }
                p.line += 1;
                if at_run_end && p.peek() == Some("0xFC") {
                    p.index += 1;
                }
                if !p.line.is_multiple_of(LINES_PER_WINDOW) {
                    p.lines.push(String::new());
                } else if !at_run_end {
                    p.close("full");
                } else if p.interrupt("full") {
                    return Ok(p.pages);
                }
            }
            continue;
        }
        let Some(code) = string(segment, "ctrl") else {
            return refuse("a segment is neither text nor a control code".into());
        };
        match code {
            "0xFC" => {
                p.column = 0;
                p.line += 1;
                while p.lines.len() <= p.line {
                    p.lines.push(String::new());
                }
            }
            "0xFD" => {
                if p.interrupt("wait") {
                    return Ok(p.pages);
                }
            }
            "0xF7" => p.close("close"),
            "0xFE" | "0xFF" => {
                p.close("end");
                return Ok(p.pages);
            }
            "0xF5" => {
                p.close("choice");
                return Ok(p.pages);
            }
            "0xF0" | "0xF1" | "0xF3" | "0xF8" | "0xFB" => {
                p.close("end");
                return Ok(p.pages);
            }
            _ => {}
        }
    }
    if p.lines.iter().any(|l| !l.is_empty()) {
        let lines = std::mem::take(&mut p.lines);
        p.pages
            .push(Json::object().with("lines", lines).with("end", "end"));
    }
    Ok(p.pages)
}

/// One decoded string as an entry: `head`'s fields, then its text, raw bytes,
/// typed segments and pages.
fn entry(decoded: &Json, head: Json) -> Result<Json, PackError> {
    let raw = list(decoded, "segments");
    let field = |key: &str| {
        decoded
            .get(key)
            .cloned()
            .ok_or_else(|| PackError(format!("a decoded string has no {key}")))
    };
    Ok(head
        .with("text", field("text")?)
        .with("raw_hex", field("raw_hex")?)
        .with("segments", entry_segments(&raw)?)
        .with("pages", paginate(&raw)?))
}

// ---------------------------------------------------------------------------
// Trees
// ---------------------------------------------------------------------------

/// `extract_dialogue` and `tree_json`: every tree's runtime record, and the
/// region they fill.
fn trees(rom: &[u8], decodes: &Decodes) -> Result<(Vec<Json>, usize, Json), PackError> {
    let mut trees = Vec::new();
    let mut total = 0;
    let mut region_end = DIALOGUE_REGION_START;
    for spec in dialogue_tree_specs(rom, decodes)? {
        let label = format!("DialogueTree{}", spec.tree);
        let decoded = decodes.get(Call::Kosinski { offset: spec.start })?;
        let decompressed = decoded.bytes();
        let (block, _) = trim_tree_alignment(&decompressed, &label)?;
        let compressed = slice(rom, spec.start, spec.end - spec.start, &label)?;
        let talk = TALK_TREES.contains(&spec.tree);
        let operand_bytes = if talk { 2 } else { 1 };
        let mut entries = Vec::new();
        for (index, (block_offset, payload)) in
            split_terminated(block, 0xFF)?.into_iter().enumerate()
        {
            let decoded = decode_string(payload, DIALOGUE, operand_bytes)?;
            let mut record = entry(&decoded, Json::object())?;
            record.insert("id", index);
            record.insert("block_offset", format!("0x{block_offset:04X}"));
            entries.push(record);
        }
        total += entries.len();
        region_end = spec.end;
        trees.push(
            Json::object()
                .with("tree", spec.tree)
                .with("label", label.as_str())
                .with("rom_offset", hex6(spec.start))
                .with("rom_end_exclusive", hex6(spec.end))
                .with("compression", "kosinski")
                .with("compressed_size", compressed.len())
                .with("compressed_sha256", sha256(compressed))
                .with("decompressed_size", decompressed.len())
                .with("portrait_operand_bytes", operand_bytes)
                .with("is_talk_tree", talk)
                .with("entry_count", entries.len())
                .with("entries", entries),
        );
    }
    let region = Json::object()
        .with("start", hex6(DIALOGUE_REGION_START))
        .with("end_exclusive", hex6(region_end))
        .with("tree_count", trees.len())
        .with("blob_alignment", DIALOGUE_BLOB_ALIGNMENT);
    Ok((trees, total, region))
}

// ---------------------------------------------------------------------------
// System messages
// ---------------------------------------------------------------------------

fn terminator(rom: &[u8], from: usize) -> Option<usize> {
    rom.get(from..)?
        .iter()
        .position(|&b| b == 0xFF)
        .map(|i| from + i)
}

/// `cannot_get_off`: the mounted party's refusal, as a one-page entry.
fn cannot_get_off(rom: &[u8]) -> Result<Json, PackError> {
    let lea = slice(rom, CANNOT_GET_OFF_LEA, 6, CANNOT_GET_OFF_LABEL)?;
    if lea[..2] != LEA_ABS_A0 {
        return refuse(format!(
            "{CANNOT_GET_OFF_LABEL}: no `lea (abs).l, a0` at 0x{CANNOT_GET_OFF_LEA:06X}"
        ));
    }
    let offset = u32::from_be_bytes([lea[2], lea[3], lea[4], lea[5]]) as usize;
    let end = terminator(rom, offset).filter(|&e| e - offset <= 32);
    let Some(end) = end else {
        return refuse(format!(
            "{CANNOT_GET_OFF_LABEL} at 0x{offset:06X} has no terminator within a line"
        ));
    };
    let decoded = decode_string(&rom[offset..end], WINDOW, 1)?;
    let head = Json::object()
        .with("id", 0u8)
        .with("label", CANNOT_GET_OFF_LABEL)
        .with("rom_offset", hex6(offset))
        .with("charset", WINDOW);
    let out = entry(&decoded, head)?;
    if list(&out, "segments")
        .iter()
        .any(|s| s.get("text").is_none())
    {
        return refuse(format!("{CANNOT_GET_OFF_LABEL} holds a control code"));
    }
    Ok(out)
}

/// `system_messages`: the eleven "nothing here" lines, in an entry's shape.
fn system_messages(rom: &[u8]) -> Result<Json, PackError> {
    let mut offset = SYSTEM_MESSAGES;
    let mut messages = Vec::new();
    for (index, speaker) in SPEAKERS.iter().enumerate().take(SYSTEM_MESSAGE_COUNT) {
        let Some(end) = terminator(rom, offset) else {
            return refuse(format!(
                "{SYSTEM_MESSAGES_LABEL} message {index} at 0x{offset:06X} has no $FF terminator"
            ));
        };
        let decoded = decode_string(&rom[offset..end], DIALOGUE, 1)?;
        let head = Json::object()
            .with("id", index)
            .with("character_id", index)
            .with("portrait", index + 1)
            .with("portrait_symbol", *speaker)
            .with("rom_offset", hex6(offset));
        let message = entry(&decoded, head)?;
        let first_portrait = list(&message, "segments")
            .iter()
            .find(|s| string(s, "ctrl") == Some("portrait"))
            .and_then(|s| s.get("id").cloned());
        if first_portrait != Some(Json::Int(index as i128 + 1)) {
            return refuse(format!(
                "{SYSTEM_MESSAGES_LABEL} message {index} at 0x{offset:06X} does not open with \
                 portrait {}",
                index + 1
            ));
        }
        messages.push(message);
        offset = end + 1;
    }
    let block = slice(
        rom,
        SYSTEM_MESSAGES,
        offset - SYSTEM_MESSAGES,
        SYSTEM_MESSAGES_LABEL,
    )?;
    Ok(Json::object()
        .with("label", SYSTEM_MESSAGES_LABEL)
        .with("rom_offset", hex6(SYSTEM_MESSAGES))
        .with("rom_end_exclusive", hex6(offset))
        .with("compression", Json::Null)
        .with("size_bytes", block.len())
        .with("sha256", sha256(block))
        .with("count", messages.len())
        .with("charset", DIALOGUE)
        .with(
            "selector",
            Json::object()
                .with("routine", "Interaction_DoPlayerNothingMsg")
                .with("rom_offset", "0x058CE8")
                .with("ram", "Current_Party_Slots ($FFFFF40A)")
                .with(
                    "addressing",
                    "GetOffsetByID, counting $FF terminators from the label",
                )
                .with("note", "the id is the party leader's character id, 0..10"),
        )
        .with("alignment_pad_bytes", SYSTEM_MESSAGES_PAD)
        .with(
            "note",
            "Uncompressed, unlike the 43 trees, and not part of any of them: these are the lines \
             the leader says when Talk finds nothing. They are not counted in the census, which \
             is about the trees. The records after this block (cabinets, graves, flowers) each \
             have their own label and pointer and are not in this id space.",
        )
        .with("messages", messages)
        .with("cannot_get_off", cannot_get_off(rom)?))
}

// ---------------------------------------------------------------------------
// World selection, window and interaction
// ---------------------------------------------------------------------------

/// `extract_selection`: the live-world table and the first world's cutoff.
fn selection(rom: &[u8], decodes: &Decodes) -> Result<Json, PackError> {
    let code = slice(rom, SELECTION, 46, "Interaction_DisplayDialogue")?;
    for (at, len, digest) in SELECTION_PINS {
        if sha256(&code[at..at + len]) != digest {
            return refuse(format!(
                "Interaction_DisplayDialogue opcode mismatch at 0x{:06X}",
                SELECTION + at
            ));
        }
    }
    let word = |at: usize| usize::from(u16::from_be_bytes([code[at], code[at + 1]]));
    let (cutoff, override_offset) = (word(18), word(24));
    if cutoff > 0xFF || !override_offset.is_multiple_of(4) || override_offset < WORLD_COUNT * 4 {
        return refuse("invalid byte cutoff or world-tree override offset".into());
    }
    let table = u32::from_be_bytes([code[28], code[29], code[30], code[31]]) as usize;
    let pointers = slice(rom, table, override_offset + 4, "WorldDialogueTreePtrs")?;
    let specs = dialogue_tree_specs(rom, decodes)?;
    let tree_at = |at: usize| -> Result<usize, PackError> {
        let pointer = u32::from_be_bytes([
            pointers[at],
            pointers[at + 1],
            pointers[at + 2],
            pointers[at + 3],
        ]) as usize;
        specs
            .iter()
            .find(|s| s.start == pointer)
            .map(|s| s.tree)
            .ok_or_else(|| {
                PackError(format!(
                    "world dialogue pointer 0x{pointer:06X} is not a tree"
                ))
            })
    };
    Ok(Json::object()
        .with("routine_offset", hex6(SELECTION))
        .with("table_offset", hex6(table))
        .with(
            "world_trees",
            (0..WORLD_COUNT)
                .map(|i| tree_at(i * 4))
                .collect::<Result<Vec<_>, _>>()?,
        )
        .with(
            "first_world_override",
            Json::object()
                .with("entry_from", cutoff)
                .with("tree", tree_at(override_offset)?),
        ))
}

/// `Win_TalkDialogue` (`$05DEBC`) and `loc_5DF2A` (`$05DF2A`): the camp's
/// `TALK`/`MUMBL` selection routine (`ps4.asm:125774-125980`).
const TALK_ROUTINE: usize = 0x05DEBC;
const TALK_TABLE_LEA: usize = 0x05DF2A;

/// `talk_options`: reads `Win_TalkDialogue`'s retail constants and the
/// `$FFFF`-terminated `(event_flag, entry)` table (`TalkOption_DialogueIDs`)
/// directly from the ROM.
fn talk_options(rom: &[u8], decodes: &Decodes) -> Result<Json, PackError> {
    let code = slice(rom, TALK_ROUTINE, 0x38, "Win_TalkDialogue")?;
    // cmpi.w #<map>, ($EC28).w at +0x00
    if code[0..2] != [0x0C, 0x78] || code[4..6] != [0xEC, 0x28] {
        return refuse("Win_TalkDialogue map compare opcode mismatch".into());
    }
    let anger_tower_map = u16::from_be_bytes([code[2], code[3]]);
    // move.b #<flag>, d0 at +0x0C; move.b #<entry>, d0 at +0x1C
    if code[0x0C..0x0E] != [0x10, 0x3C] || code[0x1C..0x1E] != [0x10, 0x3C] {
        return refuse("Win_TalkDialogue Anger Tower flag/entry opcode mismatch".into());
    }
    let anger_tower_clear_flag = u16::from(code[0x0F]);
    let anger_tower_entry = code[0x1F];
    // move.l #<tree_low>, d0 at +0x24; cmpi.w #<cutoff>, d1 at +0x2A; move.l #<tree_high>, d0 at +0x30
    if code[0x24..0x26] != [0x20, 0x3C]
        || code[0x2A..0x2C] != [0x0C, 0x41]
        || code[0x30..0x32] != [0x20, 0x3C]
    {
        return refuse("Win_TalkDialogue tree dispatch opcode mismatch".into());
    }
    let low_ptr = u32::from_be_bytes([code[0x26], code[0x27], code[0x28], code[0x29]]) as usize;
    let tree_high_from = u16::from_be_bytes([code[0x2C], code[0x2D]]);
    let high_ptr = u32::from_be_bytes([code[0x32], code[0x33], code[0x34], code[0x35]]) as usize;
    let specs = dialogue_tree_specs(rom, decodes)?;
    let find_tree = |ptr: usize| -> Result<usize, PackError> {
        specs
            .iter()
            .find(|s| s.start == ptr)
            .map(|s| s.tree)
            .ok_or_else(|| PackError(format!("talk dialogue pointer 0x{ptr:06X} is not a tree")))
    };
    let tree_low = find_tree(low_ptr)?;
    let tree_high = find_tree(high_ptr)?;

    let lea = slice(rom, TALK_TABLE_LEA, 6, "loc_5DF2A lea")?;
    if lea[..2] != LEA_ABS_A0 {
        return refuse("loc_5DF2A lea opcode mismatch".into());
    }
    let table_offset = u32::from_be_bytes([lea[2], lea[3], lea[4], lea[5]]) as usize;
    let mut at = table_offset;
    let mut entries = Vec::new();
    loop {
        let pair = slice(rom, at, 2, "TalkOption_DialogueIDs")?;
        if pair == [0xFF, 0xFF] {
            break;
        }
        entries.push(
            Json::object()
                .with("flag", u16::from(pair[0]))
                .with("entry", pair[1]),
        );
        at += 2;
        if entries.len() > 256 {
            return refuse("TalkOption_DialogueIDs terminator not found".into());
        }
    }
    if entries.is_empty() {
        return refuse("TalkOption_DialogueIDs is empty".into());
    }
    Ok(Json::object()
        .with("routine_offset", hex6(TALK_ROUTINE))
        .with("table_offset", hex6(table_offset))
        .with("tree_low", tree_low)
        .with("tree_high", tree_high)
        .with("tree_high_from", tree_high_from)
        .with("default_entry", 0u8)
        .with("anger_tower_map", anger_tower_map)
        .with("anger_tower_clear_flag", anger_tower_clear_flag)
        .with("anger_tower_entry", anger_tower_entry)
        .with("entries", entries))
}

/// `window_json`: what a renderer needs to lay the window out.
fn window(scroll_arrow: &Json) -> Json {
    Json::object()
        .with("chars_per_line", CHARS_PER_LINE)
        .with("lines_per_window", LINES_PER_WINDOW)
        .with("glyph_width", 8u8)
        .with("glyph_height", 16u8)
        .with("tile_width", 32u8)
        .with("tile_height", 4u8)
        .with("screen_tile_x", 4u8)
        .with("screen_tile_y", 0x15u8)
        .with(
            "rect",
            Json::object()
                .with("x", 4 * TILE_PIXELS)
                .with("y", 0x15 * TILE_PIXELS)
                .with("width", 32 * TILE_PIXELS)
                .with("height", 4 * TILE_PIXELS),
        )
        .with("vram_tile", "0x580")
        .with("vram_address", "0xB000")
        .with("cram_line", DIALOGUE_CRAM_LINE)
        .with("palette", "Pal_Init_Line_3")
        .with("text_color_index", 0xFu8)
        .with("background_color_index", 0xEu8)
        .with("scroll_arrow", scroll_arrow.clone())
        .with(
            "page_endings",
            vec!["full", "wait", "close", "choice", "end"],
        )
        .with("chrome", "dialogue/window.json")
        .with(
            "note",
            "A glyph is 8x16 and the window holds 32 of them on each of two lines. The column \
             counter wraps at 32 (andi.w #$1F,d1), which swallows an explicit $FC landing \
             exactly there, and the line counter is masked to one bit (andi.w #1,d2), which is \
             what makes a full second line wait for input. $FC itself is not masked: a third \
             line would be written past the window's tiles.",
        )
}

/// `interaction_json`.
fn interaction() -> Json {
    Json::object()
        .with("grammar", "entry := $FA* ( $F6 event | $F3? text... )")
        .with("routine", "Interaction_ProcessDialogueTree")
        .with("rom_offset", "0x05887A")
        .with(
            "note",
            "The interaction code walks the preamble before RunText sees the entry: $FA follows \
             an event flag to another entry by id, $F6 fires an event instead of showing the \
             message, and $F3 suppresses Interaction_UpdateObj so the NPC keeps its facing. \
             $F6's operand is read as a word here, which is what fixes its length; \
             TextCtrlCode_Event skips only one byte and no retail data reaches it. The retail \
             scanner has no $FB branch.",
        )
        .with(
            "entry_addressing",
            "GetDialogueByID counts $FF bytes from the tree's start, so entry ids are dense and \
             include the empty entries.",
        )
}

/// `dialogue/trees.json`.
/// Returns the document and its digest.
pub fn write(
    rom: &[u8],
    root: &std::path::Path,
    scroll_arrow: &Json,
) -> Result<(Json, String), PackError> {
    let decodes = Decodes::new(rom);
    let (trees, total, region) = trees(rom, &decodes)?;
    let mut controls = Json::object();
    for (code, name, note) in CONTROLS {
        controls.insert(
            format!("0x{code:02X}"),
            Json::object().with("ctrl", name).with("note", note),
        );
    }
    let payload = Json::object()
        .with("format_version", FORMAT_VERSION)
        .with("kind", "dialogue_trees")
        .with("region", region)
        .with("tree_count", trees.len())
        .with("entry_count", total)
        .with("charset", DIALOGUE)
        .with("window", window(scroll_arrow))
        .with("interaction", interaction())
        .with("control_codes", controls)
        .with("font", "dialogue/font.json")
        .with("chrome", "dialogue/window.json")
        .with("system_messages", system_messages(rom)?)
        .with("world_interaction", selection(rom, &decodes)?)
        .with("talk_options", talk_options(rom, &decodes)?)
        .with("portraits", "dialogue/portraits.json")
        .with("trees", trees);
    let sha = crate::write_json(root, "dialogue/trees.json", &payload)?;
    Ok((payload, sha))
}

/// The control codes `CTRL_NAMES` names.
pub fn control_codes() -> Vec<u8> {
    CONTROLS.iter().map(|(code, _, _)| *code).collect()
}

/// The text window record the tree file and the manifest carry.
pub fn window_record(scroll_arrow: &Json) -> Json {
    window(scroll_arrow)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &str) -> Json {
        Json::object().with("text", s)
    }

    fn code(c: &str) -> Json {
        Json::object().with("ctrl", c)
    }

    fn pages(segments: &[Json]) -> Vec<(Vec<String>, String)> {
        paginate(segments)
            .unwrap()
            .iter()
            .map(|p| {
                let v = serde_json::Value::try_from(p).unwrap();
                (
                    v["lines"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|l| l.as_str().unwrap().to_owned())
                        .collect(),
                    v["end"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    }

    #[test]
    fn two_full_lines_fill_a_window_and_the_rest_ends_the_entry() {
        let long = "a".repeat(64) + "b";
        let got = pages(&[text(&long)]);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].1, "full");
        assert_eq!(got[0].0, vec!["a".repeat(32), "a".repeat(32)]);
        assert_eq!(got[1], (vec!["b".to_owned()], "end".to_owned()));
    }

    #[test]
    fn a_preamble_event_shows_nothing_and_a_wait_swallows_nothing_after_it() {
        assert!(pages(&[code("0xFA"), code("0xF6"), text("x")]).is_empty());
        let got = pages(&[code("0xF3"), text("hi"), code("0xFD"), text("yo")]);
        assert_eq!(got[0], (vec!["hi".to_owned()], "wait".to_owned()));
        assert_eq!(got[1], (vec!["yo".to_owned()], "end".to_owned()));
    }

    #[test]
    fn a_full_line_swallows_a_newline_landing_on_it() {
        let got = pages(&[text(&"a".repeat(32)), code("0xFC"), text("b")]);
        assert_eq!(got[0].0, vec!["a".repeat(32), "b".to_owned()]);
    }

    #[test]
    fn a_wait_of_zero_frames_is_256_and_fb_is_refused() {
        let seg = Json::object()
            .with("ctrl", "0xF9")
            .with("operands", vec![0u8]);
        let out = serde_json::Value::try_from(&control_segment(&seg).unwrap()).unwrap();
        assert_eq!(out["frames"], 256);
        assert!(control_segment(&code("0xFB")).is_err());
    }

    #[test]
    fn a_control_missing_its_code_operand_or_field_is_refused_not_zeroed() {
        let refused = |segment: Json| control_segment(&segment).unwrap_err().0;
        assert!(refused(Json::object()).contains("has no code"));
        assert!(refused(code("F9")).contains("not a 0x byte"));
        assert!(refused(code("0xF9")).contains("has no operand 0"));
        let one = |c: &str| code(c).with("operands", vec![1u8]);
        assert!(refused(one("0xF6")).contains("has no operand 1"));
        assert!(refused(one("0xF4")).contains("has no portrait_id"));
        assert!(refused(one("0xF2")).contains("has no action"));
        assert!(
            refused(code("0xF5").with("operands", vec![Json::Null, Json::Null]))
                .contains("is not a byte")
        );
        assert!(paginate(&[Json::object()]).is_err());
    }
}

#[cfg(test)]
mod retirement;
