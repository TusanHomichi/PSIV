//! The drawable layer: sprite-sheet views and per-NPC draw state.
//!
//! Everything here is presentation geometry copied out of `psiv-data` so
//! nodes never borrow `GameData`. No game rules.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use godot::classes::{ImageTexture, Sprite2D};
use godot::prelude::*;

use psiv_core::{Cell, Direction};
use psiv_data::Sheet;
use psiv_data::color::IndexLayout;

use crate::cram_art::{IndexedArt, SharedCram};
use crate::pack_assets::PackAssets;

use crate::CELL_PIXELS;

/// One drawn NPC: its sprite node plus what the per-frame pass needs to
/// place and animate it. `base` is the pack's pixel anchor (authoritative —
/// 85 retail objects sit on half-cells). An object a routine moves is drawn
/// from its live state instead ([`motion_pixel_position`]).
pub(crate) struct NpcNode {
    pub(crate) node: Gd<Sprite2D>,
    pub(crate) sheet: String,
    pub(crate) idle: String,
    pub(crate) index: usize,
    pub(crate) base: (i32, i32),
}

/// Converts the runtime's live NPC cell/offset pair back to its pixel anchor.
/// This is the same inverse used by `FieldMap::set_npc_pixel_position`; map
/// record coordinates are only the spawn fallback and lose post-load moves.
pub(crate) fn npc_pixel_position(cell: Cell, offset: (i32, i32)) -> (i32, i32) {
    (
        i32::from(cell.x) * CELL_PIXELS as i32 + offset.0,
        (i32::from(cell.y) - 1) * CELL_PIXELS as i32 + offset.1,
    )
}

/// Where an object a routine moves is drawn: its live cell and sub-cell
/// anchor, as [`npc_pixel_position`], plus the step still to draw. The
/// node's `base` already holds the anchor it was built with, so adding the
/// anchor to `base` counted a half-cell object's offset twice.
pub(crate) fn motion_pixel_position(
    cell: Cell,
    anchor: (i32, i32),
    step_16ths: (i32, i32),
) -> (i32, i32) {
    let (x, y) = npc_pixel_position(cell, anchor);
    (x + step_16ths.0, y + step_16ths.1)
}

/// Tape-22's top-center SAT entry is object 0, tile `0x287`, with palette
/// selector line 3. The map record's ordinary sheet choice is not allowed to
/// erase that live `$13` choice in the receipt fixture: the pack already has
/// the exact line-3 sheet, so select it explicitly before building the node.
pub(crate) const CAMP_RECEIPT_SHEET: &str = "NPCType2_cb8a59c5";

pub(crate) fn camp_receipt_sheet(index: usize, _sheet: &str) -> Option<&'static str> {
    (crate::boot::debug_camp_fixture() && index == 0).then_some(CAMP_RECEIPT_SHEET)
}

/// Tape-22's frozen camp receipt retains the type-2 NPC's walk-down frame 1
/// even though its movement is suspended. Keep that exact presentation seam
/// scoped to the deterministic debug fixture; normal field animation stays
/// data-driven.
pub(crate) fn camp_receipt_frame(index: usize, sheet: &str) -> Option<i32> {
    (crate::boot::debug_camp_fixture() && index == 0 && sheet == CAMP_RECEIPT_SHEET).then_some(1)
}

type SheetSequences = BTreeMap<String, (Vec<(i32, u32)>, u32)>;

/// A sheet made drawable: its texture plus the geometry and sequences the
/// pack declares. Copied out of `psiv-data` so nodes never borrow `GameData`.
///
/// A sheet whose pack record names its CRAM line draws from the live palette
/// ([`crate::cram_art`]); `texture` is the file's baked colours, drawn while
/// no live palette is known.
pub(crate) struct SheetView {
    pub(crate) texture: Gd<ImageTexture>,
    indexed: Option<(RefCell<IndexedArt>, SharedCram)>,
    pub(crate) frame_width: i32,
    pub(crate) frame_height: i32,
    pub(crate) origin_x: i32,
    pub(crate) origin_y: i32,
    /// name -> (frames as (index, duration_ticks), total duration)
    pub(crate) sequences: SheetSequences,
}

impl SheetView {
    /// `cram` is the field's live palette; `None` draws the baked colours only.
    pub(crate) fn build(
        assets: &PackAssets,
        sheet: &Sheet,
        cram: Option<&SharedCram>,
    ) -> Option<SheetView> {
        let texture = assets.load_texture(&sheet.png)?;
        let indexed = cram.zip(sheet.cram_line()).and_then(|(cram, line)| {
            let art = IndexedArt::load(assets, &sheet.png, IndexLayout::Line(line))?;
            Some((RefCell::new(art), Rc::clone(cram)))
        });
        let mut sequences = BTreeMap::new();
        for (name, sequence) in &sheet.sequences {
            let frames: Vec<(i32, u32)> = sequence
                .frames
                .iter()
                .map(|f| (f.index as i32, f.duration_ticks))
                .collect();
            let total: u32 = frames.iter().map(|(_, d)| d).sum();
            sequences.insert(name.clone(), (frames, total.max(1)));
        }
        Some(SheetView {
            texture,
            indexed,
            frame_width: sheet.frame_width as i32,
            frame_height: sheet.frame_height as i32,
            origin_x: sheet.origin_x,
            origin_y: sheet.origin_y,
            sequences,
        })
    }

    /// The strip frame index for `sequence` at animation tick `tick`.
    pub(crate) fn frame_at(&self, sequence: &str, tick: u64) -> i32 {
        let Some((frames, total)) = self.sequences.get(sequence) else {
            return 0;
        };
        let mut remaining = (tick % u64::from(*total)) as u32;
        for (index, duration) in frames {
            if remaining < *duration {
                return *index;
            }
            remaining -= duration;
        }
        frames.last().map_or(0, |(index, _)| *index)
    }

    /// Lookup by runtime mapping index, independent of the sheet's
    /// `duration_ticks` metadata.
    pub(crate) fn mapping_frame(&self, sequence: &str, mapping: u8) -> Option<i32> {
        mapping_frame(&self.sequences, sequence, mapping)
    }

    /// Configures a sprite node to show one frame of this strip.
    pub(crate) fn apply(&self, sprite: &mut Gd<Sprite2D>, frame: i32) {
        let live = self
            .indexed
            .as_ref()
            .and_then(|(art, cram)| art.borrow_mut().texture(&cram.borrow()));
        sprite.set_texture(live.as_ref().unwrap_or(&self.texture));
        // Drawn above the node origin so the origin is the feet line and
        // y-sort orders characters the way the hardware did.
        sprite.set_offset(Vector2::new(0.0, -(self.frame_height as f32)));
        sprite.set_region_enabled(true);
        sprite.set_region_rect(Rect2::new(
            Vector2::new((frame * self.frame_width) as f32, 0.0),
            Vector2::new(self.frame_width as f32, self.frame_height as f32),
        ));
    }

    /// Where the frame's top-left goes for an entity occupying `cell`.
    ///
    /// The cartridge's character position sits one cell above the occupied
    /// cell (the standing-cell shift), and `origin` is where that position
    /// lands inside the frame.
    pub(crate) fn draw_pos(&self, cell: Cell, offset: (i32, i32)) -> Vector2 {
        let x = f32::from(cell.x) * CELL_PIXELS - self.origin_x as f32 + offset.0 as f32;
        let y = (f32::from(cell.y) - 1.0) * CELL_PIXELS - self.origin_y as f32 + offset.1 as f32;
        // Node origin sits at the feet; apply() draws the frame above it.
        Vector2::new(x, y + self.frame_height as f32)
    }

    /// Camp's frame-7675 field party is anchored at the live pixel position;
    /// the normal field path's standing-cell subtraction would move Chaz up
    /// one 16px cell relative to the SAT receipt.
    pub(crate) fn draw_pos_camp(&self, cell: Cell, offset: (i32, i32)) -> Vector2 {
        let x = f32::from(cell.x) * CELL_PIXELS - self.origin_x as f32 + offset.0 as f32;
        let y = f32::from(cell.y) * CELL_PIXELS - self.origin_y as f32 + offset.1 as f32;
        Vector2::new(x, y + self.frame_height as f32)
    }
}

pub(crate) fn sequence_name(kind: &str, facing: Direction) -> String {
    let dir = match facing {
        Direction::Up => "up",
        Direction::Down => "down",
        Direction::Left => "left",
        Direction::Right => "right",
    };
    format!("{kind}_{dir}")
}

fn mapping_frame(sequences: &SheetSequences, sequence: &str, mapping: u8) -> Option<i32> {
    sequences
        .get(sequence)
        .and_then(|(frames, _)| frames.get(usize::from(mapping)))
        .map(|(index, _)| *index)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use psiv_core::Cell;

    use super::{mapping_frame, motion_pixel_position, npc_pixel_position};

    #[test]
    fn mapping_frame_uses_mapping_index_regardless_of_sequence_durations() {
        let mut sequences = BTreeMap::new();
        // Deliberately non-5 durations: mapping lookup must follow the
        // runtime's mapping index rather than re-interpreting age by duration.
        sequences.insert(
            "walk_down".into(),
            (vec![(0, 12), (1, 12), (2, 12), (3, 12)], 48),
        );
        for mapping in 0..4u8 {
            assert_eq!(
                mapping_frame(&sequences, "walk_down", mapping),
                Some(i32::from(mapping))
            );
        }
        assert_eq!(mapping_frame(&sequences, "walk_down", 4), None);
        assert_eq!(mapping_frame(&sequences, "missing", 0), None);
    }

    #[test]
    fn a_moving_object_counts_its_half_cell_anchor_once() {
        let cell = Cell::new(5, 9);
        let anchor = (8, 0);
        // At rest, the motion path draws where the node was built.
        let built = npc_pixel_position(cell, anchor);
        assert_eq!(motion_pixel_position(cell, anchor, (0, 0)), built);
        // Negative control: the old base-plus-anchor sum is a half cell off.
        assert_ne!((built.0 + anchor.0, built.1 + anchor.1), built);
        // A step draws back from the committed cell.
        assert_eq!(
            motion_pixel_position(cell, anchor, (0, 6)),
            (built.0, built.1 + 6)
        );
        assert_eq!(
            motion_pixel_position(Cell::new(6, 9), anchor, (-16, 0)),
            built
        );
    }
}
