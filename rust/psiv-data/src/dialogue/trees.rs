//! `dialogue/trees.json`: the decoded dialogue trees.
//!
//! One entry is a segment stream -- the byte stream regrouped into text runs
//! and control codes -- plus the pages the cartridge's text loop would show.
//! The control-code census is closed: see [`Ctrl`].

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::de::value::MapAccessDeserializer;
use serde::de::{
    DeserializeSeed, Error as _, IgnoredAny, IntoDeserializer as _, MapAccess, Visitor,
};
use serde::{Deserialize, Deserializer};
use std::borrow::Cow;
use std::cell::Cell;
use std::fmt;

use super::PixelRect;
use crate::hex::deserialize_prefixed_u8;

fn hex_byte_schema(_generator: &mut SchemaGenerator) -> Schema {
    json_schema!({
        "type": "string",
        "pattern": "^0[xX][0-9a-fA-F]{1,2}$",
        "description": "0x-prefixed hexadecimal control-code byte (e.g. \"0xF4\")."
    })
}

/// Type-0 area's world-indexed table and the first world's high-entry branch.
/// Decoded from `Interaction_DisplayDialogue` ($058844), not map geography.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, JsonSchema)]
pub struct WorldInteractionTrees {
    /// One tree per destination-menu world byte, in index order.
    pub world_trees: Vec<u8>,
    /// The first world's alternate tree for unsigned high entry ids.
    pub first_world_override: FirstWorldOverride,
}

/// The `cmpi.b` / `bcs` branch before the world table lookup.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FirstWorldOverride {
    /// Inclusive unsigned entry cutoff read from the cartridge instruction.
    pub entry_from: u8,
    /// The tree at the alternate pointer-table slot.
    pub tree: u8,
}

/// One `(event_flag, entry)` row of `TalkOption_DialogueIDs` (`$05DF52`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TalkOptionEntry {
    /// Event flag tested in priority order; first set flag wins.
    pub flag: u16,
    /// Dialogue entry id within the talk trees (`DialogueTree31`/`32`).
    pub entry: u8,
}

/// Camp `TALK` / `MUMBL` selection table (`Win_TalkDialogue`, `$05DEBC`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, JsonSchema)]
pub struct TalkOptions {
    /// Tree holding entries `< tree_high_from` (`DialogueTree31`).
    pub tree_low: u8,
    /// Tree holding entries `>= tree_high_from` (`DialogueTree32`).
    pub tree_high: u8,
    /// Inclusive entry cutoff where `tree_high` replaces `tree_low` (`$1A`).
    pub tree_high_from: u8,
    /// Entry selected when no flag in `entries` is set (`0`).
    pub default_entry: u8,
    /// Map id (`MapID_AngerTower_F2`, `$00FE`) that overrides the entry while
    /// `anger_tower_clear_flag` is still clear.
    pub anger_tower_map: u16,
    /// Event flag (`EventFlag_AngerTowerEnd`, `$E7`) that ends the override.
    pub anger_tower_clear_flag: u16,
    /// Override entry id (`$32`).
    pub anger_tower_entry: u8,
    /// Priority-ordered `(flag, entry)` rows read from `TalkOption_DialogueIDs`.
    pub entries: Vec<TalkOptionEntry>,
}

impl TalkOptions {
    /// Resolves `(tree, entry_id)` for the current `map_id` and event flags,
    /// matching `Win_TalkDialogue` (`ps4.asm:125774-125980`).
    #[must_use]
    pub fn resolve(&self, map_id: u16, is_flag_set: impl Fn(u16) -> bool) -> (u8, u16) {
        let mut entry = self
            .entries
            .iter()
            .find(|row| is_flag_set(row.flag))
            .map_or(self.default_entry, |row| row.entry);
        if map_id == self.anger_tower_map && !is_flag_set(self.anger_tower_clear_flag) {
            entry = self.anger_tower_entry;
        }
        let tree = if entry < self.tree_high_from {
            self.tree_low
        } else {
            self.tree_high
        };
        (tree, u16::from(entry))
    }
}

// ---------------------------------------------------------------------------
// trees.json
// ---------------------------------------------------------------------------

/// `dialogue/trees.json`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, JsonSchema)]
pub struct TreeFile {
    /// Pack format; checked against [`DIALOGUE_FORMAT_VERSION`].
    pub format_version: u32,
    /// Declared tree count, validated against `trees.len()`.
    pub tree_count: u32,
    /// Declared entry count across all trees.
    pub entry_count: u32,
    /// The trees, in tree order (`tree` is 1-based and dense).
    pub trees: Vec<DialogueTree>,
    /// The window metrics the text loop itself implies, as the decoder read
    /// them out of `RunText_CharacterLoop`. Cross-checked against
    /// `window.json` by the renderer, not here: this is the text side.
    pub window: TreeWindow,
    /// The per-character "Nothing here" lines (`WinTiles_PlayerNothingMsg`,
    /// stored uncompressed past the tree region): one message per party
    /// member, each carrying that member's portrait. Absent in packs built
    /// before the emission landed.
    #[serde(default)]
    pub system_messages: Option<SystemMessages>,
    /// World-indexed type-0 interaction selection. Older packs can still load
    /// NPC/scene dialogue, but cannot open a world interaction without this.
    #[serde(default)]
    pub world_interaction: Option<WorldInteractionTrees>,
    /// Camp `TALK` / `MUMBL` selection table (`Win_TalkDialogue`). Absent in
    /// packs built before talk extraction landed.
    #[serde(default)]
    pub talk_options: Option<TalkOptions>,
}

/// The uncompressed system-message block.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, JsonSchema)]
pub struct SystemMessages {
    /// The disassembly label the block came from.
    #[serde(default)]
    pub label: Option<String>,
    /// One message per party member, index = character slot (Chaz 0, ...).
    pub messages: Vec<DialogueEntry>,
    /// `CannotGetOffString`, `Event_GettingOffVehicle`'s refusal. `None` on a
    /// pack from before it was emitted.
    #[serde(default)]
    pub cannot_get_off: Option<DialogueEntry>,
}

/// One Kosinski tree.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, JsonSchema)]
pub struct DialogueTree {
    /// 1-based tree number, the value a map record's `dialogue_tree` holds.
    pub tree: u8,
    /// Disassembly label, such as `DialogueTree1`.
    pub label: String,
    /// Original compressed-tree address used by scene `DialogueTreesToRAM`
    /// calls. Older hand-authored fixtures may omit provenance.
    #[serde(default)]
    pub rom_offset: Option<String>,
    /// Talk-mode trees take a second `$F4` operand: the portrait slot.
    pub is_talk_tree: bool,
    /// 1 for field trees, 2 for talk trees.
    pub portrait_operand_bytes: u8,
    /// Declared entry count, validated against `entries.len()`.
    pub entry_count: u32,
    /// Entries in id order, ids dense from 0.
    pub entries: Vec<DialogueEntry>,
}

impl DialogueTree {
    /// Numeric form of the pack's hexadecimal ROM address.
    #[must_use]
    pub fn rom_address(&self) -> Option<u32> {
        crate::hex::parse_prefixed_u32(self.rom_offset.as_deref()?)
    }

    /// One entry by id. Ids are dense, so this is an index.
    #[must_use]
    pub fn entry(&self, id: u16) -> Option<&DialogueEntry> {
        self.entries.get(usize::from(id))
    }
}

/// One entry: what an NPC says, from the byte after the previous `$FF` to the
/// next one.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, JsonSchema)]
pub struct DialogueEntry {
    /// Entry id within its tree.
    pub id: u16,
    /// The decoded text with `$FC` newlines as `\n` and control codes
    /// dropped; for logs and searching, never for layout.
    pub text: String,
    /// The byte stream regrouped: text runs and control codes in order.
    pub segments: Vec<Segment>,
    /// What the cartridge's text loop would show, window by window. The
    /// renderer derives the same thing from `segments` at runtime; this is the
    /// extractor's own answer, which makes it the oracle the runtime is tested
    /// against.
    pub pages: Vec<Page>,
}

/// One windowful of text.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Page {
    /// One or two lines, already broken exactly as the cartridge breaks them.
    pub lines: Vec<String>,
    /// Why the page ended.
    pub end: PageEnd,
}

/// Why a page ended -- which is also what the player has to do about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PageEnd {
    /// Both lines filled with text still to come: the arrow appears and the
    /// window waits, exactly as `$FD` does.
    Full,
    /// `$FD`: show the arrow, wait, clear, restart at line 0.
    Wait,
    /// `$F7`: the caller resumes after this byte.
    Close,
    /// `$F5`: a yes/no choice follows.
    Choice,
    /// The entry ran out ($FE/$FF, or a null code).
    End,
}

/// The window as the text loop sees it (`trees.json`'s `window` block).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, JsonSchema)]
pub struct TreeWindow {
    /// 32.
    pub chars_per_line: u32,
    /// 2.
    pub lines_per_window: u32,
    /// 8.
    pub glyph_width: u32,
    /// 16.
    pub glyph_height: u32,
    /// The text area itself, without the frame, in Genesis screen pixels.
    pub rect: PixelRect,
    /// Where the scroll arrow sprite sits when a page waits.
    pub scroll_arrow: ScrollArrow,
}

/// The scroll-arrow sprite's screen position and emitted art.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, JsonSchema)]
pub struct ScrollArrow {
    /// Screen x, in Genesis pixels.
    pub screen_x: i32,
    /// Screen y, in Genesis pixels.
    pub screen_y: i32,
    /// The extracted 2x1 hardware sprite, pack-root-relative.
    pub png: String,
    /// Sprite width in pixels: 16.
    pub width: u32,
    /// Sprite height in pixels: 8.
    pub height: u32,
}

// ---------------------------------------------------------------------------
// Segments
// ---------------------------------------------------------------------------

/// `$F4` id 0: hide the portrait window.
pub const PORTRAIT_HIDE: u8 = 0;

/// One piece of an entry: a run of glyphs, or one control code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Segment {
    /// A run of characters, flushed at every control code.
    Text(String),
    /// One control code with its operands.
    Control(Ctrl),
}

impl<'de> Deserialize<'de> for Segment {
    /// Text segments are `{"text": ...}` and control segments are tagged by
    /// `ctrl`. Hand-written rather than `#[serde(untagged)]` so an unknown
    /// control name reports itself instead of "data did not match any variant".
    ///
    /// Read as a stream: the first key decides. `text` first is a text run; any
    /// other first key starts a control segment, which reads on through
    /// [`Ctrl`]'s own rules with that key handed back to it. A `text` key met
    /// later, as when keys arrive sorted, still marks a text run with keys it
    /// does not carry.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(SegmentVisitor)
    }
}

const TEXT_ONLY: &str = "a text segment carries nothing but `text`";

struct SegmentVisitor;

impl<'de> Visitor<'de> for SegmentVisitor {
    type Value = Segment;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a text segment `{\"text\": ...}` or a control segment tagged by `ctrl`")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Segment, A::Error> {
        let first = map.next_key::<String>()?;
        if first.as_deref() == Some("text") {
            let text = map.next_value_seed(TextSeed)?;
            if map.next_key::<IgnoredAny>()?.is_some() {
                return Err(A::Error::custom(TEXT_ONLY));
            }
            return Ok(Segment::Text(text));
        }
        let saw_text = Cell::new(false);
        let rest = FirstKeyThen {
            first,
            rest: map,
            saw_text: &saw_text,
        };
        Ctrl::deserialize(MapAccessDeserializer::new(rest))
            .map(Segment::Control)
            .map_err(|error| {
                if saw_text.get() {
                    A::Error::custom(TEXT_ONLY)
                } else {
                    error
                }
            })
    }
}

/// A text segment's `text`, which must be a string.
struct TextSeed;

impl<'de> DeserializeSeed<'de> for TextSeed {
    type Value = String;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<String, D::Error> {
        deserializer.deserialize_string(self)
    }
}

impl Visitor<'_> for TextSeed {
    type Value = String;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("segment `text` as a string")
    }

    fn visit_str<E: serde::de::Error>(self, text: &str) -> Result<String, E> {
        Ok(text.to_owned())
    }

    fn visit_string<E: serde::de::Error>(self, text: String) -> Result<String, E> {
        Ok(text)
    }
}

/// A map whose first key was already read: yields that key again, then the
/// rest, noting whether any of them is `text`.
struct FirstKeyThen<'a, A> {
    first: Option<String>,
    rest: A,
    saw_text: &'a Cell<bool>,
}

impl<'de, A: MapAccess<'de>> MapAccess<'de> for FirstKeyThen<'_, A> {
    type Error = A::Error;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, A::Error> {
        let key = match self.first.take() {
            Some(key) => key,
            None => match self.rest.next_key::<String>()? {
                Some(key) => key,
                None => return Ok(None),
            },
        };
        if key == "text" {
            self.saw_text.set(true);
        }
        seed.deserialize(key.into_deserializer()).map(Some)
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, A::Error> {
        self.rest.next_value_seed(seed)
    }

    fn size_hint(&self) -> Option<usize> {
        self.rest
            .size_hint()
            .map(|rest| rest + usize::from(self.first.is_some()))
    }
}

impl JsonSchema for Segment {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("Segment")
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "description": "One dialogue entry piece: either a text run (`{\"text\": \"...\"}`) or a tagged control code.",
            "oneOf": [
                {
                    "type": "object",
                    "properties": {
                        "text": { "type": "string" }
                    },
                    "required": ["text"],
                    "additionalProperties": false
                },
                generator.subschema_for::<Ctrl>()
            ]
        })
    }
}

/// Every control code the retail trees contain, as
/// `TextCtrlCodesJmpTbl` dispatches them.
///
/// The census is closed on purpose: `$F0`, `$F1`, `$F8` and `$FB` are
/// `TextCtrlCode_Null` and `$FE`/`$FF` terminate, so the decoder ends the entry
/// on them and never emits a segment for one. A name outside this list means
/// the pack was written by a decoder this build does not understand, and the
/// load fails rather than guessing.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(tag = "ctrl", rename_all = "snake_case", deny_unknown_fields)]
pub enum Ctrl {
    /// `$F2`: `TextActionsOffs` sub-dispatch.
    Action {
        /// Raw code byte, `0xF2`.
        #[serde(deserialize_with = "deserialize_prefixed_u8")]
        #[schemars(schema_with = "hex_byte_schema")]
        code: u8,
        /// The bytes that followed it.
        operands: Vec<u8>,
        /// Which action, by name.
        action: ActionKind,
        /// The `TextActionsOffs` index.
        action_id: u8,
        /// Sound id, for the two sound actions.
        #[serde(default)]
        sound: Option<u8>,
        /// Panel id, for `load_panel`. A word: `$F2 00` takes two operand
        /// bytes and retail data reaches 397.
        #[serde(default)]
        panel: Option<u16>,
        /// Event flag, for `set_event_flag`.
        #[serde(default)]
        flag: Option<u8>,
    },
    /// `$F3`: preamble only -- the NPC does not turn to face the player.
    KeepNpcFacing {
        /// Raw code byte, `0xF3`.
        #[serde(deserialize_with = "deserialize_prefixed_u8")]
        #[schemars(schema_with = "hex_byte_schema")]
        code: u8,
        /// Always empty.
        operands: Vec<u8>,
    },
    /// `$F4`: show portrait `id`; id 0 hides the portrait window.
    Portrait {
        /// Raw code byte, `0xF4`.
        #[serde(deserialize_with = "deserialize_prefixed_u8")]
        #[schemars(schema_with = "hex_byte_schema")]
        code: u8,
        /// One byte, or two in a talk tree.
        operands: Vec<u8>,
        /// Portrait id into `DialoguePortraitArtPtrs`.
        id: u8,
        /// Talk-mode slot; shifts the portrait right by 12 tiles per slot.
        /// `None` outside talk trees.
        #[serde(default)]
        position: Option<u8>,
    },
    /// `$F5`: yes/no window; each answer is an entry id in this tree.
    YesNo {
        /// Raw code byte, `0xF5`.
        #[serde(deserialize_with = "deserialize_prefixed_u8")]
        #[schemars(schema_with = "hex_byte_schema")]
        code: u8,
        /// Relative entry counts, starting after both operands.
        operands: Vec<u8>,
        /// YES offset. Zero continues inside this entry; positive values
        /// count following `$FF` delimiters.
        yes_entry: u16,
        /// NO offset, using the same relative cursor as YES.
        no_entry: u16,
    },
    /// `$F6`: preamble only -- fire event `id` instead of showing anything.
    Event {
        /// Raw code byte, `0xF6`.
        #[serde(deserialize_with = "deserialize_prefixed_u8")]
        #[schemars(schema_with = "hex_byte_schema")]
        code: u8,
        /// The event id as a word.
        operands: Vec<u8>,
        /// Event id.
        id: u16,
    },
    /// `$F7`: close the window; the caller resumes after this byte.
    Close {
        /// Raw code byte, `0xF7`.
        #[serde(deserialize_with = "deserialize_prefixed_u8")]
        #[schemars(schema_with = "hex_byte_schema")]
        code: u8,
        /// Always empty.
        operands: Vec<u8>,
    },
    /// `$F9`: hold for `frames` frames.
    Delay {
        /// Raw code byte, `0xF9`.
        #[serde(deserialize_with = "deserialize_prefixed_u8")]
        #[schemars(schema_with = "hex_byte_schema")]
        code: u8,
        /// One byte.
        operands: Vec<u8>,
        /// Frames to hold.
        frames: u16,
    },
    /// `$FA`: if the event flag is set, continue at `then_entry`.
    FlagCheck {
        /// Raw code byte, `0xFA`.
        #[serde(deserialize_with = "deserialize_prefixed_u8")]
        #[schemars(schema_with = "hex_byte_schema")]
        code: u8,
        /// Flag then target entry.
        operands: Vec<u8>,
        /// Event flag number.
        flag: u8,
        /// What kind of flag it is; always `event_flag` in retail data.
        scope: FlagScope,
        /// Entry to continue at when the flag is set.
        then_entry: u16,
    },
    /// `$FC`: newline. Does not check the two-line limit.
    Newline {
        /// Raw code byte, `0xFC`.
        #[serde(deserialize_with = "deserialize_prefixed_u8")]
        #[schemars(schema_with = "hex_byte_schema")]
        code: u8,
        /// Always empty.
        operands: Vec<u8>,
    },
    /// `$FD`: show the arrow, wait for input, clear, restart at line 0.
    Wait {
        /// Raw code byte, `0xFD`.
        #[serde(deserialize_with = "deserialize_prefixed_u8")]
        #[schemars(schema_with = "hex_byte_schema")]
        code: u8,
        /// Always empty.
        operands: Vec<u8>,
    },
}

impl Ctrl {
    /// The code byte the pack recorded.
    #[must_use]
    pub const fn code(&self) -> u8 {
        match self {
            Ctrl::Action { code, .. }
            | Ctrl::KeepNpcFacing { code, .. }
            | Ctrl::Portrait { code, .. }
            | Ctrl::YesNo { code, .. }
            | Ctrl::Event { code, .. }
            | Ctrl::Close { code, .. }
            | Ctrl::Delay { code, .. }
            | Ctrl::FlagCheck { code, .. }
            | Ctrl::Newline { code, .. }
            | Ctrl::Wait { code, .. } => *code,
        }
    }

    /// The operand bytes that followed the code.
    #[must_use]
    pub fn operands(&self) -> &[u8] {
        match self {
            Ctrl::Action { operands, .. }
            | Ctrl::KeepNpcFacing { operands, .. }
            | Ctrl::Portrait { operands, .. }
            | Ctrl::YesNo { operands, .. }
            | Ctrl::Event { operands, .. }
            | Ctrl::Close { operands, .. }
            | Ctrl::Delay { operands, .. }
            | Ctrl::FlagCheck { operands, .. }
            | Ctrl::Newline { operands, .. }
            | Ctrl::Wait { operands, .. } => operands,
        }
    }

    /// The code byte `TextCtrlCodesJmpTbl` reaches this handler from.
    #[must_use]
    pub const fn expected_code(&self) -> u8 {
        match self {
            Ctrl::Action { .. } => 0xF2,
            Ctrl::KeepNpcFacing { .. } => 0xF3,
            Ctrl::Portrait { .. } => 0xF4,
            Ctrl::YesNo { .. } => 0xF5,
            Ctrl::Event { .. } => 0xF6,
            Ctrl::Close { .. } => 0xF7,
            Ctrl::Delay { .. } => 0xF9,
            Ctrl::FlagCheck { .. } => 0xFA,
            Ctrl::Newline { .. } => 0xFC,
            Ctrl::Wait { .. } => 0xFD,
        }
    }

    /// The pack's name for this code, for messages and logs.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Ctrl::Action { .. } => "action",
            Ctrl::KeepNpcFacing { .. } => "keep_npc_facing",
            Ctrl::Portrait { .. } => "portrait",
            Ctrl::YesNo { .. } => "yes_no",
            Ctrl::Event { .. } => "event",
            Ctrl::Close { .. } => "close",
            Ctrl::Delay { .. } => "delay",
            Ctrl::FlagCheck { .. } => "flag_check",
            Ctrl::Newline { .. } => "newline",
            Ctrl::Wait { .. } => "wait",
        }
    }
}

/// What a `$F2` action does, by `TextActionsOffs` index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ActionKind {
    /// 0: load cutscene panel `panel`.
    LoadPanel,
    /// 1: destroy the most recent panel.
    DestroyLastPanel,
    /// 2: destroy every panel.
    DestroyAllPanels,
    /// 3: play sound `sound`.
    LoadSound,
    /// 4: the second sound entry point.
    #[serde(rename = "load_sound_2")]
    LoadSound2,
    /// 6: reload the palette.
    UpdatePalette,
    /// 7: Zio's eyes turn red.
    ZioEyesRed,
    /// 8: pause the music.
    PauseMusic,
    /// 9: resume the music.
    ResumeMusic,
    /// 10: the sabotage alarm's red palette.
    SabotageAlarmRedPalette,
    /// 11: set event flag `flag`.
    SetEventFlag,
    /// 12: Elsydeon breaks.
    ElsydeonBroken,
}

/// What a `$FA` check reads. Retail data only ever checks event flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FlagScope {
    /// The event flag array.
    EventFlag,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_segment_reads_the_same_from_file_order_and_sorted_keys() {
        let wait = Segment::Control(Ctrl::Wait {
            code: 0xFD,
            operands: vec![],
        });
        for text in [
            r#"{"code": "0xFD", "ctrl": "wait", "operands": []}"#,
            r#"{"operands": [], "ctrl": "wait", "code": "0xFD"}"#,
        ] {
            assert_eq!(
                serde_json::from_str::<Segment>(text).unwrap(),
                wait,
                "{text}"
            );
            let value: serde_json::Value = serde_json::from_str(text).unwrap();
            assert_eq!(
                serde_json::from_value::<Segment>(value).unwrap(),
                wait,
                "{text}"
            );
        }
        assert_eq!(
            serde_json::from_str::<Segment>(r#"{"text": "Hi"}"#).unwrap(),
            Segment::Text("Hi".into())
        );
        // A text run with a key it does not carry, wherever `text` falls.
        for text in [
            r#"{"text": "Hi", "color": 3}"#,
            r#"{"color": 3, "text": "Hi"}"#,
        ] {
            let err = serde_json::from_str::<Segment>(text)
                .unwrap_err()
                .to_string();
            assert!(err.contains("carries nothing but `text`"), "{text}: {err}");
            let value: serde_json::Value = serde_json::from_str(text).unwrap();
            let err = serde_json::from_value::<Segment>(value)
                .unwrap_err()
                .to_string();
            assert!(err.contains("carries nothing but `text`"), "{text}: {err}");
        }
        let err = serde_json::from_str::<Segment>(r#"{"text": 5}"#)
            .unwrap_err()
            .to_string();
        assert!(err.contains("segment `text` as a string"), "{err}");
        let err = serde_json::from_str::<Segment>("{}")
            .unwrap_err()
            .to_string();
        assert!(err.contains("ctrl"), "{err}");
    }

    fn sample_talk_options() -> TalkOptions {
        TalkOptions {
            tree_low: 31,
            tree_high: 32,
            tree_high_from: 0x1A,
            default_entry: 0,
            anger_tower_map: 0x00FE,
            anger_tower_clear_flag: 0xE7,
            anger_tower_entry: 0x32,
            entries: vec![
                TalkOptionEntry {
                    flag: 0x40,
                    entry: 0x20,
                },
                TalkOptionEntry {
                    flag: 0x10,
                    entry: 0x05,
                },
            ],
        }
    }

    #[test]
    fn talk_options_resolve_follows_priority_tree_split_and_anger_tower_override() {
        let talk = sample_talk_options();
        // Default entry when no flag is set.
        assert_eq!(talk.resolve(0x0047, |_| false), (31, 0));
        // Low entry stays in tree_low.
        assert_eq!(talk.resolve(0x0047, |f| f == 0x10), (31, 0x05));
        // Higher priority row wins and selects tree_high when >= tree_high_from.
        assert_eq!(talk.resolve(0x0047, |f| f == 0x10 || f == 0x40), (32, 0x20));
        // Anger Tower F2 overrides while clear flag is unset.
        assert_eq!(talk.resolve(0x00FE, |f| f == 0x10), (32, 0x32));
        // Once Anger Tower is cleared, normal priority resumes.
        assert_eq!(talk.resolve(0x00FE, |f| f == 0x10 || f == 0xE7), (31, 0x05));
    }
}
