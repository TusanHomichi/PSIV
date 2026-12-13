//! The entry roll shown before the first battle view. The runtime
//! supplies the accepted DMA rows, scroll registers and palette step.
//! A prepared plane is a snapshot, so idle clocks cannot drift mid-roll.

use super::art::{BattleArt, Pictures};
use super::geometry::enemy_sprite_origin;
use super::setup::BattleSetup;
use crate::surface::{Sheet, Surface};
use crate::{HEIGHT, WIDTH};
use psiv_core::battle::FighterId;
use psiv_data::color::{cram_rgb, cram_word};
use psiv_runtime::BattleLoadView;

/// One plane or body in the prepared name table. The client's pre-existing
/// load path treats transparent and off-ramp pixels as holes. On plane B
/// a hole shows colour zero.
pub struct Plane {
    at: [i32; 2],
    width: usize,
    pixels: Vec<Option<u16>>,
}

impl Plane {
    #[must_use]
    pub fn from_sheet(picture: &Sheet, at: [i32; 2]) -> Self {
        let pixels = picture
            .rgba()
            .as_chunks::<4>()
            .0
            .iter()
            .map(
                |&[r, g, b, a]| {
                    if a == 0 { None } else { cram_word([r, g, b]) }
                },
            )
            .collect();
        Self {
            at,
            width: picture.bounds().width as usize,
            pixels,
        }
    }

    fn pixel(&self, x: i32, y: i32) -> Option<u16> {
        let x = usize::try_from(x.checked_sub(self.at[0])?).ok()?;
        let y = usize::try_from(y.checked_sub(self.at[1])?).ok()?;
        if x >= self.width {
            return None;
        }
        self.pixels
            .get(y.checked_mul(self.width)?.checked_add(x)?)
            .copied()
            .flatten()
    }
}

/// The background and the bodies the formation prepared, in draw order.
pub struct Loading {
    pub background: Option<Plane>,
    pub enemies: Vec<(FighterId, Plane)>,
}

impl Loading {
    /// Decode the same formation the client prepares for the loader, with
    /// the first overlay pose held and all reserve slots still available.
    pub fn prepare(
        assets: &impl Pictures,
        art: &BattleArt,
        setup: &BattleSetup,
    ) -> Result<Self, String> {
        let background = Some(Plane::from_sheet(
            &art.background(assets, setup.background)?,
            [0, 0],
        ));
        let mut enemies = Vec::with_capacity(setup.enemies.len());
        for actor in &setup.enemies {
            let id = FighterId::new(actor.fighter_id)
                .ok_or_else(|| format!("bad enemy slot {}", actor.fighter_id))?;
            let (w, h) = art
                .enemy_size(actor.enemy_id)
                .ok_or_else(|| format!("no size for enemy {}", actor.enemy_id))?;
            let (x, y) = enemy_sprite_origin(actor.position, w, h);
            let body = art.enemy_body(
                assets,
                actor.enemy_id,
                actor.position,
                setup.enemy_animation_phase_ticks,
            )?;
            enemies.push((id, Plane::from_sheet(body.picture(), [x, y])));
        }
        Ok(Self {
            background,
            enemies,
        })
    }

    /// Overwrite a whole frame. The two scroll registers wrap separately
    /// on the 256-pixel planes. Compare row limits *after* scrolling.
    pub fn draw(&self, view: BattleLoadView, surface: &mut Surface) {
        let front_pixel = |x, y| {
            self.enemies
                .iter()
                .rev()
                .filter(|(id, _)| view.enemy_visible(*id))
                .find_map(|(_, plane)| plane.pixel(x, y))
        };
        let pixels = surface.pixels_mut();
        for y in 0..HEIGHT as i32 {
            let by = (y + i32::from(view.background_y)) & 255;
            let ay = (y + i32::from(view.foreground_y)) & 255;
            let background_ready = by >= i32::from(view.background_first_row) * 16;
            let foreground_ready = ay < i32::from(view.foreground_rows) * 16;
            for x in 0..WIDTH as i32 {
                let front = foreground_ready.then(|| front_pixel(x, ay)).flatten();
                let word = front
                    .or_else(|| {
                        if !background_ready {
                            return None;
                        }
                        self.background.as_ref()?.pixel(x, by)
                    })
                    .unwrap_or(0);
                let [r, g, b] = cram_rgb(view.palette_word(word));
                pixels[y as usize * WIDTH + x as usize] = [r, g, b, 255];
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use psiv_runtime::BattleStart;

    const RED: u16 = 0x00e;
    const GREEN: u16 = 0x0e0;
    const BLUE: u16 = 0xe00;

    fn opaque(word: u16) -> [u8; 4] {
        let [r, g, b] = cram_rgb(word);
        [r, g, b, 255]
    }

    fn plane(row: &[[u8; 4]], x: i32, y: i32) -> Plane {
        let sheet = Sheet::from_rgba(row.len() as i32, 1, row.as_flattened().to_vec()).unwrap();
        Plane::from_sheet(&sheet, [x, y])
    }

    fn pixel(surface: &Surface, x: usize, y: usize) -> [u8; 4] {
        surface.rgba().as_chunks::<4>().0[y * WIDTH + x]
    }

    #[test]
    fn later_visible_bodies_win_and_holes_do_not_erase_the_plane_below() {
        let first = FighterId::new(6).unwrap();
        let second = FighterId::new(7).unwrap();
        let reserve = FighterId::new(8).unwrap();
        // A transparent texel can carry an exact palette colour. An
        // unrepresentable colour would disappear even if alpha were lost.
        let mut transparent = opaque(GREEN);
        transparent[3] = 0;
        let stage = Loading {
            background: Some(plane(&[opaque(BLUE); 5], 0, 0)),
            enemies: vec![
                (first, plane(&[opaque(RED); 4], -1, 0)),
                (
                    second,
                    plane(&[opaque(GREEN), transparent, [1, 1, 1, 255]], 0, 0),
                ),
                (reserve, plane(&[opaque(0); 4], 0, 0)),
            ],
        };
        let mut frame = Surface::default();
        let ready = |slots: &[FighterId]| BattleLoadView::new(BattleStart::Encounter(1), 14, slots);
        stage.draw(ready(&[first, second]), &mut frame);
        assert_eq!(
            &frame.pixels_mut()[..6],
            &[GREEN, RED, RED, BLUE, BLUE, 0].map(opaque)
        );
        stage.draw(ready(&[reserve]), &mut frame);
        assert_eq!(&frame.pixels_mut()[..6], &[0, 0, 0, 0, BLUE, 0].map(opaque));
        stage.draw(ready(&[]), &mut frame);
        assert_eq!(pixel(&frame, 0, 0), opaque(BLUE));
    }

    #[test]
    fn upload_limits_are_evaluated_on_independently_wrapped_source_rows() {
        let id = FighterId::new(6).unwrap();
        let stage = Loading {
            background: Some(plane(&[opaque(BLUE); 2], 0, 16)),
            enemies: vec![(id, plane(&[opaque(RED)], 0, 15))],
        };
        let mut frame = Surface::default();
        let mut view = BattleLoadView::new(BattleStart::EventBattle(2), 14, &[id]);
        view.foreground_y = -242;
        view.background_y = 271;
        view.foreground_rows = 1;
        view.background_first_row = 1;
        let mut show = |v| {
            stage.draw(v, &mut frame);
            [pixel(&frame, 0, 1), pixel(&frame, 1, 1)]
        };
        assert_eq!(show(view), [RED, BLUE].map(opaque));
        view.foreground_rows = 0;
        assert_eq!(show(view), [BLUE, BLUE].map(opaque));
        view.background_first_row = 2;
        assert_eq!(show(view), [0, 0].map(opaque));
        view.foreground_rows = 1;
        assert_eq!(show(view), [RED, 0].map(opaque));
    }

    #[test]
    fn every_channel_approaches_its_own_target_in_cram() {
        let stage = Loading {
            background: Some(plane(&[opaque(0x04e)], 0, 0)),
            enemies: Vec::new(),
        };
        let mut frame = Surface::default();
        for (uploads, colour) in [(0, 0xeee), (2, 0xcce), (7, 0x66e), (10, 0x44e), (14, 0x04e)] {
            let mut view = BattleLoadView::new(BattleStart::Encounter(3), uploads, &[]);
            view.background_y = 0;
            view.background_first_row = 0;
            stage.draw(view, &mut frame);
            assert_eq!(pixel(&frame, 0, 0), opaque(colour));
            assert_eq!(pixel(&frame, 319, 223), opaque(view.palette_word(0)));
        }
    }
}
