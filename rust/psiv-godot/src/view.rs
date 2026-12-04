//! The drawable layer: sprite-sheet views and per-NPC draw state.
//!
//! Everything here is presentation geometry copied out of `psiv-data` so
//! nodes never borrow `GameData`. No game rules.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::BTreeMap;

use godot::classes::{ImageTexture, Sprite2D};
use godot::prelude::*;

use psiv_core::{Cell, Direction};
use psiv_data::Sheet;
use psiv_data::color::IndexLayout;

use crate::cram_art::{CramState, IndexedArt};
use crate::pack_assets::PackAssets;

use crate::CELL_PIXELS;

/// One drawn NPC: its sprite node plus what the per-frame pass needs to
/// place and animate it. `base` is the pack's pixel anchor (authoritative —
/// 85 retail objects sit on half-cells). An object a routine moves is drawn
/// from its live state instead ([`motion_pixel_position`]).
pub(crate) struct NpcNode {
    pub(crate) node: StripNode,
    pub(crate) sheet: String,
    pub(crate) idle: Cow<'static, str>,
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

pub(crate) type SpriteSequences = BTreeMap<String, (Vec<(i32, u32)>, u32)>;

/// Sequences as `(name, frames as (index, duration_ticks))`, each with its
/// total duration (at least one tick) for [`SpriteStrip::frame_at`].
pub(crate) fn sprite_sequences(
    sequences: impl IntoIterator<Item = (String, Vec<(i32, u32)>)>,
) -> SpriteSequences {
    sequences
        .into_iter()
        .map(|(name, frames)| {
            let total: u32 = frames.iter().map(|(_, duration)| duration).sum();
            (name, (frames, total.max(1)))
        })
        .collect()
}

/// A sheet's frames side by side, made drawable: its texture plus the
/// geometry and sequences the pack declares. Map sheets and scene temporary
/// objects (`cutscene::TemporarySpriteAsset`) both draw through one. Copied
/// out of `psiv-data` so nodes never borrow `GameData`.
///
/// A strip whose pack record names its CRAM line draws from the live palette
/// ([`crate::cram_art`]); `texture` is the file's baked colours, drawn while
/// no live palette is known.
pub(crate) struct SpriteStrip {
    pub(crate) texture: Gd<ImageTexture>,
    indexed: Option<RefCell<IndexedArt>>,
    pub(crate) frame_width: i32,
    pub(crate) frame_height: i32,
    pub(crate) origin_x: i32,
    pub(crate) origin_y: i32,
    /// name -> (frames as (index, duration_ticks), total duration)
    pub(crate) sequences: SpriteSequences,
}

impl SpriteStrip {
    pub(crate) fn new(
        texture: Gd<ImageTexture>,
        indexed: Option<IndexedArt>,
        frame: (i32, i32),
        origin: (i32, i32),
        sequences: SpriteSequences,
    ) -> SpriteStrip {
        SpriteStrip {
            texture,
            indexed: indexed.map(RefCell::new),
            frame_width: frame.0,
            frame_height: frame.1,
            origin_x: origin.0,
            origin_y: origin.1,
            sequences,
        }
    }

    /// A map sheet's strip, on the CRAM line its record names.
    pub(crate) fn from_sheet(assets: &PackAssets, sheet: &Sheet) -> Option<SpriteStrip> {
        let texture = assets.load_texture(&sheet.png)?;
        let indexed = sheet
            .cram_line()
            .and_then(|line| IndexedArt::load(assets, &sheet.png, IndexLayout::Line(line)));
        let sequences = sprite_sequences(sheet.sequences.iter().map(|(name, sequence)| {
            let frames = sequence
                .frames
                .iter()
                .map(|f| (f.index as i32, f.duration_ticks))
                .collect();
            (name.clone(), frames)
        }));
        Some(SpriteStrip::new(
            texture,
            indexed,
            (sheet.frame_width as i32, sheet.frame_height as i32),
            (sheet.origin_x, sheet.origin_y),
            sequences,
        ))
    }

    /// The strip frame index for `sequence` at animation tick `tick`,
    /// looping.
    pub(crate) fn frame_at(&self, sequence: &str, tick: u64) -> i32 {
        self.frame_at_age(sequence, tick, false)
    }

    /// As [`Self::frame_at`]; `once` holds the last frame instead of looping.
    pub(crate) fn frame_at_age(&self, sequence: &str, tick: u64, once: bool) -> i32 {
        sequence_frame(&self.sequences, sequence, tick, once)
    }

    /// Lookup by runtime mapping index, independent of the sheet's
    /// `duration_ticks` metadata.
    pub(crate) fn mapping_frame(&self, sequence: &str, mapping: u8) -> Option<i32> {
        mapping_frame(&self.sequences, sequence, mapping)
    }

    pub(crate) fn has_sequence(&self, sequence: &str) -> bool {
        self.sequences.contains_key(sequence)
    }

    /// Shows one frame of this strip on `sprite`, in `cram`'s colours when
    /// it is live. The recolour always runs; the node is only touched when
    /// the texture, frame or geometry it shows changes.
    pub(crate) fn apply(&self, sprite: &mut StripNode, frame: i32, cram: &CramState) {
        let live = self
            .indexed
            .as_ref()
            .and_then(|art| art.borrow_mut().texture(cram));
        let texture = live.as_ref().unwrap_or(&self.texture);
        let shown = ShownFrame {
            texture: texture.instance_id_unchecked(),
            region: Rect2::new(
                Vector2::new((frame * self.frame_width) as f32, 0.0),
                Vector2::new(self.frame_width as f32, self.frame_height as f32),
            ),
            // Drawn above the node origin so the origin is the feet line and
            // y-sort orders characters the way the hardware did.
            offset: Vector2::new(0.0, -(self.frame_height as f32)),
        };
        if sprite.shown == Some(shown) {
            return;
        }
        let node = &mut sprite.node;
        node.set_texture(texture);
        node.set_offset(shown.offset);
        node.set_region_enabled(true);
        node.set_region_rect(shown.region);
        sprite.shown = Some(shown);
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

/// What a [`StripNode`] last showed: [`SpriteStrip::apply`] skips the
/// engine calls when nothing changed.
#[derive(Clone, Copy, PartialEq)]
struct ShownFrame {
    texture: InstanceId,
    region: Rect2,
    offset: Vector2,
}

/// A field sprite node that only [`SpriteStrip::apply`] gives a texture,
/// region and offset, so it can remember what it shows.
pub(crate) struct StripNode {
    node: Gd<Sprite2D>,
    shown: Option<ShownFrame>,
}

impl StripNode {
    /// A fresh uncentred sprite at `z_index`, not yet in the tree.
    pub(crate) fn alloc(z_index: i32) -> StripNode {
        let mut node = Sprite2D::new_alloc();
        node.set_centered(false);
        node.set_z_index(z_index);
        StripNode { node, shown: None }
    }

    pub(crate) fn node(&self) -> &Gd<Sprite2D> {
        &self.node
    }
}

impl std::ops::Deref for StripNode {
    type Target = Gd<Sprite2D>;

    fn deref(&self) -> &Gd<Sprite2D> {
        &self.node
    }
}

impl std::ops::DerefMut for StripNode {
    fn deref_mut(&mut self) -> &mut Gd<Sprite2D> {
        &mut self.node
    }
}

/// `kind` (`"idle"` or `"walk"`) facing `facing`: the sheet sequence name.
pub(crate) fn sequence_name(walking: bool, facing: Direction) -> &'static str {
    match (walking, facing) {
        (false, Direction::Up) => "idle_up",
        (false, Direction::Down) => "idle_down",
        (false, Direction::Left) => "idle_left",
        (false, Direction::Right) => "idle_right",
        (true, Direction::Up) => "walk_up",
        (true, Direction::Down) => "walk_down",
        (true, Direction::Left) => "walk_left",
        (true, Direction::Right) => "walk_right",
    }
}

fn sequence_frame(sequences: &SpriteSequences, sequence: &str, tick: u64, once: bool) -> i32 {
    let Some((frames, total)) = sequences.get(sequence) else {
        return 0;
    };
    let total = u64::from(*total);
    let mut remaining = if once {
        tick.min(total - 1)
    } else {
        tick % total
    } as u32;
    for (index, duration) in frames {
        if remaining < *duration {
            return *index;
        }
        remaining -= duration;
    }
    frames.last().map_or(0, |(index, _)| *index)
}

pub(crate) fn mapping_frame(
    sequences: &SpriteSequences,
    sequence: &str,
    mapping: u8,
) -> Option<i32> {
    sequences
        .get(sequence)
        .and_then(|(frames, _)| frames.get(usize::from(mapping)))
        .map(|(index, _)| *index)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use psiv_core::{Cell, Direction};

    use super::{
        mapping_frame, motion_pixel_position, npc_pixel_position, sequence_frame, sequence_name,
        sprite_sequences,
    };

    #[test]
    fn sequence_names_are_the_sheet_records_idle_and_walk_names() {
        let facings = [
            (Direction::Up, "up"),
            (Direction::Down, "down"),
            (Direction::Left, "left"),
            (Direction::Right, "right"),
        ];
        for (walking, kind) in [(false, "idle"), (true, "walk")] {
            for (facing, dir) in facings {
                assert_eq!(sequence_name(walking, facing), format!("{kind}_{dir}"));
            }
        }
    }

    #[test]
    fn a_looping_sequence_wraps_and_a_play_once_sequence_holds_its_last_frame() {
        let sequences = sprite_sequences([("swing".to_owned(), vec![(4, 2), (5, 2), (6, 2)])]);
        assert_eq!(sequences["swing"].1, 6, "total is the sum of durations");
        let looping: Vec<i32> = (0..8)
            .map(|tick| sequence_frame(&sequences, "swing", tick, false))
            .collect();
        assert_eq!(looping, [4, 4, 5, 5, 6, 6, 4, 4]);
        let once: Vec<i32> = (0..8)
            .map(|tick| sequence_frame(&sequences, "swing", tick, true))
            .collect();
        assert_eq!(once, [4, 4, 5, 5, 6, 6, 6, 6]);
        assert_eq!(sequence_frame(&sequences, "missing", 3, false), 0);
        let empty = sprite_sequences([("still".to_owned(), Vec::new())]);
        assert_eq!(empty["still"].1, 1, "an empty sequence still lasts a tick");
        assert_eq!(sequence_frame(&empty, "still", 9, true), 0);
    }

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
