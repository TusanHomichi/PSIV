//! The art every native window is cut from: the dialogue pack's window
//! strip (`DialogueSet::window`), cut once into its nine frame roles and its
//! plane words, and the quad a window draws them as.
//!
//! The camp, shop, job board, destination, world map, dialogue, choice,
//! scene and title windows and the battle plane all draw `Window_Draw`'s
//! frame: [`WindowTiles`] cuts its nine roles with each plane word's flips
//! baked in, and [`nine_slice`] is the one order its cells are laid in.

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

/// The nine frame roles, each cut from the window strip with its plane
/// word's H/V flips baked in, so a frame draws one blit per cell with no
/// flip flags to get wrong.
pub(crate) struct WindowTiles {
    tiles: [Gd<ImageTexture>; 9],
}

impl WindowTiles {
    /// Cuts `set`'s window roles from `strip`, its window PNG as loaded (the
    /// battle plane hands its remapped copy).
    pub(crate) fn cut(strip: &Gd<Image>, set: &DialogueSet) -> Option<WindowTiles> {
        let mut tiles = Vec::with_capacity(ROLES.len());
        for role in ROLES {
            let tile = set.window.role(role)?;
            let region = Rect2i::new(
                Vector2i::new(tile.x, tile.y),
                Vector2i::new(tile.width as i32, tile.height as i32),
            );
            let mut cell = strip.get_region(region)?;
            if tile.flip_h {
                cell.flip_x();
            }
            if tile.flip_v {
                cell.flip_y();
            }
            tiles.push(ImageTexture::create_from_image(&cell)?);
        }
        Some(WindowTiles {
            tiles: tiles.try_into().ok()?,
        })
    }

    pub(crate) fn get(&self, role: Role) -> &Gd<ImageTexture> {
        &self.tiles[role as usize]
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

    use super::{ROLES, nine_slice};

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
