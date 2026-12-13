//! Retail front-door presentation: Sega logo, title art, and save menu.
//!
//! The title's flow is the runtime's: `psiv-runtime/src/session/title.rs` owns
//! the phases, the option rows, the slot rules, the erase confirmation and the
//! frames each phase runs for, and it hands this file a [`TitleView`] per
//! frame. What is left here is the picture — the five art placements, the two
//! menu windows, the CRAM replay and the prompt's palette cycle — sized from
//! the decoded oracle constants in `oracle/decode_layout.py`. The nodes remain
//! children of `Field`, and hiding them hands control back to the field shell
//! without changing scenes or save serialization.

use crate::debug_config::{self, DebugVar};
use std::collections::BTreeMap;
use std::path::Path;

use godot::classes::image::Format;
use godot::classes::{ColorRect, INode2D, Image, ImageTexture, Node2D, Sprite2D};
use godot::obj::BaseMut;
use godot::prelude::*;
use psiv_data::{DialogueSet, PressStartCycle, TITLE_PALETTE_CYCLE_FILE, TitlePaletteCycle};
use psiv_runtime::{TitlePhase, TitleView, TitleWindow};

use super::Field;
use crate::pack_assets::PackAssets;
use crate::window_chrome::{WindowTiles, nine_slice};

const SCREEN_WIDTH: f32 = 320.0;
const SCREEN_HEIGHT: f32 = 224.0;
/// Solid backdrop cover dimensions in world pixels: wide enough for 16:9,
/// 21:9, and 32:9 ultrawide viewports at any zoom without exposing the field
/// behind the centred 320×224 title composition.
const BACKDROP_WIDTH: f32 = 4096.0;
const BACKDROP_HEIGHT: f32 = 2048.0;
const CELL: f32 = 8.0;

/// The menus' canvas draws over the title art (`z` 90 and 91).
const MENU_Z: i32 = 92;
/// The selected row's tint.
const SELECTED: Color = Color::from_rgba(1.0, 1.0, 0.35, 1.0);

/// The reveal's art window: the decoded title mappings settle by frame 248 of
/// the transfer (oracle tape 25). Presentation only — the phase's own length is
/// the runtime's.
const TITLE_ART_APPEAR_TICKS: u32 = 248;

#[derive(Clone, Copy, PartialEq, Eq)]
enum MenuKind {
    NoSave,
    SaveOptions,
    Slots,
    EraseConfirm,
    SoundTest,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Surface {
    Black,
    SegaLogo,
    Background,
    BackgroundTransfer,
    TitleLogo,
    Subtitle,
    PressStart,
    Copyright,
}

enum VisualNode {
    Sprite(Gd<Sprite2D>),
    Rect(Gd<ColorRect>),
}

struct Visual {
    node: VisualNode,
    offset: Vector2,
    surface: Surface,
    replay: BTreeMap<u32, Gd<ImageTexture>>,
    press_cycle: Vec<Gd<ImageTexture>>,
}

/// What a menu cell belongs to: a window's frame or row, or one Sound Test
/// track's lines.
#[derive(Clone, Copy, PartialEq, Eq)]
enum MenuSurface {
    Window {
        kind: MenuKind,
        option: Option<usize>,
    },
    SoundTestTrack {
        track: usize,
    },
}

/// One 8x8 cell of a menu: a frame role or a font glyph, and where it sits
/// from the screen's centre.
struct MenuCell {
    texture: Gd<ImageTexture>,
    source: Rect2,
    offset: Vector2,
    surface: MenuSurface,
}

/// What the menus show: the view's window, its cursor and whether the Sound
/// Test owns the screen. A change of any redraws the canvas.
#[derive(Clone, Copy, PartialEq, Eq)]
struct MenuState {
    kind: Option<MenuKind>,
    cursor: usize,
    sound_test: bool,
}

/// The title's menu windows, the Sound Test's included, drawn as one canvas
/// item: every frame cell first, then every glyph over them.
#[derive(GodotClass)]
#[class(base=Node2D)]
pub(crate) struct TitleMenus {
    base: Base<Node2D>,
    frames: Vec<MenuCell>,
    glyphs: Vec<MenuCell>,
    state: Option<MenuState>,
}

#[godot_api]
impl INode2D for TitleMenus {
    fn init(base: Base<Node2D>) -> Self {
        TitleMenus {
            base,
            frames: Vec::new(),
            glyphs: Vec::new(),
            state: None,
        }
    }

    fn draw(&mut self) {
        let Some(state) = self.state else {
            return;
        };
        let draws: Vec<(Gd<ImageTexture>, Rect2, Rect2, Color)> = self
            .frames
            .iter()
            .chain(&self.glyphs)
            .filter_map(|cell| {
                let (visible, selected) = state.shows(cell.surface);
                visible.then(|| {
                    (
                        cell.texture.clone(),
                        Rect2::new(cell.offset, cell.source.size),
                        cell.source,
                        if selected { SELECTED } else { Color::WHITE },
                    )
                })
            })
            .collect();
        for (texture, dest, source, modulate) in draws {
            // Unclipped, as a `Sprite2D` draws its region.
            self.base_mut()
                .draw_texture_rect_region_ex(&texture, dest, source)
                .modulate(modulate)
                .clip_uv(false)
                .done();
        }
    }
}

impl MenuState {
    /// Whether a cell of `surface` shows, and whether its row is the
    /// cursor's.
    fn shows(self, surface: MenuSurface) -> (bool, bool) {
        match surface {
            MenuSurface::Window { kind, option } => (
                self.kind == Some(kind),
                option.is_some_and(|index| index == self.cursor),
            ),
            MenuSurface::SoundTestTrack { track } => {
                (self.sound_test && self.cursor == track, false)
            }
        }
    }
}

impl TitleMenus {
    /// Shows `state`, redrawing only when it changed.
    fn show(&mut self, state: MenuState) {
        if self.state != Some(state) {
            self.state = Some(state);
            self.base_mut().queue_redraw();
        }
    }
}

/// Nodes for the front door, over the field's own.
///
/// The nodes remain children of `Field` so the Godot scene stays untouched;
/// hiding them hands control back to the field shell without changing scenes
/// or save serialization. The flow they draw is not here: the session's
/// [`TitleView`] says which window is up, where the cursor sits and how many
/// frames the phase has run.
pub(crate) struct TitleScreen {
    visuals: Vec<Visual>,
    /// The menu windows and the Sound Test, one canvas item.
    menus: Option<Gd<TitleMenus>>,
    replay_frames: Vec<u32>,
    press_start: PressStartCycle,
}

/// The window font the menus draw with: `dialogue/menu_font.png` and where
/// each character's glyph sits on it (`menu_font::retail_glyphs`, the table
/// the camp, shop and battle windows share).
struct MenuFont {
    texture: Gd<ImageTexture>,
    glyphs: BTreeMap<char, (i32, i32)>,
}

impl TitleScreen {
    /// Builds the front door's nodes under `parent`, or `None` (reported)
    /// when the pack lacks any of its art. A failed build frees every node it
    /// had already added, so a caller that tries again leaks nothing.
    pub(crate) fn build(
        assets: &PackAssets,
        dialogue: &DialogueSet,
        palette_cycle: Option<&TitlePaletteCycle>,
        mut parent: BaseMut<'_, Field>,
    ) -> Option<TitleScreen> {
        let Some(cycle) = palette_cycle else {
            godot_error!(
                "title: CRAM replay manifest missing: {TITLE_PALETTE_CYCLE_FILE}; rebuild the pack"
            );
            return None;
        };
        let mut screen = TitleScreen {
            visuals: Vec::new(),
            menus: None,
            replay_frames: cycle.replay_frames.clone(),
            press_start: cycle.press_start.clone(),
        };
        if screen.add_nodes(&mut parent, assets, dialogue).is_none() {
            screen.dispose();
            return None;
        }
        screen.present(&TitleView {
            phase: TitlePhase::Sega,
            window: TitleWindow::None,
            cursor: 0,
            slots: [false; 3],
            ticks: 0,
            elapsed: 0,
        });
        Some(screen)
    }

    /// Every node of the front door, in draw order; `None` at the first art
    /// the pack lacks, with the nodes made before it left for the caller.
    fn add_nodes(
        &mut self,
        parent: &mut BaseMut<'_, Field>,
        assets: &PackAssets,
        dialogue: &DialogueSet,
    ) -> Option<()> {
        self.add_black(parent);
        for (relative, surface, centered, z) in [
            ("title/background.png", Surface::Background, true, 90),
            (
                "title/titlebarbgtoppart.png",
                Surface::BackgroundTransfer,
                false,
                90,
            ),
            ("title/sega_logo.png", Surface::SegaLogo, false, 91),
            ("title/title_logo.png", Surface::TitleLogo, false, 91),
            ("title/subtitle.png", Surface::Subtitle, false, 91),
            ("title/press_start.png", Surface::PressStart, false, 91),
            ("title/copyright.png", Surface::Copyright, false, 91),
        ] {
            self.add_image(parent, assets, relative, surface, centered, z)?;
        }
        let mut menus = TitleMenus::new_alloc();
        menus.set_z_index(MENU_Z);
        parent.add_child(&menus);
        self.menus = Some(menus.clone());
        let built = add_menu_art(&mut menus.bind_mut(), assets, dialogue);
        built.then_some(())
    }

    fn add_black(&mut self, parent: &mut BaseMut<'_, Field>) {
        let mut node = ColorRect::new_alloc();
        node.set_color(Color::from_rgb(0.0, 0.0, 0.0));
        node.set_size(Vector2::new(BACKDROP_WIDTH, BACKDROP_HEIGHT));
        node.set_z_index(89);
        parent.add_child(&node);
        self.visuals.push(Visual {
            node: VisualNode::Rect(node),
            offset: Vector2::new(-BACKDROP_WIDTH / 2.0, -BACKDROP_HEIGHT / 2.0),
            surface: Surface::Black,
            replay: BTreeMap::new(),
            press_cycle: Vec::new(),
        });
    }

    fn add_image(
        &mut self,
        parent: &mut BaseMut<'_, Field>,
        assets: &PackAssets,
        relative: &str,
        surface: Surface,
        centered: bool,
        z: i32,
    ) -> Option<()> {
        let image = assets.load_image(relative).or_else(|| {
            godot_error!("title: could not load image {relative}");
            None
        })?;
        let texture = ImageTexture::create_from_image(&image).or_else(|| {
            godot_error!("title: could not texture image {relative}");
            None
        })?;
        let press_cycle = if matches!(surface, Surface::PressStart) {
            press_start_cycle(&image, &self.press_start.cram_words)?
        } else {
            Vec::new()
        };
        let mut node = Sprite2D::new_alloc();
        let background = matches!(surface, Surface::Background | Surface::BackgroundTransfer);
        node.set_centered(if background { false } else { centered });
        node.set_texture(&texture);
        node.set_z_index(z);
        parent.add_child(&node);
        let offset = match surface {
            Surface::Background => screen_cell(0, 0),
            Surface::BackgroundTransfer => screen_cell(6, 0),
            Surface::SegaLogo => screen_cell(12, 11),
            Surface::TitleLogo => screen_cell(11, 3),
            Surface::Subtitle => screen_cell(5, 17),
            Surface::PressStart => screen_cell(11, 22),
            Surface::Copyright => screen_cell(12, 25),
            Surface::Black => Vector2::ZERO,
        };
        let mut replay = BTreeMap::new();
        if surface != Surface::Black {
            let file = Path::new(relative)
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default();
            for frame in &self.replay_frames {
                let rel = format!("title/replay/frame_{frame}/{file}");
                if let Some(texture) = assets.load_texture(&rel) {
                    replay.insert(*frame, texture);
                }
            }
        }
        self.visuals.push(Visual {
            node: VisualNode::Sprite(node),
            offset,
            surface,
            replay,
            press_cycle,
        });
        Some(())
    }

    pub(crate) fn reposition(&mut self, center: Vector2) {
        for visual in &mut self.visuals {
            let position = center + visual.offset;
            match &mut visual.node {
                VisualNode::Sprite(node) => node.set_position(position),
                VisualNode::Rect(node) => node.set_position(position),
            }
        }
        if let Some(menus) = self.menus.as_mut() {
            menus.set_position(center);
        }
    }

    /// One frame's view: the phases, the fade ramps, the CRAM replay and the
    /// prompt's cycle. The flow itself is the runtime's (`TitleView`); this is
    /// only what it looks like.
    pub(crate) fn present(&mut self, view: &TitleView) {
        let reveal = view.phase == TitlePhase::Reveal;
        let title_art_ready = !reveal || view.ticks >= TITLE_ART_APPEAR_TICKS;
        let sega_alpha = (view.ticks as f32 / 75.0).min(1.0);
        let press_alpha = 1.0;
        // The last CRAM replay frame reached: one lookup for every sprite.
        let replay_frame = self
            .replay_frames
            .iter()
            .copied()
            .take_while(|frame| *frame <= view.elapsed)
            .last();
        let press_index = self.press_start.index(view.elapsed);
        for visual in &mut self.visuals {
            let (visible, alpha) = match visual.surface {
                Surface::Black => (true, 1.0),
                Surface::SegaLogo => (view.phase == TitlePhase::Sega, sega_alpha),
                Surface::Background => (
                    view.phase != TitlePhase::Sega
                        && view.phase != TitlePhase::SoundTest
                        && !(reveal && !title_art_ready),
                    1.0,
                ),
                Surface::BackgroundTransfer => (reveal && !title_art_ready, 1.0),
                Surface::TitleLogo | Surface::Subtitle => (
                    (reveal && title_art_ready) || view.phase == TitlePhase::PressStart,
                    1.0,
                ),
                Surface::PressStart => (view.phase == TitlePhase::PressStart, press_alpha),
                Surface::Copyright => (view.phase == TitlePhase::PressStart, 1.0),
            };
            match &mut visual.node {
                VisualNode::Sprite(node) => {
                    if let Some(frame) = replay_frame
                        && let Some(texture) = visual.replay.get(&frame)
                    {
                        node.set_texture(texture);
                    }
                    if visible
                        && matches!(visual.surface, Surface::PressStart)
                        && let Some(index) = press_index
                        && let Some(texture) = visual.press_cycle.get(index)
                    {
                        node.set_texture(texture);
                    }
                    node.set_visible(visible);
                    node.set_modulate(Color::from_rgba(1.0, 1.0, 1.0, alpha));
                }
                VisualNode::Rect(node) => {
                    let blue = if view.phase == TitlePhase::Sega {
                        if view.ticks <= 50 {
                            0.545 + 0.13 * view.ticks as f32 / 50.0
                        } else if view.ticks < 75 {
                            0.675 * (75 - view.ticks) as f32 / 25.0
                        } else {
                            0.0
                        }
                    } else {
                        0.0
                    };
                    node.set_color(Color::from_rgb(0.0, 0.0, blue));
                    node.set_visible(visible);
                }
            }
        }
        if let Some(menus) = self.menus.as_mut() {
            menus.set_visible(true);
            menus.bind_mut().show(MenuState {
                kind: menu_kind(view),
                cursor: view.cursor,
                sound_test: view.phase == TitlePhase::SoundTest,
            });
        }
    }

    pub(crate) fn hide(&mut self) {
        for visual in &mut self.visuals {
            match &mut visual.node {
                VisualNode::Sprite(node) => node.set_visible(false),
                VisualNode::Rect(node) => node.set_visible(false),
            }
        }
        if let Some(menus) = self.menus.as_mut() {
            menus.set_visible(false);
        }
    }

    pub(crate) fn dispose(mut self) {
        self.hide();
        for visual in &mut self.visuals {
            match &mut visual.node {
                VisualNode::Sprite(node) => node.queue_free(),
                VisualNode::Rect(node) => node.queue_free(),
            }
        }
        if let Some(mut menus) = self.menus.take() {
            menus.queue_free();
        }
    }
}

/// The menu windows' art: the four front-door windows, their rows, and the
/// Sound Test's three windows and every track's lines. `false` (reported)
/// when the pack lacks the window or font art.
fn add_menu_art(menus: &mut TitleMenus, assets: &PackAssets, set: &DialogueSet) -> bool {
    let Some(window) = assets.load_image(&set.window.png) else {
        godot_error!("title: could not load window art {}", set.window.png);
        return false;
    };
    let Some(roles) = WindowTiles::cut(&window, set) else {
        godot_error!(
            "title: could not cut the window tiles from {}",
            set.window.png
        );
        return false;
    };
    menus.add_frame(&roles, MenuKind::NoSave, (13, 12, 14, 3));
    menus.add_frame(&roles, MenuKind::SaveOptions, (13, 10, 14, 7));
    menus.add_frame(&roles, MenuKind::Slots, (13, 10, 14, 7));
    menus.add_frame(&roles, MenuKind::EraseConfirm, (11, 10, 18, 6));

    let Some(font) = assets.load_image("dialogue/menu_font.png") else {
        godot_error!("title: could not load menu font dialogue/menu_font.png");
        return false;
    };
    let Some(texture) = ImageTexture::create_from_image(&font) else {
        godot_error!("title: could not texture menu font dialogue/menu_font.png");
        return false;
    };
    let font = MenuFont {
        texture,
        glyphs: psiv_frame::menu_font::retail_glyphs(),
    };
    menus.add_text(&font, MenuKind::NoSave, "START", (16, 13), 0);
    menus.add_text(&font, MenuKind::SaveOptions, "CONTINUE", (16, 11), 0);
    menus.add_text(&font, MenuKind::SaveOptions, "START", (16, 13), 1);
    menus.add_text(&font, MenuKind::SaveOptions, "ERASE DATA", (16, 15), 2);
    for slot in 0..3 {
        menus.add_text(
            &font,
            MenuKind::Slots,
            &format!("SLOT {}", slot + 1),
            (16, 11 + slot as i32 * 2),
            slot,
        );
    }
    menus.add_text(&font, MenuKind::EraseConfirm, "ARE YOU SURE?", (13, 12), 0);
    menus.add_text(&font, MenuKind::EraseConfirm, "YES", (17, 14), 0);
    menus.add_text(&font, MenuKind::EraseConfirm, "NO", (23, 14), 1);
    add_sound_test_art(menus, assets, &roles, &font);
    true
}

fn add_sound_test_art(
    menus: &mut TitleMenus,
    assets: &PackAssets,
    roles: &WindowTiles,
    font: &MenuFont,
) {
    menus.add_frame(roles, MenuKind::SoundTest, (9, 2, 22, 4));
    menus.add_text(
        font,
        MenuKind::SoundTest,
        "PRESS START TO EXIT",
        (10, 3),
        usize::MAX,
    );
    menus.add_frame(roles, MenuKind::SoundTest, (3, 18, 34, 4));
    menus.add_text(
        font,
        MenuKind::SoundTest,
        "A:PLAY   B:STOP   C:FADE",
        (8, 19),
        usize::MAX,
    );
    menus.add_frame(roles, MenuKind::SoundTest, (1, 9, 38, 6));
    let Ok(sound_test) = psiv_data::SoundTestFile::load_overlay(assets.overlay()) else {
        return;
    };
    for track in &sound_test.tracks {
        let number = format!("< {:02} >", track.index + 1);
        let surface = MenuSurface::SoundTestTrack { track: track.index };
        menus.add_glyphs(font, &number, (2, 10), surface);
        menus.add_glyphs(font, &track.title, (4, 11), surface);
        menus.add_glyphs(font, &track.composer, (27, 13), surface);
    }
}

impl TitleMenus {
    fn add_frame(&mut self, roles: &WindowTiles, kind: MenuKind, rect: (i32, i32, i32, i32)) {
        let (x, y, width, height) = rect;
        for (role, column, row) in nine_slice(width, height) {
            self.frames.push(MenuCell {
                texture: roles.atlas().clone(),
                source: roles.region(role),
                offset: Vector2::new(
                    ((x + column) as f32 * CELL) - SCREEN_WIDTH / 2.0,
                    ((y + row) as f32 * CELL) - SCREEN_HEIGHT / 2.0,
                ),
                surface: MenuSurface::Window { kind, option: None },
            });
        }
    }

    /// `text` on a menu window's row `option`, which lights with the cursor.
    fn add_text(
        &mut self,
        font: &MenuFont,
        kind: MenuKind,
        text: &str,
        cell: (i32, i32),
        option: usize,
    ) {
        let surface = MenuSurface::Window {
            kind,
            option: Some(option),
        };
        self.add_glyphs(font, text, cell, surface);
    }

    /// One cell per glyph of `text` from cell `cell` on, drawn with
    /// `surface`. A character the window font has no glyph for (a space)
    /// leaves its cell empty.
    fn add_glyphs(&mut self, font: &MenuFont, text: &str, cell: (i32, i32), surface: MenuSurface) {
        for (column, character) in text.chars().enumerate() {
            let Some(&(x, y)) = font.glyphs.get(&character) else {
                continue;
            };
            self.glyphs.push(MenuCell {
                texture: font.texture.clone(),
                source: Rect2::new(Vector2::new(x as f32, y as f32), Vector2::new(CELL, CELL)),
                offset: Vector2::new(
                    (cell.0 + column as i32) as f32 * CELL - SCREEN_WIDTH / 2.0,
                    cell.1 as f32 * CELL - SCREEN_HEIGHT / 2.0,
                ),
                surface,
            });
        }
    }
}

/// The window a [`TitleView`] shows, in this file's own surface names.
fn menu_kind(view: &TitleView) -> Option<MenuKind> {
    match view.window {
        TitleWindow::None => None,
        TitleWindow::NoSave => Some(MenuKind::NoSave),
        TitleWindow::SaveOptions => Some(MenuKind::SaveOptions),
        TitleWindow::Slots => Some(MenuKind::Slots),
        TitleWindow::EraseConfirm => Some(MenuKind::EraseConfirm),
        TitleWindow::SoundTest => Some(MenuKind::SoundTest),
    }
}

fn press_start_cycle(image: &Gd<Image>, cram_words: &[u16]) -> Option<Vec<Gd<ImageTexture>>> {
    let mut base = image.duplicate_resource();
    base.convert(Format::RGBA8);
    let (width, height) = (base.get_width(), base.get_height());
    let base_data = base.get_data();
    let base_slice = base_data.as_slice();
    let mut frame_data = base_data.clone();
    let mut frame_image = Image::new_gd();
    let mut textures = Vec::with_capacity(cram_words.len());
    for &word in cram_words {
        recolor_press_start_rgba(base_slice, frame_data.as_mut_slice(), title_cram_rgb(word));
        frame_image.set_data(width, height, false, Format::RGBA8, &frame_data);
        textures.push(ImageTexture::create_from_image(&frame_image)?);
    }
    Some(textures)
}

/// Replaces opaque `BASE_PROMPT` (`(238, 238, 65)`) pixels from `base` into
/// `out` with `rgb`, leaving every other pixel and alpha channel untouched.
fn recolor_press_start_rgba(base: &[u8], out: &mut [u8], rgb: [u8; 3]) {
    const BASE_PROMPT: [u8; 3] = [238, 238, 65];
    out.copy_from_slice(base);
    let (pixels, _) = out.as_chunks_mut::<4>();
    for pixel in pixels {
        if pixel[3] != 0 && [pixel[0], pixel[1], pixel[2]] == BASE_PROMPT {
            pixel[0] = rgb[0];
            pixel[1] = rgb[1];
            pixel[2] = rgb[2];
        }
    }
}

fn title_cram_rgb(word: u16) -> [u8; 3] {
    [
        expand_channel((word >> 1) & 7),
        expand_channel((word >> 5) & 7),
        expand_channel((word >> 9) & 7),
    ]
}

#[cfg(test)]
fn title_cram_color(word: u16) -> Color {
    let [r, g, b] = title_cram_rgb(word);
    Color::from_rgba8(r, g, b, 255)
}

fn expand_channel(level: u16) -> u8 {
    ((level << 5) | (level << 2) | (level >> 1)) as u8
}

fn screen_cell(x: i32, y: i32) -> Vector2 {
    Vector2::new(
        x as f32 * CELL - SCREEN_WIDTH / 2.0,
        y as f32 * CELL - SCREEN_HEIGHT / 2.0,
    )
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
    use super::{
        BACKDROP_HEIGHT, BACKDROP_WIDTH, PressStartCycle, recolor_press_start_rgba, screen_cell,
        title_cram_color, title_cram_rgb,
    };

    #[test]
    fn backdrop_covers_wide_viewports_while_title_cells_stay_centered() {
        // Covers 16:9 4x (480px), 21:9 ultrawide (531+px), and 32:9 super-ultrawide.
        const {
            assert!(BACKDROP_WIDTH >= 1024.0);
            assert!(BACKDROP_HEIGHT >= 512.0);
        }
        assert_eq!(
            screen_cell(0, 0),
            godot::prelude::Vector2::new(-160.0, -112.0)
        );
    }

    #[test]
    fn recolor_press_start_rgba_replaces_only_opaque_prompt_pixels() {
        let base = vec![
            238, 238, 65, 255, // opaque prompt pixel -> recoloured
            238, 238, 65, 128, // semi-transparent prompt pixel -> alpha kept
            238, 238, 65, 0, // transparent prompt pixel -> untouched
            10, 20, 30, 255, // non-prompt pixel -> untouched
        ];
        let mut out = vec![0u8; base.len()];
        recolor_press_start_rgba(&base, &mut out, title_cram_rgb(0x04CE));
        assert_eq!(
            out,
            vec![
                255, 219, 73, 255, //
                255, 219, 73, 128, //
                238, 238, 65, 0, //
                10, 20, 30, 255,
            ]
        );
    }

    #[test]
    fn press_start_cycle_uses_manifest_phase_and_table_length() {
        let retail = PressStartCycle {
            main_frame_offset: 93,
            step_frames: 4,
            cram_words: vec![0; 32],
        };
        assert_eq!(retail.index(500), Some(5));
        assert_eq!(retail.index(550), Some(18));
        assert_eq!(retail.index(600), Some(30));

        let color = title_cram_color(0x0EEE);
        assert_eq!(
            (color.r8(), color.g8(), color.b8(), color.a8()),
            (255, 255, 255, 255)
        );
        let dim = title_cram_color(0x04CE);
        assert_eq!(
            (dim.r8(), dim.g8(), dim.b8(), dim.a8()),
            (255, 219, 73, 255)
        );
    }
}
