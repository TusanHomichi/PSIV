//! Single reusable nearest-filter `Sprite2D` upload bridge over
//! [`psiv_frame::window_plane::WindowPlane`].
//!
//! Replaces the six prior Godot `z = 1000` window classes (`DialogueWindow`,
//! `CampMenu`, `ShopWindow`, `DestinationScreen`, `WorldMapScreen`,
//! `JobBoardScreen`), `WindowLayer`, and the GPU `WINDOW_LINE_SHADER` with one
//! nearest-filtered 320×224 texture anchored at the retail surface origin.

use godot::classes::Sprite2D;
use godot::classes::canvas_item::TextureFilter;
use godot::prelude::*;

use psiv_data::DialogueSet;
use psiv_frame::palette::CramState;
use psiv_frame::window_plane::{
    WindowLineFault, WindowLineOverrides, WindowPlane, WindowPlaneDiagnostics, is_window_line,
};
use psiv_runtime::Session;

use crate::Field;
use crate::debug_config::{self, DebugVar};
use crate::named_caches::CacheReport;
use crate::pack_assets::PackAssets;
use crate::plane::{OVERLAY_Z_INDEX, PlaneTexture, sheet};

/// Node name for the single `z = 1000` window-plane `Sprite2D` under `Field`.
pub(crate) const WINDOW_PLANE_NODE_NAME: &str = "WindowPlane";

/// Reusable `WindowPlane` + single Godot `Sprite2D`/`PlaneTexture` host state.
#[derive(Default)]
pub(crate) struct WindowPlaneHost {
    plane: WindowPlane,
    overrides: WindowLineOverrides,
    sprite: Option<Gd<Sprite2D>>,
    texture: PlaneTexture,
    sprite_bound: bool,
}

impl WindowPlaneHost {
    /// Allocates and stores the single nearest-filter `z = 1000` `Sprite2D`
    /// child, returning a handle for `Field` to attach to the scene tree.
    pub(crate) fn alloc_sprite(&mut self) -> Gd<Sprite2D> {
        let mut sprite = Sprite2D::new_alloc();
        sprite.set_name(WINDOW_PLANE_NODE_NAME);
        sprite.set_centered(false);
        sprite.set_z_index(OVERLAY_Z_INDEX);
        sprite.set_z_as_relative(false);
        sprite.set_texture_filter(TextureFilter::NEAREST);
        sprite.set_visible(false);
        let handle = sprite.clone();
        self.sprite = Some(sprite);
        self.sprite_bound = false;
        handle
    }

    /// Loads or reloads window art from `assets` (preserving Godot's mod image
    /// decoder) and invalidates any previously uploaded texture.
    pub(crate) fn configure(&mut self, assets: &PackAssets, set: &DialogueSet) {
        let diagnostics = self.plane.configure(set, assets.overlay(), |path| {
            sheet(assets.load_image(path)?)
        });
        log_diagnostics(&diagnostics);
        self.texture.invalidate();
        if let Some(sprite) = self.sprite.as_mut() {
            sprite.set_visible(false);
        }
    }

    /// Hides the window sprite while battle owns the viewport, keeping loaded
    /// pack art warm for return to the field.
    pub(crate) fn hide(&mut self) {
        if let Some(sprite) = self.sprite.as_mut() {
            sprite.set_visible(false);
        }
    }

    /// Hides the window sprite and drops transient modal caches (for title
    /// return or session teardown).
    pub(crate) fn hide_and_clear_transient(&mut self) {
        self.plane.clear_transient();
        self.texture.invalidate();
        self.hide();
    }

    /// Repositions the visible window sprite to `origin` (`surface_top_left`).
    pub(crate) fn place(&mut self, origin: Vector2) {
        if let Some(sprite) = self.sprite.as_mut()
            && sprite.is_visible()
            && (sprite.get_position() - origin).length_squared() > 1e-6
        {
            sprite.set_position(origin);
        }
    }

    /// Synchronizes the composed 320×224 plane against `&Session` and
    /// `&CramState`, uploading only when pixels changed.
    pub(crate) fn sync(
        &mut self,
        session: &Session,
        cram: &CramState,
        assets: &PackAssets,
        origin: Option<Vector2>,
    ) {
        let result = self.plane.sync(session, cram, &self.overrides, |path| {
            sheet(assets.load_image(path)?)
        });
        log_diagnostics(&result.diagnostics);
        let texture = self.texture.sync(result.status, "window_plane");
        match texture {
            Some(texture) => {
                if let Some(sprite) = self.sprite.as_mut() {
                    if !self.sprite_bound {
                        sprite.set_texture(&texture);
                        self.sprite_bound = true;
                    }
                    if let Some(origin) = origin
                        && (sprite.get_position() - origin).length_squared() > 1e-6
                    {
                        sprite.set_position(origin);
                    }
                    if !sprite.is_visible() {
                        sprite.set_visible(true);
                    }
                }
            }
            None => {
                if let Some(sprite) = self.sprite.as_mut()
                    && sprite.is_visible()
                {
                    sprite.set_visible(false);
                }
            }
        }
    }

    /// Verification probe matching `FieldPlane::upload_matches`: compares the
    /// live GPU texture image against the CPU RGBA8 buffer.
    pub(crate) fn upload_matches(&self) -> bool {
        self.sprite
            .as_ref()
            .filter(|node| node.is_visible_in_tree())
            .and_then(|node| node.get_texture())
            .and_then(|texture| texture.get_image())
            .is_some_and(|image| image.get_data().as_slice() == self.plane.rgba())
    }

    /// Named-cache reports for the #92 memory bracket: CPU-only dialogue
    /// portrait entries and the single reusable `window_plane` GPU texture.
    pub(crate) fn cache_reports(&self) -> [CacheReport; 2] {
        let (entries, ceiling) = self.plane.portrait_cache();
        [
            CacheReport {
                name: "dialogue_portraits",
                entries,
                textures: 0,
                nodes: 0,
                other_objects: 0,
                bytes: 0,
                ceiling,
            },
            CacheReport::textures("window_plane", self.texture.texture().into_iter(), 1),
        ]
    }
}

fn log_diagnostics(diagnostics: &WindowPlaneDiagnostics) {
    for warning in &diagnostics.warnings {
        godot_warn!("{warning}");
    }
    for error in &diagnostics.errors {
        godot_error!("{error}");
    }
}

fn parse_window_line(caller: &str, line: i32) -> Option<usize> {
    let Some(line) = usize::try_from(line).ok().filter(|&line| line < 4) else {
        godot_error!("{caller}: {line} is not a CRAM line");
        return None;
    };
    if !is_window_line(line) {
        godot_error!("{caller}: no window draws on line {line}");
        return None;
    }
    Some(line)
}

#[godot_api(secondary)]
impl Field {
    /// Evaluation only (`PSIV_DEBUG_ROUTE=1`): draws the window art on CRAM
    /// `line` in `words` (sixteen CRAM words) instead of the live CRAM's, or
    /// in the live CRAM's again when `words` is empty. Nothing else reads it.
    #[func]
    fn debug_window_line(&mut self, line: i32, words: PackedInt32Array) -> bool {
        if !debug_config::is_one(DebugVar::Route) {
            return false;
        }
        let Some(line) = parse_window_line("debug_window_line", line) else {
            return false;
        };
        let slice = words.as_slice();
        self.window_plane.overrides.live[line] = if slice.is_empty() {
            None
        } else {
            let Ok(live) = <[i32; 16]>::try_from(slice) else {
                godot_error!("debug_window_line takes sixteen words, not {}", slice.len());
                return false;
            };
            let mut drawn = [0u16; 16];
            for (word, &value) in drawn.iter_mut().zip(&live) {
                let Ok(value) = u16::try_from(value) else {
                    godot_error!("debug_window_line: {value} is not a CRAM word");
                    return false;
                };
                *word = value;
            }
            Some(drawn)
        };
        self.sync_window_plane();
        true
    }

    /// Evaluation only (`PSIV_DEBUG_ROUTE=1`): hides or shows window-art layers
    /// bound to CRAM `line` so palette probes can measure the exact line
    /// footprint independently on the GPU framebuffer.
    #[func]
    fn debug_window_hide_line(&mut self, line: i32, hidden: bool) -> bool {
        if !debug_config::is_one(DebugVar::Route) {
            return false;
        }
        let Some(line) = parse_window_line("debug_window_hide_line", line) else {
            return false;
        };
        self.window_plane.overrides.hidden_lines[line] = hidden;
        self.sync_window_plane();
        true
    }

    /// Evaluation only (`PSIV_DEBUG_ROUTE=1`): injects or clears a controlled
    /// wrong-binding fault (`"unbind"`, `"rebind"`, or `""`/`"none"` to clear)
    /// for negative-control palette checks.
    #[func]
    fn debug_window_fault(&mut self, kind: GString, line: i32, target: i32) -> bool {
        if !debug_config::is_one(DebugVar::Route) {
            return false;
        }
        let kind_str = kind.to_string();
        let fault = match kind_str.as_str() {
            "" | "none" => None,
            "unbind" => {
                let Some(line) = parse_window_line("debug_window_fault", line) else {
                    return false;
                };
                Some(WindowLineFault::UnbindLine(line))
            }
            "rebind" => {
                let Some(from) = parse_window_line("debug_window_fault", line) else {
                    return false;
                };
                let Some(to) = parse_window_line("debug_window_fault", target) else {
                    return false;
                };
                if from == to {
                    godot_error!("debug_window_fault: rebind target equals source line {from}");
                    return false;
                }
                Some(WindowLineFault::RebindLine { from, to })
            }
            other => {
                godot_error!("debug_window_fault: unknown fault {other:?}");
                return false;
            }
        };
        self.window_plane.overrides.debug_fault = fault;
        self.sync_window_plane();
        true
    }

    /// Evaluation only (`PSIV_DEBUG_ROUTE=1`): true when the live `WindowPlane`
    /// GPU texture image matches the CPU RGBA8 buffer.
    #[func]
    fn debug_window_upload_matches(&self) -> bool {
        debug_config::is_one(DebugVar::Route) && self.window_plane.upload_matches()
    }
}

impl Field {
    /// Synchronizes the single `z = 1000` window plane from `&Session` and
    /// `&PresentationState::cram()` without advancing any simulation clock.
    pub(crate) fn sync_window_plane(&mut self) {
        if self.battle_field_visibility.is_some() || self.battle_presentation_active() {
            self.window_plane.hide();
            return;
        }
        let Some(session) = self.session.as_ref() else {
            self.window_plane.hide_and_clear_transient();
            return;
        };
        let origin = self.surface_top_left();
        let state = self.presenter.borrow();
        self.window_plane
            .sync(session, state.cram(), &self.pack_assets, origin);
    }

    /// Repositions the visible window plane to match the current camera origin.
    pub(crate) fn place_window_plane(&mut self) {
        if let Some(origin) = self.surface_top_left() {
            self.window_plane.place(origin);
        }
    }
}
