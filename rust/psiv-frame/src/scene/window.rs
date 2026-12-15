//! The generic scene window, distinct from the speaker's dialogue plane.
//! In Event_GirlsSneakingOut ($23), the portrait mapping at $2A2B36
//! names a screen rectangle in cells. A second WindowCreate leaves it up.
use crate::menu_font::CELL;
use crate::surface::Sheet;
use crate::window::{Quad, WindowTiles};
use crate::{HEIGHT, Rect, WIDTH};
use psiv_data::DialogueSet;
use std::sync::Arc;

/// Scene art is mounted separately from the operations that show it.
/// Neither loading a sheet nor reading a draw list changes visibility.
#[derive(Default)]
pub struct SceneWindow {
    frame: Option<WindowTiles>,
    bounds: Option<Rect>,
    visible: bool,
    portrait: Option<Arc<Sheet>>,
    portrait_rect: Option<Rect>,
    mounted_revision: u64,
}

impl SceneWindow {
    /// Use the mounted text-window rectangle, including its horizontal
    /// offset. As in the bridge, a failed cut keeps any previous tiles.
    #[must_use]
    pub fn load_window(&mut self, strip: &Sheet, set: &DialogueSet) -> bool {
        let Some(tiles) = WindowTiles::cut(strip, set) else {
            return false;
        };
        let r = set.window.text_window.rect;
        self.bounds = Some(Rect::new(r.x, r.y, r.width, r.height));
        self.frame = Some(tiles);
        self.mounted_revision = self.mounted_revision.wrapping_add(1);
        true
    }

    /// The decoded shopkeeper portrait, or None if the named art failed
    /// to load. A manifest without the record leaves the old art in place.
    pub fn load_portrait(&mut self, sheet: Option<Sheet>) {
        self.portrait = sheet.map(Arc::new);
        self.mounted_revision = self.mounted_revision.wrapping_add(1);
    }

    /// Monotonic counter incremented whenever mounted window tiles or portrait
    /// sheets are replaced on this state directly.
    #[must_use]
    pub fn mounted_revision(&self) -> u64 {
        self.mounted_revision
    }

    #[must_use]
    pub fn has_portrait(&self) -> bool {
        self.portrait.is_some()
    }

    /// Whether window border/fill tiles and bounds have been mounted on this
    /// state directly.
    #[must_use]
    pub fn has_window_tiles(&self) -> bool {
        self.frame.is_some() && self.bounds.is_some()
    }

    /// The window flag alone can make the scene layer visible. A portrait
    /// may still draw if another part of that layer already shows.
    #[must_use]
    pub fn visible(&self) -> bool {
        self.visible
    }

    /// Clipped screen-pixel rectangle for the scene portrait, if drawn.
    #[must_use]
    pub fn portrait_rect(&self) -> Option<Rect> {
        self.portrait_rect
    }

    pub fn create(&mut self) {
        self.visible = true;
    }

    pub fn destroy(&mut self) {
        self.visible = false;
        self.portrait_rect = None;
    }

    pub fn draw_portrait(&mut self, x: u8, y: u8, width: u8, height: u8) {
        let pixels = |n| i32::from(n) * CELL;
        let (x, y) = (pixels(x), pixels(y));
        // A draw starts at a nonnegative position. Clip at the far edges
        // before expanding a small replacement sheet into individual tiles.
        self.portrait_rect = Some(Rect::new(
            x,
            y,
            pixels(width).min(WIDTH as i32 - x).max(0),
            pixels(height).min(HEIGHT as i32 - y).max(0),
        ));
    }

    /// Window first, portrait above it. A replacement portrait repeats to
    /// fill the requested area, with the last copy cropped at its edges.
    #[must_use]
    pub fn quads(&self) -> Vec<Quad> {
        let frame = self.frame.as_ref().zip(self.bounds);
        self.quads_with(frame, self.portrait.as_ref())
    }

    /// Shared draw-list rule using either mounted art on `self` or lazily
    /// supplied art from an external render cache.
    #[must_use]
    pub(crate) fn quads_with(
        &self,
        frame: Option<(&WindowTiles, Rect)>,
        portrait: Option<&Arc<Sheet>>,
    ) -> Vec<Quad> {
        let mut out = Vec::new();
        if self.visible
            && let Some((tiles, rect)) = frame
        {
            // The old client rounded the positive pixel extents to cells.
            let cells = |n: i32| n / CELL + i32::from(n % CELL >= CELL / 2);
            tiles.append(
                &mut out,
                (rect.x, rect.y),
                cells(rect.width),
                cells(rect.height),
            );
        }
        if let (Some(art), Some(rect)) = (portrait, self.portrait_rect) {
            Quad::tile(&mut out, art, rect);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{surface::Surface, window::rasterize};

    const INK: [u8; 4] = [18, 12, 22, 255];
    const CLEAR: [u8; 4] = [0; 4];

    fn strip() -> Sheet {
        Sheet::from_rgba(128, 128, INK.repeat(128 * 128)).unwrap()
    }

    fn set() -> DialogueSet {
        let mut set = DialogueSet::load(&psiv_testkit::sandbox_pack()).unwrap();
        set.window.text_window.rect = psiv_data::PixelRect {
            x: 5,
            y: 11,
            width: 36,
            height: 27,
        };
        set
    }

    fn portrait() -> Sheet {
        let pixels: Vec<_> = (0..15)
            .flat_map(|i| if i == 0 { CLEAR } else { [i, 77, 2, 255] })
            .collect();
        Sheet::from_rgba(5, 3, pixels).unwrap()
    }

    fn draw(w: &SceneWindow) -> Surface {
        let mut plane = Surface::default();
        rasterize(&w.quads(), &mut plane).unwrap();
        plane
    }

    fn pixel(plane: &Surface, x: usize, y: usize) -> [u8; 4] {
        plane.rgba().as_chunks::<4>().0[y * WIDTH + x]
    }

    #[test]
    fn window_creation_preserves_the_tiled_portrait_until_destroy() {
        let mut w = SceneWindow::default();
        assert!(w.load_window(&strip(), &set()));
        w.load_portrait(Some(portrait()));
        assert!(w.quads().is_empty());
        w.create();
        // Non-grid origin and extents rounding both up and down.
        let frame = draw(&w);
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                let inside = (5..45).contains(&x) && (11..35).contains(&y);
                assert_eq!(
                    pixel(&frame, x, y),
                    if inside { INK } else { CLEAR },
                    "{x} {y}"
                );
            }
        }
        w.draw_portrait(1, 2, 2, 1);
        let shown = draw(&w);
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                let under = pixel(&frame, x, y);
                let mut expected = under;
                if (8..24).contains(&x) && (16..24).contains(&y) {
                    let i = (((y - 16) % 3) * 5 + (x - 8) % 5) as u8;
                    if i != 0 {
                        expected = [i, 77, 2, 255];
                    }
                }
                assert_eq!(pixel(&shown, x, y), expected, "{x} {y}");
            }
        }
        w.create();
        assert_eq!(shown.rgba(), draw(&w).rgba());
        w.destroy();
        assert!(!w.visible());
        assert!(w.quads().is_empty());
        w.create();
        assert!(w.visible() && w.has_portrait());
        assert_eq!(frame.rgba(), draw(&w).rgba());
    }

    #[test]
    fn portrait_only_does_not_show_the_layer_and_stays_inside_the_screen() {
        let mut w = SceneWindow::default();
        w.draw_portrait(39, 27, 255, 255);
        assert!(w.quads().is_empty());
        w.load_portrait(Some(portrait()));
        assert!(!w.visible());
        let shown = draw(&w);
        assert_eq!(w.quads().len(), 6, "only the last 8x8 cell");
        assert_eq!(pixel(&shown, 319, 223), [7, 77, 2, 255]);
        assert_eq!(pixel(&shown, 311, 223), CLEAR);
        w.load_portrait(None);
        assert!(!w.has_portrait());
        assert!(w.quads().is_empty());
        w.load_portrait(Some(portrait()));
        for (x, y, width, height) in [(255, 0, 6, 6), (0, 255, 6, 6), (1, 1, 0, 1), (3, 3, 1, 0)] {
            w.draw_portrait(x, y, width, height);
            assert!(w.quads().is_empty());
        }
    }

    #[test]
    fn a_bad_strip_reports_the_failed_cut_and_does_not_replace_loaded_tiles() {
        let mut w = SceneWindow::default();
        let mut data = set();
        w.create();
        assert!(!w.load_window(&portrait(), &data));
        assert!(w.quads().is_empty());
        assert!(w.load_window(&strip(), &data));
        let shown = draw(&w);
        assert_eq!(pixel(&shown, 5, 11), INK);
        let before = w.mounted_revision();
        data.window.text_window.rect.x += 8;
        assert!(!w.load_window(&portrait(), &data));
        assert_eq!(w.mounted_revision(), before);
        assert_eq!(
            pixel(&draw(&w), 5, 11),
            INK,
            "failed replacement moved the mounted window"
        );
        assert_eq!(shown.rgba(), draw(&w).rgba());
    }
}
