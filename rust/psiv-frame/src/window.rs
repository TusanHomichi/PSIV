//! What every native window is cut from, as data: the nine frame roles of the
//! dialogue pack's window strip (`DialogueSet::window`), the one order a
//! window lays its cells in, and the palette line its art draws with.
//!
//! The camp, shop, job board, destination, world map, dialogue, choice, scene
//! and title windows and the battle plane all draw `Window_Draw`'s frame.
//! [`role_specs`] cuts its nine roles with each plane word's flips,
//! [`pack_window_atlas`] packs them pre-flipped into one atlas, and
//! [`nine_slice`] is the one order their cells are laid in. Menu and scene windows
//! assemble ordered blits here, before uploading a single plane.

mod blit;
pub(crate) use blit::WindowTiles;
pub use blit::{Quad, rasterize};

use psiv_data::{DialogueSet, GuildBoard, Role};

/// The window strip's first cell is VRAM pattern `$680`.
pub const WINDOW_BASE_TILE: u16 = 0x680;

/// The CRAM line the window art is baked on (`$C000`).
pub const WINDOW_LINE: usize = 2;

/// The CRAM line the Hunter's Guild board draws collected jobs on (`$A000`).
pub const GUILD_DONE_LINE: usize = 1;

/// The CRAM line the Hunter's Guild board draws closed/pending jobs on (`$E000`).
pub const GUILD_CLOSED_LINE: usize = 3;

/// `Pal_Init_Line_3` (`$296300`): the line-2 words the window art is baked
/// in (`dialogue/window.json`'s palette).
pub const WINDOW_LINE_ROM: u32 = 0x0029_6300;

/// The roles in their discriminant order: [`PackedAtlas::regions`]' index.
pub const ROLES: [Role; 9] = [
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

/// One window role's crop of the strip and its flip flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TileSpec {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub flip_h: bool,
    pub flip_v: bool,
}

/// The nine roles' crops in [`ROLES`] order, or `None` when the pack lacks one.
#[must_use]
pub fn role_specs(set: &DialogueSet) -> Option<[TileSpec; 9]> {
    ROLES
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
        .ok()
}

/// A packed atlas of four-byte pixels (`72×8` for retail's nine `8×8`
/// roles) and each role's `(x, y, width, height)` source rectangle inside it.
#[derive(Debug, PartialEq)]
pub struct PackedAtlas {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
    pub regions: [(u32, u32, u32, u32); 9],
}

/// Packs the nine pre-flipped role tiles side by side into one atlas of
/// four-byte pixels: RGBA for Godot's texture, index and alpha for the
/// software frame. `None` when a crop leaves the strip or the strip is short.
#[must_use]
pub fn pack_window_atlas(
    strip: &[u8],
    strip_width: u32,
    strip_height: u32,
    specs: &[TileSpec; 9],
) -> Option<PackedAtlas> {
    let strip_bytes = usize::try_from(strip_width)
        .ok()?
        .checked_mul(usize::try_from(strip_height).ok()?)?
        .checked_mul(4)?;
    if strip.len() < strip_bytes {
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
    let mut pixels = vec![0u8; total_bytes];
    let mut regions = [(0, 0, 0, 0); 9];
    let mut dst_x = 0u32;
    for (index, spec) in specs.iter().enumerate() {
        regions[index] = (dst_x, 0, spec.width, spec.height);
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
                pixels[dst_idx..dst_idx + 4].copy_from_slice(&strip[src_idx..src_idx + 4]);
            }
        }
        dst_x += spec.width;
    }
    Some(PackedAtlas {
        width: atlas_width,
        height: atlas_height,
        pixels,
        regions,
    })
}

/// Every cell of a `cols` by `rows` frame and the role it draws, in the
/// order the windows lay them: the fill row by row, the top and bottom
/// edges column by column, the left and right edges row by row, then the
/// four corners.
pub fn nine_slice(cols: i32, rows: i32) -> impl Iterator<Item = (Role, i32, i32)> {
    nine_slice_in(cols, rows, i32::MIN..i32::MAX, i32::MIN..i32::MAX)
}

/// Only expand cells that can reach the target. Clip the *indices*, not
/// the frame dimensions, so an offscreen corner never moves to the edge.
fn nine_slice_in(
    cols: i32,
    rows: i32,
    xs: std::ops::Range<i32>,
    ys: std::ops::Range<i32>,
) -> impl Iterator<Item = (Role, i32, i32)> {
    let (right, bottom) = (cols.saturating_sub(1), rows.saturating_sub(1));
    let interior_x = xs.start.max(1)..xs.end.min(right);
    let interior_y = ys.start.max(1)..ys.end.min(bottom);
    let across = interior_x
        .clone()
        .flat_map(move |x| [(Role::EdgeTop, x, 0), (Role::EdgeBottom, x, bottom)]);
    let down = interior_y
        .clone()
        .flat_map(move |y| [(Role::EdgeLeft, 0, y), (Role::EdgeRight, right, y)]);
    let fill = interior_y.flat_map(move |y| interior_x.clone().map(move |x| (Role::Fill, x, y)));
    let corners = [
        (Role::CornerTopLeft, 0, 0),
        (Role::CornerTopRight, right, 0),
        (Role::CornerBottomLeft, 0, bottom),
        (Role::CornerBottomRight, right, bottom),
    ];
    fill.chain(across)
        .chain(down)
        .chain(corners)
        .filter(move |(_, x, y)| xs.contains(x) && ys.contains(y))
}

/// Where the window strip holds pattern `pattern`'s 8x8 cell, as
/// `(x, y, width, height)`, or `None` below the strip's first pattern.
#[must_use]
pub fn strip_cell(pattern: u16) -> Option<(i32, i32, i32, i32)> {
    let index = i32::from(pattern.checked_sub(WINDOW_BASE_TILE)?);
    Some((index * 8, 0, 8, 8))
}

/// Pack the nine RGBA roles from one mounted strip. Menus and dialogue
/// use the same cuts and flips as the indexed verifier.
pub(crate) fn sheet_atlas(
    strip: &crate::surface::Sheet,
    set: &DialogueSet,
) -> Option<(crate::surface::Sheet, [crate::Rect; 9])> {
    let bounds = strip.bounds();
    let atlas = pack_window_atlas(
        strip.rgba(),
        bounds.width as u32,
        bounds.height as u32,
        &role_specs(set)?,
    )?;
    let sheet = crate::surface::Sheet::from_rgba(
        atlas.width.try_into().ok()?,
        atlas.height.try_into().ok()?,
        atlas.pixels,
    )?;
    let regions = atlas
        .regions
        .map(|(x, y, w, h)| crate::Rect::new(x as i32, y as i32, w as i32, h as i32));
    Some((sheet, regions))
}

/// Cut one word of the window character set, applying the VDP flips.
pub(crate) fn cut_word(
    strip: &crate::surface::Sheet,
    pattern: u16,
    h: bool,
    v: bool,
) -> Option<crate::surface::Sheet> {
    let (x, y, w, height) = strip_cell(pattern)?;
    strip.cut(crate::Rect::new(x, y, w, height), h, v)
}

/// The words one window's art draws with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowLine {
    /// The words the art is baked in.
    pub baked: [u16; 16],
    /// The words it draws with.
    pub live: [u16; 16],
}

impl WindowLine {
    /// Art baked in `baked` whose indices are drawn on CRAM `line`: that
    /// line of `words` (`Palette_Table_Buffer`) when the palette is `live`;
    /// `unlit` when it is not, or the baked words, unchanged, when no
    /// `unlit` is given. `None` when fewer than sixteen baked words are
    /// known or `line` is not 0-3.
    #[must_use]
    pub fn new(
        line: usize,
        words: &[u16; 64],
        live: bool,
        baked: &[u16],
        unlit: Option<[u16; 16]>,
    ) -> Option<Self> {
        let baked: [u16; 16] = baked.get(..16)?.try_into().ok()?;
        let start = line.checked_mul(16).filter(|&start| start < 64)?;
        let live = if live {
            words[start..start + 16].try_into().ok()?
        } else {
            unlit.unwrap_or(baked)
        };
        Some(Self { baked, live })
    }

    /// The same baked words drawn with `live` instead: the debug override's
    /// controlled change (`Field::debug_window_line`).
    #[must_use]
    pub const fn with_live(self, live: [u16; 16]) -> Self {
        Self {
            baked: self.baked,
            live,
        }
    }

    /// Maps an opaque window-plane RGB colour through this line, matching
    /// [`crate::window_plane::recolor_surface`]: the live colour at the first
    /// index `1..16` whose baked colour equals `rgb`, or `rgb` unchanged.
    /// Index 0 is the VDP's transparent colour and is never looked up.
    #[must_use]
    pub fn recolor(&self, rgb: [u8; 3]) -> [u8; 3] {
        self.rgb_mapping()(rgb)
    }

    /// Decode both colour ramps once when mapping an entire window.
    pub(crate) fn rgb_mapping(&self) -> impl Fn([u8; 3]) -> [u8; 3] {
        let baked = self.baked.map(psiv_data::color::cram_rgb);
        let live = self.live.map(psiv_data::color::cram_rgb);
        move |rgb| (1..16).find(|&i| baked[i] == rgb).map_or(rgb, |i| live[i])
    }
}

/// The CRAM words that show `colours` (the inverse of
/// `psiv_data::color::cram_rgb`), or `None` unless there are sixteen and
/// each is on the ramps. The guild's lines are carried as colours; this is
/// what they draw while no live palette is known.
#[must_use]
pub fn cram_words(colours: &[[u8; 3]]) -> Option<[u16; 16]> {
    let colours: &[[u8; 3]; 16] = colours.try_into().ok()?;
    let mut words = [0u16; 16];
    for (word, &colour) in words.iter_mut().zip(colours) {
        *word = psiv_data::color::cram_word(colour)?;
    }
    Some(words)
}

/// What CRAM `line` holds for the window art while no live palette is
/// known, when that is not the baked line 2: the guild map's lines 1 and 3,
/// which `guild/guild.json` carries as the colours a collected job and a job
/// that is not open are drawn in. No other window draws off line 2.
#[must_use]
pub fn unlit_line(line: usize, guild: Option<&GuildBoard>) -> Option<[u16; 16]> {
    let guild = guild?;
    match line {
        GUILD_DONE_LINE => cram_words(&guild.done_line),
        GUILD_CLOSED_LINE => cram_words(&guild.closed_line),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
