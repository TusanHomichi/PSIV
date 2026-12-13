//! The art every native window is cut from, made drawable: the dialogue
//! pack's window strip (`DialogueSet::window`) cut once into its nine frame
//! roles as a Godot texture, and the quad a window draws them as.
//!
//! The camp, shop, job board, destination, world map, dialogue, choice,
//! scene and title windows and the battle plane all draw `Window_Draw`'s
//! frame. The roles, their flips and [`nine_slice`], the one order its cells
//! are laid in, are the engine-free renderer's (`psiv_frame::window`); this
//! module uploads them.

use godot::classes::image::Format;
use godot::classes::{Image, ImageTexture, Node2D};
use godot::prelude::*;

use psiv_data::{DialogueSet, Role};
pub(crate) use psiv_frame::window::nine_slice;
use psiv_frame::window::{pack_window_atlas, role_specs, strip_cell};

/// Shared field-window z-index: above field actors and sprites, below screen transitions.
pub(crate) const OVERLAY_Z_INDEX: i32 = 1000;

/// Configures an overlay window node's z-layer and initial hidden state.
pub(crate) fn init_overlay_node(node: &mut Node2D) {
    node.set_z_index(OVERLAY_Z_INDEX);
    node.set_z_as_relative(false);
    node.set_visible(false);
}

/// Draws a sequence of prebuilt window or font region quads onto `node`.
pub(crate) fn draw_quads<'a>(node: &mut Node2D, quads: impl IntoIterator<Item = &'a Quad>) {
    for quad in quads {
        node.draw_texture_rect_region(&quad.texture, quad.dest, quad.src);
    }
}

/// One blit: a texture, where it goes, and which part of it to use.
pub(crate) struct Quad {
    pub(crate) texture: Gd<ImageTexture>,
    pub(crate) dest: Rect2,
    pub(crate) src: Rect2,
}

impl Quad {
    /// Whether `other` draws the same region of the same texture to the
    /// same place.
    pub(crate) fn same(&self, other: &Quad) -> bool {
        self.texture.instance_id_unchecked() == other.texture.instance_id_unchecked()
            && self.dest == other.dest
            && self.src == other.src
    }
}

/// The nine frame roles packed side-by-side into a single atlas texture
/// (`72×8` for retail's nine `8×8` tiles) with each plane word's H/V flips
/// baked in, so an entire window draws from one texture bind via
/// `draw_texture_rect_region`.
pub(crate) struct WindowTiles {
    atlas: Gd<ImageTexture>,
    regions: [Rect2; 9],
}

impl WindowTiles {
    /// Cuts `set`'s window roles from `strip`, its window PNG as loaded (the
    /// battle plane hands its remapped copy), and packs all nine pre-flipped
    /// variants into a single atlas texture.
    pub(crate) fn cut(strip: &Gd<Image>, set: &DialogueSet) -> Option<WindowTiles> {
        let specs = role_specs(set)?;
        let strip_width = u32::try_from(strip.get_width()).ok()?;
        let strip_height = u32::try_from(strip.get_height()).ok()?;
        let data = if strip.get_format() == Format::RGBA8 {
            strip.get_data()
        } else {
            let mut converted = strip.duplicate_resource();
            converted.convert(Format::RGBA8);
            converted.get_data()
        };
        let packed = pack_window_atlas(data.as_slice(), strip_width, strip_height, &specs)?;
        let atlas_image = Image::create_from_data(
            packed.width as i32,
            packed.height as i32,
            false,
            Format::RGBA8,
            &PackedByteArray::from(packed.pixels.as_slice()),
        )?;
        let atlas = ImageTexture::create_from_image(&atlas_image)?;
        let regions = packed.regions.map(|(x, y, w, h)| {
            Rect2::new(
                Vector2::new(x as f32, y as f32),
                Vector2::new(w as f32, h as f32),
            )
        });
        Some(WindowTiles { atlas, regions })
    }

    /// The single packed atlas texture containing all nine pre-flipped roles.
    pub(crate) fn atlas(&self) -> &Gd<ImageTexture> {
        &self.atlas
    }

    /// The source rectangle of `role` within [`Self::atlas`].
    pub(crate) fn region(&self, role: Role) -> Rect2 {
        self.regions[role as usize]
    }

    /// Builds a [`Quad`] drawing `role` from the packed atlas onto `dest`.
    pub(crate) fn quad(&self, role: Role, dest: Rect2) -> Quad {
        Quad {
            texture: self.atlas.clone(),
            dest,
            src: self.region(role),
        }
    }
}

/// The window strip's 8x8 cell for plane word `pattern`, with the word's
/// flip bits (`$0800` H, `$1000` V) applied.
pub(crate) fn cut_word(
    strip: &Gd<Image>,
    pattern: u16,
    flip_h: bool,
    flip_v: bool,
) -> Option<Gd<ImageTexture>> {
    let (x, y, width, height) = strip_cell(pattern)?;
    let region = Rect2i::new(Vector2i::new(x, y), Vector2i::new(width, height));
    let mut cell = strip.get_region(region)?;
    if flip_h {
        cell.flip_x();
    }
    if flip_v {
        cell.flip_y();
    }
    ImageTexture::create_from_image(&cell)
}

/// Convert an unscaled frame or atlas rectangle into Godot coordinates.
pub(crate) fn frame_rect(r: psiv_frame::Rect) -> Rect2 {
    Rect2::new(
        Vector2::new(r.x as f32, r.y as f32),
        Vector2::new(r.width as f32, r.height as f32),
    )
}
