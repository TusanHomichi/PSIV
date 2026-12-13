//! Menu fixtures for tests with no private inputs. Each sheet pixel
//! records its source coordinate and the sheet id.
use psiv_data::GameData;
use psiv_frame::Layer;
use psiv_frame::camp::CampChrome;
use psiv_frame::surface::{Sheet, Surface};
use psiv_frame::window::{Quad, rasterize};

pub fn sheet(w: i32, h: i32, id: u8) -> Sheet {
    let bytes = (0..h)
        .flat_map(|y| (0..w).flat_map(move |x| [id + (x >> 8) as u8, x as u8, y as u8, 255]))
        .collect();
    Sheet::from_rgba(w, h, bytes).unwrap()
}

pub fn chrome(data: &GameData) -> CampChrome {
    CampChrome::new(
        &sheet(1024, 8, 1),
        sheet(128, 48, 8),
        &data.dialogue().unwrap(),
    )
    .unwrap()
}

pub fn plane(quads: &[Quad]) -> Layer {
    let mut plane = Surface::default();
    rasterize(quads, &mut plane).expect("all sources fit");
    plane.layer()
}
