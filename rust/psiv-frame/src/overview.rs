//! World map backdrop and blinking location marker. The session owns
//! the scroll, world, player coordinates and blink phase. The label is
//! a separate palette layer, drawn by [`crate::camp::CampChrome::world_label`].
use crate::surface::{Sheet, Surface};
use crate::{HEIGHT, Rect, WIDTH};
use psiv_runtime::WorldMapView;

/// Paint the overview in the same order as the original client. With no
/// image the client still shows the marker against the black backing.
/// The screen always repeats horizontally. Only the tall world repeats
/// vertically. A replacement image draws at its own size, on the grid
/// the view specifies.
#[must_use]
pub fn world_map(view: &WorldMapView, picture: Option<&Sheet>) -> Surface {
    let mut surface = Surface::default();
    surface.fill(Rect::new(0, 0, WIDTH as i32, HEIGHT as i32), [0; 3]);
    let width = i32::from(view.width).max(1);
    let height = i32::from(view.height).max(1);
    let dx = i32::from(view.scroll_x);
    let dy = i32::from(view.scroll_y);
    if let Some(picture) = picture {
        let source = picture.bounds();
        let mut draw = |x, y| {
            surface
                .blit(
                    picture,
                    source,
                    Rect::new(x, y, source.width, source.height),
                )
                .expect("an entire nonempty overview sheet");
        };
        for x in (-dx.rem_euclid(width)..WIDTH as i32).step_by(width as usize) {
            if view.scroll_y_enabled {
                for y in (-dy.rem_euclid(height)..HEIGHT as i32).step_by(height as usize) {
                    draw(x, y);
                }
            } else {
                draw(x, -dy);
            }
        }
    }

    if view.blink_on {
        let mx = (i32::from(view.marker_x) - dx).rem_euclid(width);
        let my = i32::from(view.marker_y) - dy;
        for x in (mx..WIDTH as i32).step_by(width as usize) {
            if view.scroll_y_enabled {
                for y in (my.rem_euclid(height)..HEIGHT as i32).step_by(height as usize) {
                    marker(&mut surface, x, y);
                }
            } else if (0..HEIGHT as i32).contains(&my) {
                marker(&mut surface, x, my);
            }
        }
    }
    surface
}

fn marker(surface: &mut Surface, x: i32, y: i32) {
    // The existing client uses white around a 2-by-2 centre. Its normalized
    // colour (0.95, 0.2, 0.2) is stored here in the 8-bit target's units.
    surface.fill(Rect::new(x - 1, y - 1, 4, 4), [255; 3]);
    surface.fill(Rect::new(x, y, 2, 2), [242, 51, 51]);
}
