//! The dialogue pack: trees, font, window chrome, portraits.
//!
//! `runtime-pack/dialogue/` is four JSONs plus their art. `trees.json` holds
//! all 43 Kosinski trees decoded into entries, each entry both as a segment
//! stream (text runs and control codes, exactly the byte stream regrouped) and
//! as the pages `RunText_CharacterLoop` would show; `font.json` maps a
//! character to its cell in the 8x16 glyph strip; `window.json` is the frame's
//! tile roles, geometry rule and open animation; `portraits.json` is the `$F4`
//! table. This module is the only thing in the workspace that knows that shape.
//!
//! Fail-closed like the rest of the crate: an unknown control name, a `$F4`
//! pointing at a portrait the table does not have, a character with no glyph, a
//! missing window role or a page wider than the window all stop the load. The
//! extractor proves "zero unknown control bytes and zero unmapped glyphs across
//! all trees" against the ROM (docs/source-notes/formats.md) -- this side re-proves it against
//! the pack, so a hand-edited or half-written pack cannot reach the renderer.
//!
//! ```no_run
//! use psiv_data::DialogueSet;
//! use std::path::Path;
//!
//! let dialogue = DialogueSet::load(Path::new("runtime-pack"))?;
//! // Map $010 (Piata) binds dialogue tree 1; NPC dialogue ids index into it.
//! let entry = dialogue.entry(1, 0).expect("tree 1 entry 0 exists");
//! assert_eq!(entry.pages[0].lines[0], "Are you a hunter?");
//! # Ok::<(), psiv_data::DataError>(())
//! ```

use std::collections::BTreeSet;
use std::fmt;
use std::path::Path;

use crate::error::DataError;

mod chrome;
#[cfg(test)]
mod selection_tests;
mod trees;

pub use chrome::{
    CellRegion, FontFile, Glyph, GlyphMetrics, MenuWindow, OpenAnimation, PixelRect, Portrait,
    PortraitFile, PortraitGeometry, PortraitWindow, Role, RoleTile, TextWindow, WindowFile,
    WindowGeometry, WindowPalette, WindowRecord,
};
pub use trees::{
    ActionKind, Ctrl, DialogueEntry, DialogueTree, FirstWorldOverride, FlagScope, PORTRAIT_HIDE,
    Page, PageEnd, ScrollArrow, Segment, SystemMessages, TreeFile, TreeWindow,
    WorldInteractionTrees,
};

/// Format version every file of the dialogue pack declares: the pack's own,
/// which the emitter stamps on dialogue files too.
pub const DIALOGUE_FORMAT_VERSION: u32 = crate::manifest::PACK_FORMAT_VERSION;

/// Characters on one line of the message window.
///
/// `addq.w #1,d1 / andi.w #$1F,d1` at `0x06A0CE`: the column counter wraps at
/// 32, which is what makes a full line break by itself.
pub const CHARS_PER_LINE: usize = 32;

/// Lines the message window holds.
///
/// `andi.w #1,d2` at `0x06A0F0`: the line counter is one bit wide, so a full
/// second line waits for input instead of writing a third.
pub const LINES_PER_WINDOW: usize = 2;

// ---------------------------------------------------------------------------
// The set
// ---------------------------------------------------------------------------

/// The whole dialogue pack, loaded and cross-validated.
///
/// A pack read from a directory always has one ([`GameData::load`] reads it
/// with the rest), and the runtime refuses to build without it; only a
/// synthetic pack built with [`GameData::from_parts`](crate::GameData::from_parts)
/// carries none.
#[derive(Debug, Clone, PartialEq)]
pub struct DialogueSet {
    /// `dialogue/trees.json`: the 43 trees and their entries.
    pub trees: TreeFile,
    /// `dialogue/font.json`: the 8x16 glyph strip and its character map.
    pub font: FontFile,
    /// `dialogue/window.json`: frame tiles, geometry, open animation.
    pub window: WindowFile,
    /// `dialogue/portraits.json`: the `$F4` portrait table.
    pub portraits: PortraitFile,
}

impl DialogueSet {
    /// Loads and validates `<pack_dir>/dialogue/`.
    ///
    /// # Errors
    ///
    /// Any missing file, malformed JSON, unknown control name, unresolved
    /// portrait id, uncovered character, incomplete window role set or
    /// internally inconsistent count stops the load.
    pub fn load(pack_dir: &Path) -> Result<DialogueSet, DataError> {
        Self::load_overlay(&crate::mods::PackOverlay::base(pack_dir))
    }

    /// Reads and validates the four `dialogue/` files through a [`crate::PackOverlay`].
    pub fn load_overlay(overlay: &crate::mods::PackOverlay) -> Result<DialogueSet, DataError> {
        let set = DialogueSet {
            trees: overlay.read_json_data("dialogue/trees.json")?,
            font: overlay.read_json_data("dialogue/font.json")?,
            window: overlay.read_json_data("dialogue/window.json")?,
            portraits: overlay.read_json_data("dialogue/portraits.json")?,
        };
        set.validate(overlay)?;
        Ok(set)
    }

    /// One tree by its 1-based number, the way a map record binds it.
    ///
    /// A loaded set stores tree `n` at index `n - 1` (validated on load), so
    /// this is an index; a hand-built set that is not in order is scanned.
    #[must_use]
    pub fn tree(&self, tree: u8) -> Option<&DialogueTree> {
        let trees = &self.trees.trees;
        usize::from(tree)
            .checked_sub(1)
            .and_then(|at| trees.get(at))
            .filter(|t| t.tree == tree)
            .or_else(|| trees.iter().find(|t| t.tree == tree))
    }

    /// One entry: the map's `dialogue_tree` (1-based) and an NPC's
    /// `dialogue_id`.
    ///
    /// `GetDialogueByID` counts `$FF` bytes from the tree's start, so ids are
    /// dense and include the empty entries -- an id that lands on one resolves
    /// to an entry with no segments, which is the cartridge's own "this object
    /// says nothing" and not an error.
    #[must_use]
    pub fn entry(&self, tree: u8, dialogue_id: u16) -> Option<&DialogueEntry> {
        self.tree(tree)?.entry(dialogue_id)
    }

    /// A portrait by `$F4` id. Id 0 is the null entry: it hides the window.
    ///
    /// The table lists portrait `n` at index `n - 1`; any other order is
    /// scanned.
    #[must_use]
    pub fn portrait(&self, id: u8) -> Option<&Portrait> {
        let portraits = &self.portraits.portraits;
        usize::from(id)
            .checked_sub(1)
            .and_then(|at| portraits.get(at))
            .filter(|p| p.id == id)
            .or_else(|| portraits.iter().find(|p| p.id == id))
    }

    /// The party leader's "Nothing here" line — the cartridge's answer to an
    /// empty-handed confirm, one per character (slot 0 = Chaz). `None` on a
    /// pack from before the system-message emission.
    #[must_use]
    pub fn nothing_here(&self, character_slot: usize) -> Option<&DialogueEntry> {
        self.trees
            .system_messages
            .as_ref()?
            .messages
            .get(character_slot)
    }

    /// `Event_GettingOffVehicle`'s refusal line, the one a mounted party gets
    /// on ground it cannot step down onto. `None` on an older pack.
    #[must_use]
    pub fn cannot_get_off(&self) -> Option<&DialogueEntry> {
        self.trees.system_messages.as_ref()?.cannot_get_off.as_ref()
    }

    /// Where `ch` sits in the glyph strip.
    ///
    /// `glyphs` lists every cell of the strip, so byte `b` is index `b`; a
    /// font listed in another order is scanned.
    #[must_use]
    pub fn glyph(&self, ch: char) -> Option<&Glyph> {
        let byte = *self.font.by_char.get(&ch)?;
        let glyphs = &self.font.glyphs;
        glyphs
            .get(usize::from(byte))
            .filter(|g| g.byte == byte)
            .or_else(|| glyphs.iter().find(|g| g.byte == byte))
    }

    /// Every rule that spans two files or two records. Called by
    /// [`DialogueSet::load_overlay`]; separate so the tests can drive it on fixtures.
    fn validate(&self, overlay: &crate::mods::PackOverlay) -> Result<(), DataError> {
        let trees_path = overlay.logical_path("dialogue/trees.json");
        let window_path = overlay.logical_path("dialogue/window.json");
        let portraits_path = overlay.logical_path("dialogue/portraits.json");

        for found in [
            self.trees.format_version,
            self.font.format_version,
            self.window.format_version,
            self.portraits.format_version,
        ] {
            if found != DIALOGUE_FORMAT_VERSION {
                return Err(DataError::FormatVersion {
                    found,
                    expected: DIALOGUE_FORMAT_VERSION,
                });
            }
        }

        self.validate_window(&window_path)?;
        self.validate_trees(&trees_path)?;
        if let Some(selection) = &self.trees.world_interaction {
            if selection.world_trees.len() != 6 {
                return Err(defect(
                    &trees_path,
                    "world_interaction needs six world trees",
                ));
            }
            for tree in selection
                .world_trees
                .iter()
                .chain(std::iter::once(&selection.first_world_override.tree))
            {
                if self.tree(*tree).is_none() {
                    return Err(defect(
                        &trees_path,
                        format!("world_interaction references absent tree {tree}"),
                    ));
                }
            }
        }
        self.validate_portrait_files(overlay, &portraits_path)?;
        Ok(())
    }

    /// The geometry rule needs all nine roles, and the two windows the
    /// renderer places must agree with the cell grid they are derived from.
    fn validate_window(&self, path: &Path) -> Result<(), DataError> {
        for role in Role::ALL {
            if !self.window.roles.contains_key(role.as_str()) {
                return Err(defect(
                    path,
                    format!(
                        "roles is missing {role}; the geometry rule draws all nine \
                         ({}) and nothing else",
                        Role::ALL.map(Role::as_str).join(", ")
                    ),
                ));
            }
        }

        let text = &self.window.text_window;
        if text.chars_per_line as usize != CHARS_PER_LINE
            || text.lines_per_window as usize != LINES_PER_WINDOW
        {
            return Err(defect(
                path,
                format!(
                    "text_window is {}x{} characters; the routine's masks fix it at \
                     {CHARS_PER_LINE}x{LINES_PER_WINDOW}",
                    text.chars_per_line, text.lines_per_window
                ),
            ));
        }

        let geometry = &self.window.geometry;
        let coordinate = |name: &str, value: u32| {
            i32::try_from(value).map_err(|_| {
                defect(
                    path,
                    format!("geometry {name} {value} does not fit a screen coordinate"),
                )
            })
        };
        let cell = coordinate("cell_pixels", geometry.cell_pixels)?;
        let border = coordinate("border_cells", geometry.border_cells)?;
        if cell == 0 {
            return Err(defect(path, "geometry cell_pixels is 0"));
        }

        // The pack's own numbers, so every step is checked: a hand-edited
        // window is refused by name, never wrapped.
        let overflow = || {
            defect(
                path,
                format!(
                    "text_window size overflows a screen coordinate: {} glyphs of {}px on {} \
                     lines of {}px inside a {border}-cell border of {cell}px cells",
                    text.chars_per_line, text.glyph_width, text.lines_per_window, text.glyph_height
                ),
            )
        };
        let span = |count: u32, size: u32| {
            count
                .checked_mul(size)
                .and_then(|pixels| i32::try_from(pixels).ok())
        };
        let frame = border
            .checked_mul(cell)
            .and_then(|pixels| pixels.checked_mul(2))
            .ok_or_else(overflow)?;
        let interior_w = span(text.chars_per_line, text.glyph_width).ok_or_else(overflow)?;
        let interior_h = span(text.lines_per_window, text.glyph_height).ok_or_else(overflow)?;
        let expected_w = interior_w.checked_add(frame).ok_or_else(overflow)?;
        let expected_h = interior_h.checked_add(frame).ok_or_else(overflow)?;
        if text.rect.width != expected_w || text.rect.height != expected_h {
            return Err(defect(
                path,
                format!(
                    "text_window rect is {}x{} but {} glyphs of {}px on {} lines of {}px \
                     inside a {border}-cell border is {expected_w}x{expected_h}",
                    text.rect.width,
                    text.rect.height,
                    text.chars_per_line,
                    text.glyph_width,
                    text.lines_per_window,
                    text.glyph_height
                ),
            ));
        }
        if geometry.open_animation.step_cells == 0 {
            return Err(defect(
                path,
                "open_animation step_cells is 0: it never opens",
            ));
        }
        // `Window_Create` indexes the menu group by record, so the list is
        // dense, and `Window_Draw` needs a frame of at least two cells.
        for (at, window) in self.window.menu_windows.iter().enumerate() {
            if window.index as usize != at {
                return Err(defect(
                    path,
                    format!("menu_windows[{at}] is record {}", window.index),
                ));
            }
            if window.width_cells < 2 || window.height_cells < 2 {
                return Err(defect(
                    path,
                    format!(
                        "menu window {at} is {}x{} cells, less than its frame",
                        window.width_cells, window.height_cells
                    ),
                ));
            }
        }
        Ok(())
    }

    /// Everything the trees promise about themselves and about the other three
    /// files: counts, dense ids, in-range jumps, portraits that resolve,
    /// characters that have glyphs, pages that fit the window. The system
    /// messages are drawn by the same window, so they answer to the same entry
    /// rules; they belong to no tree, so they cannot jump.
    fn validate_trees(&self, path: &Path) -> Result<(), DataError> {
        let trees = &self.trees.trees;
        if trees.len() != self.trees.tree_count as usize {
            return Err(defect(
                path,
                format!(
                    "tree_count is {} but the file holds {} trees",
                    self.trees.tree_count,
                    trees.len()
                ),
            ));
        }
        let total: usize = trees.iter().map(|t| t.entries.len()).sum();
        if total != self.trees.entry_count as usize {
            return Err(defect(
                path,
                format!(
                    "entry_count is {} but the trees hold {total} entries",
                    self.trees.entry_count
                ),
            ));
        }

        if trees.len() > usize::from(u8::MAX) {
            return Err(defect(
                path,
                format!(
                    "{} trees exceed the 1-based u8 tree id space (max {})",
                    trees.len(),
                    u8::MAX
                ),
            ));
        }
        let mut addresses = std::collections::BTreeSet::new();
        let mut seen_trees = std::collections::BTreeSet::new();
        for (index, tree) in trees.iter().enumerate() {
            if tree.rom_offset.is_some() {
                let address = tree
                    .rom_address()
                    .ok_or_else(|| defect(path, format!("{}: invalid rom_offset", tree.label)))?;
                if !addresses.insert(address) {
                    return Err(defect(
                        path,
                        format!("{}: duplicate rom_offset", tree.label),
                    ));
                }
            }
            if tree.tree == 0 {
                return Err(defect(
                    path,
                    format!(
                        "tree numbers are 1-based, so trees[{index}] ({}) cannot be tree 0",
                        tree.label
                    ),
                ));
            }
            if !seen_trees.insert(tree.tree) {
                return Err(defect(
                    path,
                    format!(
                        "trees[{index}] ({}): duplicate tree number {}",
                        tree.label, tree.tree
                    ),
                ));
            }
            if tree.entries.len() != tree.entry_count as usize {
                return Err(defect(
                    path,
                    format!(
                        "{}: entry_count is {} but it holds {} entries",
                        tree.label,
                        tree.entry_count,
                        tree.entries.len()
                    ),
                ));
            }
            let entries = Some(u32::try_from(tree.entries.len()).unwrap_or(u32::MAX));
            for (position, entry) in tree.entries.iter().enumerate() {
                let expected = u16::try_from(position).map_err(|_| {
                    defect(
                        path,
                        format!(
                            "{}: entries[{position}] is past the last id a word holds ({})",
                            tree.label,
                            u16::MAX
                        ),
                    )
                })?;
                if entry.id != expected {
                    return Err(defect(
                        path,
                        format!(
                            "{}: entry ids count $FF bytes from the tree's start, so they are \
                             dense: entries[{position}] must be id {expected}, not {}",
                            tree.label, entry.id
                        ),
                    ));
                }
                let label = format!("{} entry {}", tree.label, entry.id);
                self.validate_entry(path, &label, entries, entry)?;
            }
        }

        if let Some(system) = &self.trees.system_messages {
            for (slot, entry) in system.messages.iter().enumerate() {
                let label = format!("system_messages.messages[{slot}]");
                self.validate_entry(path, &label, None, entry)?;
            }
            if let Some(entry) = &system.cannot_get_off {
                self.validate_entry(path, "system_messages.cannot_get_off", None, entry)?;
            }
        }
        Ok(())
    }

    /// One entry's segments and pages. `entries` is the size of the tree its
    /// jumps land in; `None` for a message outside every tree, which may not
    /// jump at all.
    fn validate_entry(
        &self,
        path: &Path,
        label: &str,
        entries: Option<u32>,
        entry: &DialogueEntry,
    ) -> Result<(), DataError> {
        let where_ = |what: &str| format!("{label}: {what}");

        for (index, segment) in entry.segments.iter().enumerate() {
            match segment {
                Segment::Text(text) => {
                    for ch in text.chars() {
                        if !self.font.by_char.contains_key(&ch) {
                            return Err(defect(
                                path,
                                where_(&format!(
                                    "segments[{index}] uses {ch:?} (U+{:04X}), which the dialogue \
                                     font has no glyph for",
                                    u32::from(ch)
                                )),
                            ));
                        }
                    }
                }
                Segment::Control(ctrl) => {
                    if ctrl.code() != ctrl.expected_code() {
                        return Err(defect(
                            path,
                            where_(&format!(
                                "segments[{index}] is {} but carries code {:#04X}; \
                                 TextCtrlCodesJmpTbl reaches it from {:#04X}",
                                ctrl.name(),
                                ctrl.code(),
                                ctrl.expected_code()
                            )),
                        ));
                    }
                    match ctrl {
                        Ctrl::Portrait { id, .. } => {
                            if *id != PORTRAIT_HIDE && self.portrait(*id).is_none() {
                                return Err(defect(
                                    path,
                                    where_(&format!(
                                        "segments[{index}] shows portrait {id}, which \
                                         DialoguePortraitArtPtrs does not have"
                                    )),
                                ));
                            }
                        }
                        Ctrl::FlagCheck { then_entry, .. } => {
                            check_entry_ref(
                                path,
                                &where_,
                                *then_entry,
                                entries,
                                index,
                                "then_entry",
                            )?;
                        }
                        Ctrl::YesNo {
                            yes_entry,
                            no_entry,
                            ..
                        } => {
                            check_entry_ref(
                                path,
                                &where_,
                                *yes_entry,
                                entries,
                                index,
                                "yes_entry",
                            )?;
                            check_entry_ref(path, &where_, *no_entry, entries, index, "no_entry")?;
                        }
                        _ => {}
                    }
                }
            }
        }

        for (index, page) in entry.pages.iter().enumerate() {
            if page.lines.len() > LINES_PER_WINDOW {
                return Err(defect(
                    path,
                    where_(&format!(
                        "pages[{index}] has {} lines; the window holds {LINES_PER_WINDOW}",
                        page.lines.len()
                    )),
                ));
            }
            for (line, text) in page.lines.iter().enumerate() {
                if text.chars().count() > CHARS_PER_LINE {
                    return Err(defect(
                        path,
                        where_(&format!(
                            "pages[{index}] line {line} is {} characters; the window holds \
                             {CHARS_PER_LINE}",
                            text.chars().count()
                        )),
                    ));
                }
                for ch in text.chars() {
                    if !self.font.by_char.contains_key(&ch) {
                        return Err(defect(
                            path,
                            where_(&format!(
                                "pages[{index}] line {line} uses {ch:?} (U+{:04X}), which the \
                                 dialogue font has no glyph for",
                                u32::from(ch)
                            )),
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    /// Every portrait the table names has its PNG on disk. The renderer loads
    /// them by the path the pack declares, so a missing file is a load-time
    /// defect, not a blank window three hours into a playthrough.
    fn validate_portrait_files(
        &self,
        overlay: &crate::mods::PackOverlay,
        path: &Path,
    ) -> Result<(), DataError> {
        if self.portraits.portraits.len() != self.portraits.count as usize {
            return Err(defect(
                path,
                format!(
                    "count is {} but the file lists {} portraits",
                    self.portraits.count,
                    self.portraits.portraits.len()
                ),
            ));
        }
        let mut ids = BTreeSet::new();
        for portrait in &self.portraits.portraits {
            if !ids.insert(portrait.id) {
                return Err(defect(
                    path,
                    format!(
                        "portrait id {} is listed twice ({}); $F4 resolves a portrait by id",
                        portrait.id, portrait.symbol
                    ),
                ));
            }
            if portrait.id == PORTRAIT_HIDE {
                return Err(defect(
                    path,
                    format!(
                        "{} is portrait 0, which is the table's null entry -- $F4 id 0 hides \
                         the window",
                        portrait.symbol
                    ),
                ));
            }
            if !overlay.is_file(&portrait.png) {
                return Err(defect(
                    path,
                    format!(
                        "portrait {} ({}) declares {} which is not in the pack",
                        portrait.id, portrait.symbol, portrait.png
                    ),
                ));
            }
        }
        Ok(())
    }
}

fn check_entry_ref(
    path: &Path,
    where_: &dyn Fn(&str) -> String,
    target: u16,
    entries: Option<u32>,
    index: usize,
    field: &str,
) -> Result<(), DataError> {
    match entries {
        Some(entries) if u32::from(target) < entries => Ok(()),
        Some(entries) => Err(defect(
            path,
            where_(&format!(
                "segments[{index}] {field} is {target} but the tree has {entries} entries"
            )),
        )),
        None => Err(defect(
            path,
            where_(&format!(
                "segments[{index}] {field} is {target}, but a system message belongs to no \
                 tree it could jump in"
            )),
        )),
    }
}
// ---------------------------------------------------------------------------
// Plumbing
// ---------------------------------------------------------------------------

/// A dialogue defect, reported against the file that holds it: the message
/// reads `dialogue pack <file>: <tree> entry <id>: <what>`.
fn defect(path: &Path, message: impl fmt::Display) -> DataError {
    DataError::Dialogue {
        path: path.to_path_buf(),
        message: message.to_string(),
    }
}
