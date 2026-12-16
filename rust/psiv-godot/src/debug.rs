mod house;

pub(crate) use house::check_probe_captures;

use super::*;
use crate::debug_config::{self, DebugVar};
use psiv_frame::harness::{
    PendingCapture, TapeObservation, format_debug_state, observed_battle_menu, play_observation,
};

/// The picture `node`'s viewport shows, read back once; `None` while the
/// viewport has no picture.
fn viewport_image<T>(node: &Gd<T>) -> Option<Gd<godot::classes::Image>>
where
    T: Inherits<godot::classes::Node>,
{
    node.upcast_ref::<godot::classes::Node>()
        .get_viewport()?
        .get_texture()?
        .get_image()
}

/// Saves the picture `node`'s viewport shows to `path` as a PNG: used by the
/// sessionless mod error screen (`mod_ui/error_screen.rs`). `None` while the
/// viewport has no picture.
pub(crate) fn save_viewport_png<T>(node: &Gd<T>, path: &str) -> Option<godot::global::Error>
where
    T: Inherits<godot::classes::Node>,
{
    Some(viewport_image(node)?.save_png(path))
}

/// Guard-checked session-boundary observation for [`crate::tape_feed::TapeFeed`].
///
/// Returns `None` unless `native_tape_enabled` is true (`PSIV_NATIVE_TAPE=1`)
/// and the presentation state is not currently mutably borrowed; no method here
/// can advance a session.
pub(crate) fn guarded_tape_observation(
    native_tape_enabled: bool,
    harness: &HarnessStepper,
    session: Option<&Session>,
    presenter: &SharedPresentation,
) -> Option<TapeObservation> {
    if !native_tape_enabled {
        return None;
    }
    let presenter = presenter.try_borrow().ok()?;
    Some(harness.tape_observation(session, &presenter))
}

impl Field {
    /// Read-only session-boundary observation for [`crate::tape_feed::TapeFeed`]:
    /// consumed gameplay frames, last pad byte, ordinary camp `SAVE` acks,
    /// title/session mode, and presentation shell tick. Returns `None` unless
    /// `PSIV_NATIVE_TAPE=1`; no method here can advance a session.
    pub(crate) fn tape_observation_probe(&self) -> Option<TapeObservation> {
        guarded_tape_observation(
            debug_config::is_one(DebugVar::NativeTape),
            &self.harness,
            self.session.as_ref(),
            &self.presenter,
        )
    }

    /// The exact bytes the normal save writer would persist now, observed
    /// only at the replay boundary and without writing a slot.
    pub(super) fn slot_bytes_probe(&self, slot: i32) -> PackedByteArray {
        if !debug_config::is_one(DebugVar::NativeTape) {
            return PackedByteArray::new();
        }
        let Some(runtime) = self.runtime() else {
            godot_error!("native tape slot probe: runtime absent");
            return PackedByteArray::new();
        };
        let Ok(slot) = usize::try_from(slot) else {
            godot_error!("native tape slot probe: invalid slot {slot}");
            return PackedByteArray::new();
        };
        match runtime.slot_bytes(slot) {
            Ok(bytes) => PackedByteArray::from(bytes),
            Err(error) => {
                godot_error!("native tape slot probe: {error}");
                PackedByteArray::new()
            }
        }
    }

    /// What owns the session now (`Session::activity`), by name: the state
    /// `tools/native/native_tape.gd` tags each memory sample with, so the #92
    /// check compares Godot's memory between like states. Empty unless
    /// `PSIV_DEBUG_ROUTE=1`, or before the session exists.
    pub(super) fn activity_probe(&self) -> GString {
        if !debug_config::is_one(DebugVar::Route) {
            return GString::new();
        }
        self.session.as_ref().map_or_else(GString::new, |session| {
            GString::from(session.activity().name())
        })
    }

    /// The tape driver's memory bracket (#92): puts the session at the title
    /// through the session's own front door (`Session::start_title`, the call
    /// a defeat's fade ends on), so the driver can load a save through the
    /// ordinary CONTINUE before and after a replay in the same process.
    /// `false` (and nothing done) unless `PSIV_NATIVE_TAPE=1`, without a
    /// session, or while the title is already up.
    pub(super) fn return_to_title_probe(&mut self) -> bool {
        if !debug_config::is_one(DebugVar::NativeTape) {
            return false;
        }
        let Some(session) = self.session.as_mut() else {
            return false;
        };
        if session.title().is_some() {
            return false;
        }
        session.start_title();
        let effects = self
            .presenter
            .borrow_mut()
            .take_down_for_title_for_session(session);
        let restored = effects.title_restored;
        self.apply_host_effects(effects);
        if restored {
            self.sync_viewport();
            godot_print!("native tape: title restored for a memory probe");
        }
        restored
    }

    /// The extension's counted heap (`rust_heap.rs`): live bytes, live
    /// allocations, allocations ever made. Empty unless `PSIV_NATIVE_TAPE=1`.
    pub(super) fn rust_heap_probe(&self) -> PackedInt64Array {
        let mut values = PackedInt64Array::new();
        if debug_config::is_one(DebugVar::NativeTape) {
            for value in crate::rust_heap::snapshot() {
                values.push(i64::try_from(value).unwrap_or(i64::MAX));
            }
        }
        values
    }

    /// The shell's first-use caches by name (`named_caches.rs`), as JSON:
    /// `{name: {entries, textures, nodes, other_objects, bytes, ceiling}}`.
    /// Empty unless `PSIV_NATIVE_TAPE=1`.
    pub(super) fn named_caches_probe(&self) -> GString {
        if !debug_config::is_one(DebugVar::NativeTape) {
            return GString::new();
        }
        let mut reports = Vec::new();
        reports.extend(self.stage_plane.cache_reports());
        reports.extend(self.window_plane.cache_reports());
        use crate::named_caches::CacheReport;
        reports.push(CacheReport::textures(
            "field_plane",
            self.field_plane.texture().into_iter(),
            1,
        ));
        // Node pools made on first use and reused: one node per entry.
        reports.extend([
            CacheReport::pool(
                "letterbox_bars",
                self.viewport_mask.len(),
                0,
                crate::LETTERBOX_BARS,
            ),
            CacheReport::pool(
                "transition_rects",
                self.game_overlays.transition_count(),
                0,
                psiv_frame::transitions::WIPE_RECTS,
            ),
            CacheReport::pool(
                "poison_flash",
                usize::from(self.poison_flash_node().is_some()),
                0,
                1,
            ),
        ]);
        let map: serde_json::Map<String, serde_json::Value> = reports
            .iter()
            .map(|report| (report.name.to_owned(), report.to_json()))
            .collect();
        GString::from(serde_json::Value::Object(map).to_string().as_str())
    }

    /// Read-only observation for input-driven native regression routes.
    pub(super) fn play_probe(&self) -> GString {
        if !debug_config::is_one(DebugVar::Route) {
            return GString::new();
        }
        let Some(session) = self.session.as_ref() else {
            return GString::new();
        };
        let presenter = self.presenter.borrow();
        let battle =
            observed_battle_menu(session, &presenter, self.stage_plane.stage_child_count());
        let Some(state) = play_observation(
            session,
            &presenter,
            self.poison_flash_node()
                .is_some_and(|node| node.is_visible()),
            self.stage_plane.text_visible(),
            battle,
        ) else {
            return GString::new();
        };
        GString::from(state.to_string().as_str())
    }

    /// Current patched collision and doorway areas; never moves the party.
    pub(super) fn walk_probe(&self) -> GString {
        if !debug_config::is_one(DebugVar::Route) {
            return GString::new();
        }
        let Some(rt) = self.runtime() else {
            return GString::new();
        };
        let map = rt.map();
        let data = serde_json::json!({
            "width": map.width(), "height": map.height(),
            "walkable": (0..map.height()).map(|y| (0..map.width()).map(|x| map.is_walkable(psiv_core::Cell::new(x, y))).collect::<Vec<_>>()).collect::<Vec<_>>(),
            "warps": map.warps().iter().map(|w| [w.source.x, w.source.y, w.source.width, w.source.height]).collect::<Vec<_>>(),
        });
        GString::from(data.to_string().as_str())
    }

    /// Read-only `FieldCanvas` diagnostics: node name, visibility, viewport,
    /// texture size, upload/skip counts, refusal error, cache stats, and
    /// canvas-local placed sprite rects. Empty unless `PSIV_DEBUG_ROUTE=1`.
    pub(super) fn field_canvas_probe(&self) -> GString {
        if !debug_config::is_one(DebugVar::Route) {
            return GString::new();
        }
        let canvas = self.field_plane.canvas();
        let stats = canvas.stats();
        let viewport = canvas.viewport().map(|vp| {
            serde_json::json!({
                "origin": [vp.origin().0, vp.origin().1],
                "width": vp.width(),
                "height": vp.height(),
            })
        });
        let sprites: Vec<_> = canvas
            .sprites()
            .iter()
            .map(|sprite| {
                let (kind, slot) = match sprite.object {
                    psiv_frame::field::FieldObject::Leader => ("leader", None),
                    psiv_frame::field::FieldObject::Follower(slot) => ("follower", Some(slot)),
                    psiv_frame::field::FieldObject::Vehicle => ("vehicle", None),
                    psiv_frame::field::FieldObject::Object(slot) => ("object", Some(slot)),
                    psiv_frame::field::FieldObject::RewrittenObject(slot) => {
                        ("rewritten_object", Some(slot))
                    }
                    psiv_frame::field::FieldObject::EclipseTorch(slot) => {
                        ("eclipse_torch", Some(slot))
                    }
                    psiv_frame::field::FieldObject::Temporary(slot) => ("temporary", Some(slot)),
                    psiv_frame::field::FieldObject::TemporaryPlatform(slot) => {
                        ("temporary_platform", Some(slot))
                    }
                };
                serde_json::json!({
                    "kind": kind,
                    "slot": slot,
                    "sheet": sprite.sheet,
                    "frame": sprite.frame,
                    "rect": [sprite.rect.x, sprite.rect.y, sprite.rect.width, sprite.rect.height],
                })
            })
            .collect();
        let report = serde_json::json!({
            "node": crate::field_canvas::FIELD_CANVAS_NODE_NAME,
            "visible": self.field_plane.sprite().is_some_and(|node| node.is_visible_in_tree()),
            "map_visible": canvas.map_visible(),
            "viewport": viewport,
            "texture_size": self.field_plane.texture_size().map(|(w, h)| [w, h]),
            "uploads": self.field_plane.uploads(),
            "skipped_uploads": self.field_plane.skipped_uploads(),
            "last_error": self.field_plane.last_error(),
            "stats": {
                "cached_map_id": stats.cached_map_id,
                "cached_map_pictures": stats.cached_map_pictures,
                "cached_map_bytes": stats.cached_map_bytes,
                "cached_strips": stats.cached_strips,
                "cached_strip_bytes": stats.cached_strip_bytes,
                "buffer_bytes": stats.buffer_bytes,
                "map_decodes": stats.map_decodes,
                "strip_decodes": stats.strip_decodes,
                "base_redraws": stats.base_redraws,
                "frame_redraws": stats.frame_redraws,
                "frame_reuses": stats.frame_reuses,
                "invalidations": stats.invalidations,
            },
            "sprites": sprites,
        });
        GString::from(report.to_string().as_str())
    }

    /// True when the live `FieldCanvas` `Sprite2D` texture bytes match
    /// `FieldCanvas::rgba()` (live renderer only; dummy headless retains the
    /// initial image). False unless `PSIV_DEBUG_ROUTE=1`.
    pub(super) fn field_upload_matches_probe(&self) -> bool {
        debug_config::is_one(DebugVar::Route) && self.field_plane.upload_matches()
    }

    /// Current `FieldCanvas` straight-alpha RGBA8 bytes (`width * height * 4`),
    /// empty unless `PSIV_DEBUG_ROUTE=1` or when no valid frame is held.
    pub(super) fn field_canvas_rgba_probe(&self) -> PackedByteArray {
        if !debug_config::is_one(DebugVar::Route) {
            return PackedByteArray::new();
        }
        PackedByteArray::from(self.field_plane.canvas().rgba())
    }
}

impl Field {
    /// Queries and executes any capture due immediately **before**
    /// `begin_tick(T)` (`T = presenter.tick() + 1`), sharing one state report
    /// and one viewport texture readback across all coinciding paths.
    pub(super) fn capture_pending_before_tick(&mut self) {
        let capture = self.session.as_ref().and_then(|session| {
            self.harness
                .take_pending_capture(session, &self.presenter.borrow())
        });
        if let Some(capture) = capture {
            self.execute_pending_capture(&capture);
        }
    }

    fn execute_pending_capture(&mut self, capture: &PendingCapture) {
        let house = debug_config::present(DebugVar::HouseAnswer);
        if capture
            .emit_states(
                |tick| {
                    let session = self.session.as_ref().ok_or(())?;
                    let presenter = self.presenter.borrow();
                    format_debug_state(session, &presenter, tick).ok_or(())
                },
                |path, report| {
                    if house {
                        return house::write_new(path.as_ref(), report.as_bytes()).map_err(
                            |error| {
                                godot_error!("debug: runtime state failed: {error}");
                            },
                        );
                    }
                    match std::fs::write(path, report) {
                        Ok(()) => godot_print!("debug: runtime state -> {path}"),
                        Err(error) => {
                            godot_error!("debug: runtime state failed: {error}");
                        }
                    }
                    Ok(())
                },
            )
            .is_err()
        {
            godot_error!(
                "debug: no matching runtime state for capture tick {}",
                capture.tick
            );
            if house {
                self.base().get_tree().quit_ex().exit_code(2).done();
                return;
            }
        }
        if !capture.shot_paths.is_empty() && !capture.on_title && self.battle_presentation_active()
        {
            godot_print!(
                "debug: overlay clocks at tick {}: {:?}",
                capture.tick,
                self.presenter.borrow().stage().overlay_clocks()
            );
        }
        let title_ticks = if capture.on_title {
            self.session
                .as_ref()
                .and_then(Session::title)
                .map_or(0, |view| view.ticks)
        } else {
            0
        };
        let result = capture.emit_shots(
            || viewport_image(&self.to_gd()).ok_or_else(|| "missing viewport image".to_owned()),
            |path, image| {
                if house {
                    return house::capture(path, image);
                }
                let err = image.save_png(path);
                if capture.on_title {
                    godot_print!(
                        "debug: title screenshot -> {path} ({err:?}, anim_tick={}, title_ticks={title_ticks})",
                        capture.tick
                    );
                } else {
                    godot_print!("debug: screenshot -> {path} ({err:?})");
                }
                Ok(())
            },
        );
        if house && let Err(error) = result {
            godot_error!("debug: screenshot failed: {error}");
            self.base().get_tree().quit_ex().exit_code(2).done();
        }
    }
}
