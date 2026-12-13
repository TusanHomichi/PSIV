//! The drawable layer: sprite-sheet views and per-NPC draw state.
//!
//! Everything here is presentation geometry copied out of `psiv-data` so
//! nodes never borrow `GameData`. No game rules: which frame a sequence
//! shows and where a frame lands are `psiv_frame::sprites`', shared with the
//! software field layer.

use std::borrow::Cow;
use std::cell::RefCell;

use godot::classes::{ImageTexture, Sprite2D};
use godot::prelude::*;

use psiv_core::Cell;
use psiv_data::Sheet;
use psiv_data::color::IndexLayout;
use psiv_frame::sprites::{
    SpriteSequences, frame_top_left, mapping_frame, npc_pixel_position, sequence_frame,
    sheet_sequences,
};

use crate::cram_art::{CramState, IndexedArt};
use crate::pack_assets::PackAssets;

/// One drawn NPC: its sprite node plus what the per-frame pass needs to
/// place and animate it. `base` is the pack's pixel anchor (authoritative —
/// 85 retail objects sit on half-cells). An object a routine moves is drawn
/// from its live state instead
/// ([`motion_pixel_position`](psiv_frame::sprites::motion_pixel_position)).
pub(crate) struct NpcNode {
    pub(crate) node: StripNode,
    pub(crate) sheet: String,
    pub(crate) idle: Cow<'static, str>,
    pub(crate) index: usize,
    pub(crate) base: (i32, i32),
}

/// Tape-22's top-center SAT entry is object 0, tile `0x287`, on palette
/// line 3: the sheet the map record already names for it.
pub(crate) const CAMP_RECEIPT_SHEET: &str = "NPCType2_cb8a59c5";

/// Tape-22's frozen camp receipt retains the type-2 NPC's walk-down frame 1
/// even though its movement is suspended. Keep that exact presentation seam
/// scoped to the deterministic debug fixture; normal field animation stays
/// data-driven. The runtime keeps no such phase, so the software field layer
/// withholds the object instead (`psiv_frame::field`).
pub(crate) fn camp_receipt_frame(index: usize, sheet: &str) -> Option<i32> {
    (crate::boot::debug_camp_fixture() && index == 0 && sheet == CAMP_RECEIPT_SHEET).then_some(1)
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
        Some(SpriteStrip::new(
            texture,
            indexed,
            (sheet.frame_width as i32, sheet.frame_height as i32),
            (sheet.origin_x, sheet.origin_y),
            sheet_sequences(sheet),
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

    /// Where the node goes for an entity occupying `cell`, `offset` pixels
    /// along: its anchor is one cell above that cell (the standing-cell
    /// shift, [`npc_pixel_position`]).
    pub(crate) fn draw_pos(&self, cell: Cell, offset: (i32, i32)) -> Vector2 {
        self.node_position(npc_pixel_position(cell, offset))
    }

    /// Where the node goes for an object anchored at `anchor` in map pixels:
    /// the frame's top-left ([`frame_top_left`]), moved down to the feet
    /// line, since [`SpriteStrip::apply`] draws the frame above the node's
    /// origin so y-sort orders characters the way the hardware did.
    pub(crate) fn node_position(&self, anchor: (i32, i32)) -> Vector2 {
        let (x, y) = frame_top_left((self.origin_x, self.origin_y), anchor);
        Vector2::new(x as f32, (y + self.frame_height) as f32)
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
