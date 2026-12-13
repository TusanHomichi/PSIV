//! Present the title sheet at the camera centre. The larger background
//! fills the margins on wide viewports. The session owns input and
//! psiv-frame owns composition, including the two presentation ramps.

use crate::debug_config::{self, DebugVar};
use crate::pack_assets::PackAssets;
use crate::plane::{sheet, upload};
use crate::retail_surface::SURFACE;
use godot::classes::{ColorRect, ImageTexture, Sprite2D};
use godot::obj::BaseMut;
use godot::prelude::*;
use psiv_data::TITLE_PALETTE_CYCLE_FILE;
use psiv_frame::software::ArtError;
use psiv_frame::title::{TitleArt, TitlePicture};
use psiv_runtime::{Runtime, TitlePhase, TitleView, TitleWindow};

use super::Field;

const BACKDROP: Vector2 = Vector2::new(4096.0, 2048.0);

pub(crate) struct TitleScreen {
    art: TitleArt,
    picture: Option<TitlePicture>,
    backdrop: Gd<ColorRect>,
    node: Gd<Sprite2D>,
    texture: Option<Gd<ImageTexture>>,
}

impl TitleScreen {
    /// Decode the mounted pictures before creating any nodes. A failed
    /// load leaves no partial set of visuals on the field.
    pub(crate) fn load(assets: &PackAssets, runtime: &Runtime) -> Option<TitleArt> {
        let data = runtime.data();
        let Some(cycle) = data.title_palette_cycle() else {
            godot_error!(
                "title: CRAM replay manifest missing: {TITLE_PALETTE_CYCLE_FILE}; rebuild the pack"
            );
            return None;
        };
        match TitleArt::load(
            assets.overlay(),
            runtime.dialogue_pack(),
            cycle,
            data.sound_test(),
            |p| {
                assets
                    .load_image(p)
                    .and_then(sheet)
                    .ok_or_else(|| ArtError(format!("could not decode {p}")))
            },
        ) {
            Ok(art) => Some(art),
            Err(error) => {
                godot_error!("title: {error}");
                None
            }
        }
    }

    pub(crate) fn build(art: TitleArt, mut parent: BaseMut<'_, Field>) -> Option<Self> {
        let mut backdrop = ColorRect::new_alloc();
        backdrop.set_size(BACKDROP);
        backdrop.set_z_index(89);
        parent.add_child(&backdrop);
        let mut node = Sprite2D::new_alloc();
        node.set_centered(false);
        node.set_z_index(92);
        parent.add_child(&node);
        let mut screen = Self {
            art,
            picture: None,
            backdrop,
            node,
            texture: None,
        };
        screen.reposition(Vector2::ZERO);
        screen.present(&TitleView {
            phase: TitlePhase::Sega,
            window: TitleWindow::None,
            cursor: 0,
            slots: [false; 3],
            ticks: 0,
            elapsed: 0,
        });
        if screen.picture.is_none() {
            screen.dispose();
            return None;
        }
        Some(screen)
    }

    pub(crate) fn reposition(&mut self, center: Vector2) {
        self.backdrop.set_position(center - BACKDROP / 2.0);
        self.node.set_position(center - SURFACE / 2.0);
    }

    pub(crate) fn present(&mut self, view: &TitleView) {
        let sample = self.art.sample(view);
        self.backdrop
            .set_color(Color::from_rgb(0.0, 0.0, sample.blue()));
        self.node
            .set_modulate(Color::from_rgba(1.0, 1.0, 1.0, sample.opacity()));
        if self.picture == Some(sample.picture) {
            return;
        }
        let result = self.art.draw(sample.picture).and_then(|surface| {
            upload(&surface, &mut self.texture)
                .ok_or_else(|| ArtError("cannot upload title plane".into()))
        });
        match result {
            Ok(texture) => {
                self.node.set_texture(&texture);
                self.node.show();
                self.picture = Some(sample.picture);
            }
            Err(error) => {
                self.node.hide();
                self.picture = None;
                godot_error!("title: {error}");
            }
        }
    }

    pub(crate) fn dispose(mut self) {
        self.node.hide();
        self.backdrop.hide();
        self.node.queue_free();
        self.backdrop.queue_free();
    }
}

/// `PSIV_DEBUG_TITLE_SHOT=1` with `PSIV_DEBUG_SHOT` (or a
/// `PSIV_DEBUG_SHOT_SCHEDULE` entry): the deterministic title capture at its
/// pinned clone tick. The phases it lands on are the runtime's
/// (`TitleView::phase`); the log line carries the same two counters as before
/// S5 moved the flow.
pub(crate) fn title_debug_shot(field: &Field, anim_tick: u64, title_ticks: u32) {
    if !debug_config::is_one(DebugVar::TitleShot) {
        return;
    }
    let paths = crate::debug::shot_paths(anim_tick, || {
        let path = debug_config::value(DebugVar::Shot)?;
        (anim_tick == crate::debug::single_shot_frame()).then(|| path.to_owned())
    });
    crate::debug::save_viewport_pngs(&field.to_gd(), &paths, |path, error| {
        godot_print!(
            "debug: title screenshot -> {path} ({error:?}, anim_tick={anim_tick}, title_ticks={title_ticks})"
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn backdrop_covers_wide_viewports_while_title_cells_stay_centered() {
        const {
            assert!(BACKDROP.x >= 1024.0);
            assert!(BACKDROP.y >= 512.0);
        }
        assert_eq!(Vector2::ZERO - SURFACE / 2.0, Vector2::new(-160.0, -112.0));
    }
}
