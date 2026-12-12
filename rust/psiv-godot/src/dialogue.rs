//! The dialogue window: the cartridge's message box, drawn from the pack.
//!
//! The node draws and nothing else. Every rule — the byte walk, the open
//! animation's frame count, the typewriter clock, the choices, the flags —
//! lives in `psiv-runtime`'s dialogue runner, which hands this node a
//! [`DialogueView`] once per frame, and what the box draws where for that view
//! is the engine-free renderer's draw list (`psiv_frame::dialogue`). The node
//! keeps the art as textures: the nine frame tiles, the pack's glyph strip,
//! the portraits each entry asks for, the byte-verified retail scroll-arrow
//! sprite and the YES/NO window's font and cursor.

use std::collections::{BTreeMap, HashMap};

use godot::classes::{INode2D, ImageTexture, Node2D};
use godot::prelude::*;

use psiv_data::DialogueSet;
use psiv_frame::dialogue::{Art, Blit, DialogueLayout};
use psiv_runtime::DialogueView;

use crate::pack_assets::PackAssets;
use crate::window_chrome::{OVERLAY_Z_INDEX, Quad, WindowTiles, draw_quads, init_overlay_node};

/// Above the field, above the party, above anything a later overlay adds.
/// The field window surface; opaque screen covers sit above it.
pub(crate) const Z_INDEX: i32 = OVERLAY_Z_INDEX;

mod choice;

// The pack, made drawable
// ---------------------------------------------------------------------------

/// The dialogue pack's art as textures, and the layout that says where it
/// goes, copied out of [`DialogueSet`] so the node never borrows it -- the
/// same shape as `SpriteStrip` in `view.rs`.
struct WindowView {
    layout: DialogueLayout,
    /// The nine frame roles, pre-flipped.
    tiles: WindowTiles,
    font: Gd<ImageTexture>,
    /// The extracted 2x1 hardware sprite.
    arrow: Gd<ImageTexture>,
    /// Portrait id -> its PNG, pack-root-relative.
    portrait_pngs: BTreeMap<u8, String>,
}

impl WindowView {
    fn build(assets: &PackAssets, set: &DialogueSet) -> Option<WindowView> {
        let layout = match DialogueLayout::new(set) {
            Ok(layout) => layout,
            Err(error) => {
                godot_error!("dialogue: {error}");
                return None;
            }
        };
        let strip = assets.load_image(&set.window.png)?;
        Some(WindowView {
            layout,
            tiles: WindowTiles::cut(&strip, set)?,
            font: assets.load_texture(&set.font.png)?,
            arrow: assets.load_texture(&set.trees.window.scroll_arrow.png)?,
            portrait_pngs: set
                .portraits
                .portraits
                .iter()
                .map(|p| (p.id, p.png.clone()))
                .collect(),
        })
    }
}

// ---------------------------------------------------------------------------
// The node
// ---------------------------------------------------------------------------

/// The message box. `Field` owns one, hands it the runtime's view every frame,
/// and the runtime owns everything else.
#[derive(GodotClass)]
#[class(base=Node2D)]
pub(crate) struct DialogueWindow {
    base: Base<Node2D>,
    view: Option<WindowView>,
    portraits: HashMap<u8, Gd<ImageTexture>>,
    pack_assets: PackAssets,
    /// What the runtime says to draw this frame; `None` with no window up.
    snapshot: Option<DialogueView>,
    choice_view: Option<choice::ChoiceView>,
}

#[godot_api]
impl INode2D for DialogueWindow {
    fn init(base: Base<Node2D>) -> Self {
        DialogueWindow {
            base,
            view: None,
            portraits: HashMap::new(),
            pack_assets: PackAssets::default(),
            snapshot: None,
            choice_view: None,
        }
    }

    fn ready(&mut self) {
        init_overlay_node(&mut self.base_mut());
    }

    fn physics_process(&mut self, _delta: f64) {
        if self.snapshot.is_none() {
            return;
        }
        // Placing moves the node; what it draws changes only with the view.
        self.place();
    }

    fn draw(&mut self) {
        let Some(quads) = self.draw_list() else {
            return;
        };
        draw_quads(&mut self.base_mut(), &quads);
    }
}

impl DialogueWindow {
    /// Hands the window the pack's art. Until this is called it can only
    /// complain.
    pub(crate) fn configure(&mut self, assets: &PackAssets, set: &DialogueSet) {
        self.pack_assets = assets.clone();
        self.choice_view = choice::ChoiceView::build(assets, set);
        match WindowView::build(assets, set) {
            Some(view) => {
                self.view = Some(view);
                self.base_mut().queue_redraw();
            }
            None => {
                godot_error!(
                    "dialogue: window or font art failed to load from {}",
                    assets.display_root()
                );
            }
        }
    }

    /// Takes this frame's runtime view. `None` hides the window.
    pub(crate) fn set_view(&mut self, snapshot: Option<DialogueView>) {
        if let Some(portrait) = snapshot.as_ref().and_then(|view| view.portrait) {
            self.cache_portrait(portrait);
        }
        let visible = snapshot.is_some();
        let changed = self.snapshot != snapshot;
        self.snapshot = snapshot;
        self.base_mut().set_visible(visible);
        if changed {
            self.base_mut().queue_redraw();
        }
    }

    /// Puts the node where the box belongs on screen: its place in the
    /// Genesis frame (`DialogueLayout::origin`). The 320x224 retail surface is
    /// centred in whatever viewport the renderer has (the same rule the
    /// cutscene panel layer uses), and the box sits at its retail coordinates
    /// inside that surface — anchoring to the viewport instead drifts the box
    /// downward whenever the viewport is taller than the 3x surface, which the
    /// oracle pairs caught as a ~21-pixel error.
    fn place(&mut self) {
        let Some((x, y)) = self.view.as_ref().map(|view| view.layout.origin()) else {
            return;
        };
        let origin = crate::retail_surface::surface_origin(
            self.base().get_canvas_transform().affine_inverse(),
            self.base().get_viewport_rect(),
        );
        let position = origin + Vector2::new(x as f32, y as f32);
        self.base_mut().set_position(position);
    }

    /// Everything to draw this frame: the engine-free draw list, each blit
    /// on its texture.
    fn draw_list(&self) -> Option<Vec<Quad>> {
        let view = self.view.as_ref()?;
        let snapshot = self.snapshot.as_ref()?;
        let list = view.layout.draw_list(snapshot);
        for ch in &list.missing_glyphs {
            // Load-time validation proves every retail character has a
            // glyph, so this is a pack defect if it happens.
            godot_error!("dialogue: no glyph for {ch:?}");
        }
        Some(
            list.blits
                .iter()
                .filter_map(|blit| self.quad(view, blit))
                .collect(),
        )
    }

    /// `blit` on its texture, or `None` for art the node does not hold (a
    /// portrait that failed to load, a YES/NO window the pack lacks).
    fn quad(&self, view: &WindowView, blit: &Blit) -> Option<Quad> {
        let rect = |r: psiv_frame::Rect| {
            Rect2::new(
                Vector2::new(r.x as f32, r.y as f32),
                Vector2::new(r.width as f32, r.height as f32),
            )
        };
        let dest = rect(blit.dest());
        let texture = match blit.art {
            Art::Window(role) => return Some(view.tiles.quad(role, dest)),
            Art::Font => view.font.clone(),
            Art::Portrait(id) => self.portraits.get(&id)?.clone(),
            Art::ScrollArrow => view.arrow.clone(),
            Art::MenuFont => self.choice_view.as_ref()?.font().clone(),
            Art::ChoiceCursor => self.choice_view.as_ref()?.cursor().clone(),
        };
        Some(Quad {
            texture,
            dest,
            src: rect(blit.src),
        })
    }

    /// The portraits shown so far (#92), at most every portrait in the pack.
    pub(crate) fn cache_report(&self) -> crate::named_caches::CacheReport {
        crate::named_caches::CacheReport::textures(
            "dialogue_portraits",
            self.portraits.values(),
            self.view
                .as_ref()
                .map_or(0, |view| view.portrait_pngs.len()),
        )
    }

    /// Loads the portrait an entry needs the first time a view asks for it,
    /// and keeps it: the cache holds only portraits already shown, never more
    /// than the pack's (`cache_report`).
    fn cache_portrait(&mut self, id: u8) {
        if self.portraits.contains_key(&id) {
            return;
        }
        let Some(png) = self
            .view
            .as_ref()
            .and_then(|view| view.portrait_pngs.get(&id))
            .cloned()
        else {
            godot_error!("dialogue: portrait {id} is not in the pack");
            return;
        };
        match self.pack_assets.load_texture(&png) {
            Some(texture) => {
                self.portraits.insert(id, texture);
            }
            None => {
                godot_error!(
                    "dialogue: portrait art {png} failed to load from {}",
                    self.pack_assets.display_root()
                );
            }
        }
    }
}
