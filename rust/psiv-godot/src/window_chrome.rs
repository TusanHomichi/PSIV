//! The art every native window is cut from: the dialogue pack's window
//! strip (`DialogueSet::window`), cut once into its nine frame roles and its
//! plane words, and the quad a window draws them as.
//!
//! The camp, shop, job board, destination, world map, dialogue, choice,
//! scene and title windows and the battle plane all draw `Window_Draw`'s
//! frame: [`WindowTiles`] cuts its nine roles with each plane word's flips
//! baked in, and [`nine_slice`] is the one order its cells are laid in.

use godot::classes::image::Format;
use godot::classes::{Image, ImageTexture, Node2D};
use godot::prelude::*;

use psiv_data::{DialogueSet, Role};

/// The window strip's first cell is VRAM pattern `$680`.
const WINDOW_BASE_TILE: u16 = 0x680;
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

/// The roles in their discriminant order: [`WindowTiles`]' index.
const ROLES: [Role; 9] = [
    Role::CornerTopLeft,
    Role::CornerTopRight,
    Role::CornerBottomLeft,
    Role::CornerBottomRight,
    Role::EdgeTop,
    Role::EdgeBottom,
    Role::EdgeLeft,
    Role::EdgeRight,
    Role::Fill,
];

/// Pure-Rust specification of one window role's crop and flip flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TileSpec {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    flip_h: bool,
    flip_v: bool,
}

/// Pure-Rust packed RGBA8 atlas (`72×8` for retail's nine `8×8` roles) and
/// each role's `(x, y, width, height)` source rectangle inside it.
#[derive(Debug, PartialEq)]
struct PackedAtlas {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    regions: [(f32, f32, f32, f32); 9],
}

/// Packs the nine pre-flipped role tiles side-by-side into a single RGBA8
/// atlas buffer. Independent of Godot so pixel coordinates and H/V flips are
/// verified in unit tests.
fn pack_window_atlas(
    strip_rgba: &[u8],
    strip_width: u32,
    strip_height: u32,
    specs: &[TileSpec; 9],
) -> Option<PackedAtlas> {
    let strip_bytes = usize::try_from(strip_width)
        .ok()?
        .checked_mul(usize::try_from(strip_height).ok()?)?
        .checked_mul(4)?;
    if strip_rgba.len() < strip_bytes {
        return None;
    }
    let mut atlas_width = 0u32;
    let mut atlas_height = 0u32;
    for spec in specs {
        if spec.x < 0 || spec.y < 0 || spec.width == 0 || spec.height == 0 {
            return None;
        }
        let x = u32::try_from(spec.x).ok()?;
        let y = u32::try_from(spec.y).ok()?;
        if x.checked_add(spec.width)? > strip_width || y.checked_add(spec.height)? > strip_height {
            return None;
        }
        atlas_width = atlas_width.checked_add(spec.width)?;
        atlas_height = atlas_height.max(spec.height);
    }
    let total_bytes = usize::try_from(atlas_width)
        .ok()?
        .checked_mul(usize::try_from(atlas_height).ok()?)?
        .checked_mul(4)?;
    let mut rgba = vec![0u8; total_bytes];
    let mut regions = [(0.0, 0.0, 0.0, 0.0); 9];
    let mut dst_x = 0u32;
    for (index, spec) in specs.iter().enumerate() {
        regions[index] = (dst_x as f32, 0.0, spec.width as f32, spec.height as f32);
        let base_x = spec.x as u32;
        let base_y = spec.y as u32;
        for row in 0..spec.height {
            let src_row = if spec.flip_v {
                spec.height - 1 - row
            } else {
                row
            };
            let sy = base_y + src_row;
            for col in 0..spec.width {
                let src_col = if spec.flip_h {
                    spec.width - 1 - col
                } else {
                    col
                };
                let sx = base_x + src_col;
                let src_idx = ((sy * strip_width + sx) * 4) as usize;
                let dst_idx = ((row * atlas_width + dst_x + col) * 4) as usize;
                rgba[dst_idx..dst_idx + 4].copy_from_slice(&strip_rgba[src_idx..src_idx + 4]);
            }
        }
        dst_x += spec.width;
    }
    Some(PackedAtlas {
        width: atlas_width,
        height: atlas_height,
        rgba,
        regions,
    })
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
        let specs: [TileSpec; 9] = ROLES
            .into_iter()
            .map(|role| {
                let tile = set.window.role(role)?;
                Some(TileSpec {
                    x: tile.x,
                    y: tile.y,
                    width: tile.width,
                    height: tile.height,
                    flip_h: tile.flip_h,
                    flip_v: tile.flip_v,
                })
            })
            .collect::<Option<Vec<_>>>()?
            .try_into()
            .ok()?;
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
            &PackedByteArray::from(packed.rgba.as_slice()),
        )?;
        let atlas = ImageTexture::create_from_image(&atlas_image)?;
        let regions = packed
            .regions
            .map(|(x, y, w, h)| Rect2::new(Vector2::new(x, y), Vector2::new(w, h)));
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

/// Every cell of a `cols` by `rows` frame and the role it draws, in the
/// order the windows lay them: the fill row by row, the top and bottom
/// edges column by column, the left and right edges row by row, then the
/// four corners.
pub(crate) fn nine_slice(cols: i32, rows: i32) -> impl Iterator<Item = (Role, i32, i32)> {
    let (right, bottom) = (cols - 1, rows - 1);
    let fill = (1..bottom).flat_map(move |y| (1..right).map(move |x| (Role::Fill, x, y)));
    let across =
        (1..right).flat_map(move |x| [(Role::EdgeTop, x, 0), (Role::EdgeBottom, x, bottom)]);
    let down = (1..bottom).flat_map(move |y| [(Role::EdgeLeft, 0, y), (Role::EdgeRight, right, y)]);
    let corners = [
        (Role::CornerTopLeft, 0, 0),
        (Role::CornerTopRight, right, 0),
        (Role::CornerBottomLeft, 0, bottom),
        (Role::CornerBottomRight, right, bottom),
    ];
    fill.chain(across).chain(down).chain(corners)
}

/// The window strip's 8x8 cell for plane word `pattern`, with the word's
/// flip bits (`$0800` H, `$1000` V) applied.
pub(crate) fn cut_word(
    strip: &Gd<Image>,
    pattern: u16,
    flip_h: bool,
    flip_v: bool,
) -> Option<Gd<ImageTexture>> {
    let index = i32::from(pattern.checked_sub(WINDOW_BASE_TILE)?);
    let region = Rect2i::new(Vector2i::new(index * 8, 0), Vector2i::new(8, 8));
    let mut cell = strip.get_region(region)?;
    if flip_h {
        cell.flip_x();
    }
    if flip_v {
        cell.flip_y();
    }
    ImageTexture::create_from_image(&cell)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use psiv_data::Role;

    use super::{ROLES, TileSpec, nine_slice, pack_window_atlas};

    #[test]
    fn packed_atlas_places_every_role_at_expected_region_with_flips() {
        // 32x8 strip with 4 distinct 8x8 source tiles; every pixel uniquely
        // encodes (tile_index, local_x, local_y, 255).
        let (strip_w, strip_h) = (32u32, 8u32);
        let mut strip = vec![0u8; (strip_w * strip_h * 4) as usize];
        for y in 0..strip_h {
            for x in 0..strip_w {
                let idx = ((y * strip_w + x) * 4) as usize;
                strip[idx] = (x / 8) as u8;
                strip[idx + 1] = (x % 8) as u8;
                strip[idx + 2] = y as u8;
                strip[idx + 3] = 255;
            }
        }
        let specs = [
            // CornerTopLeft: tile 1, unflipped
            TileSpec {
                x: 8,
                y: 0,
                width: 8,
                height: 8,
                flip_h: false,
                flip_v: false,
            },
            // CornerTopRight: tile 1, H-flipped
            TileSpec {
                x: 8,
                y: 0,
                width: 8,
                height: 8,
                flip_h: true,
                flip_v: false,
            },
            // CornerBottomLeft: tile 1, V-flipped
            TileSpec {
                x: 8,
                y: 0,
                width: 8,
                height: 8,
                flip_h: false,
                flip_v: true,
            },
            // CornerBottomRight: tile 1, H+V-flipped
            TileSpec {
                x: 8,
                y: 0,
                width: 8,
                height: 8,
                flip_h: true,
                flip_v: true,
            },
            // EdgeTop: tile 2, unflipped
            TileSpec {
                x: 16,
                y: 0,
                width: 8,
                height: 8,
                flip_h: false,
                flip_v: false,
            },
            // EdgeBottom: tile 2, V-flipped
            TileSpec {
                x: 16,
                y: 0,
                width: 8,
                height: 8,
                flip_h: false,
                flip_v: true,
            },
            // EdgeLeft: tile 3, unflipped
            TileSpec {
                x: 24,
                y: 0,
                width: 8,
                height: 8,
                flip_h: false,
                flip_v: false,
            },
            // EdgeRight: tile 3, H-flipped
            TileSpec {
                x: 24,
                y: 0,
                width: 8,
                height: 8,
                flip_h: true,
                flip_v: false,
            },
            // Fill: tile 0, unflipped
            TileSpec {
                x: 0,
                y: 0,
                width: 8,
                height: 8,
                flip_h: false,
                flip_v: false,
            },
        ];
        let packed = pack_window_atlas(&strip, strip_w, strip_h, &specs).expect("packs cleanly");
        assert_eq!((packed.width, packed.height), (72, 8));
        for (i, role) in ROLES.into_iter().enumerate() {
            assert_eq!(
                packed.regions[role as usize],
                ((i * 8) as f32, 0.0, 8.0, 8.0),
                "{role:?} region"
            );
            let spec = specs[i];
            let expected_tile = (spec.x / 8) as u8;
            for row in 0..8u32 {
                for col in 0..8u32 {
                    let ax = (i as u32) * 8 + col;
                    let idx = ((row * packed.width + ax) * 4) as usize;
                    let expected_x = if spec.flip_h { 7 - col } else { col } as u8;
                    let expected_y = if spec.flip_v { 7 - row } else { row } as u8;
                    assert_eq!(
                        &packed.rgba[idx..idx + 4],
                        &[expected_tile, expected_x, expected_y, 255],
                        "{role:?} at ({col}, {row})"
                    );
                }
            }
        }
        // Out-of-bounds crop is rejected.
        let mut bad = specs;
        bad[0].x = 28;
        assert_eq!(pack_window_atlas(&strip, strip_w, strip_h, &bad), None);
    }

    #[test]
    fn every_role_sits_at_its_own_index() {
        for (index, role) in ROLES.into_iter().enumerate() {
            assert_eq!(role as usize, index, "{role:?}");
        }
        assert_eq!(ROLES.len(), Role::ALL.len());
        for role in Role::ALL {
            assert!(ROLES.contains(&role), "{role:?}");
        }
    }

    #[test]
    fn a_frame_covers_each_cell_once_with_its_role() {
        let (cols, rows) = (5, 4);
        let cells: Vec<(Role, i32, i32)> = nine_slice(cols, rows).collect();
        assert_eq!(cells.len(), (cols * rows) as usize);
        let at: BTreeSet<(i32, i32)> = cells.iter().map(|&(_, x, y)| (x, y)).collect();
        assert_eq!(at.len(), cells.len(), "no cell twice");
        for &(role, x, y) in &cells {
            let expected = match (x, y) {
                (0, 0) => Role::CornerTopLeft,
                (4, 0) => Role::CornerTopRight,
                (0, 3) => Role::CornerBottomLeft,
                (4, 3) => Role::CornerBottomRight,
                (_, 0) => Role::EdgeTop,
                (_, 3) => Role::EdgeBottom,
                (0, _) => Role::EdgeLeft,
                (4, _) => Role::EdgeRight,
                _ => Role::Fill,
            };
            assert_eq!(role, expected, "({x}, {y})");
        }
        // The fill first, the corners last: the order every window draws.
        assert_eq!(cells[0], (Role::Fill, 1, 1));
        assert_eq!(cells[cells.len() - 1], (Role::CornerBottomRight, 4, 3));
    }
}
