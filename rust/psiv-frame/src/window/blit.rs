//! Ordered window blits shared by the field menus and scene window.
use super::{nine_slice_in, sheet_atlas};
use crate::Rect;
use crate::menu_font::CELL;
use crate::surface::{Sheet, Surface};
use psiv_data::DialogueSet;
use std::sync::Arc;

/// A blit holds a reference to its immutable source. Texture identity is
/// significant when a mod edit replaces art at the same coordinates.
#[derive(Clone)]
pub struct Quad {
    sheet: Arc<Sheet>,
    src: Rect,
    dest: Rect,
}
impl Quad {
    pub(crate) fn region(sheet: &Arc<Sheet>, src: Rect, dest: Rect) -> Self {
        Self {
            sheet: sheet.clone(),
            src,
            dest,
        }
    }

    pub(crate) fn whole(sheet: &Arc<Sheet>, dest: Rect) -> Self {
        Self::region(sheet, sheet.bounds(), dest)
    }

    /// Match the tiled texture rectangle used for inn and scene portraits.
    /// Source sheets are nonempty. Clip incomplete tiles at the far
    /// edges, including when a replacement image exceeds the window.
    pub(crate) fn tile(out: &mut Vec<Self>, sheet: &Arc<Sheet>, dest: Rect) {
        let tile = sheet.bounds();
        for y in (0..dest.height).step_by(tile.height as usize) {
            for x in (0..dest.width).step_by(tile.width as usize) {
                let w = tile.width.min(dest.width - x);
                let h = tile.height.min(dest.height - y);
                out.push(Self {
                    sheet: sheet.clone(),
                    src: Rect::new(0, 0, w, h),
                    dest: Rect::new(dest.x + x, dest.y + y, w, h),
                });
            }
        }
    }

    #[must_use]
    pub fn same(&self, other: &Self) -> bool {
        self.src == other.src && self.dest == other.dest && Arc::ptr_eq(&self.sheet, &other.sheet)
    }
}

/// Clear the plane and apply its windows in order. A bad source produces
/// an empty plane and reports the failed source and destination rectangles.
pub fn rasterize(quads: &[Quad], plane: &mut Surface) -> Result<(), (Rect, Rect)> {
    plane.clear();
    for q in quads {
        if plane.blit(&q.sheet, q.src, q.dest).is_none() {
            plane.clear();
            return Err((q.src, q.dest));
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WindowTiles {
    atlas: Arc<Sheet>,
    regions: [Rect; 9],
}
impl WindowTiles {
    pub(crate) fn cut(strip: &Sheet, set: &DialogueSet) -> Option<Self> {
        let (atlas, regions) = sheet_atlas(strip, set)?;
        Some(Self {
            atlas: Arc::new(atlas),
            regions,
        })
    }

    /// The window can start between cells. Its dimensions count whole cells.
    pub(crate) fn append(&self, out: &mut Vec<Quad>, origin: (i32, i32), columns: i32, rows: i32) {
        let visible = |offset: i32, limit: usize| {
            let at = |screen: i64| (screen - i64::from(offset)).div_euclid(i64::from(CELL)) as i32;
            at(0).max(0)..(at(limit as i64 - 1) + 1)
        };
        let xs = visible(origin.0, crate::WIDTH);
        let ys = visible(origin.1, crate::HEIGHT);
        out.extend(
            nine_slice_in(columns, rows, xs, ys).map(|(role, x, y)| Quad {
                sheet: self.atlas.clone(),
                src: self.regions[role as usize],
                dest: Rect::new(origin.0 + x * CELL, origin.1 + y * CELL, CELL, CELL),
            }),
        );
    }
}
