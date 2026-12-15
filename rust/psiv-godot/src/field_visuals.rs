//! Per-frame field presentation coordination: CRAM/backdrop sync,
//! map load diagnostics, per-simulation observation handoff, and `FieldCanvas`
//! upload orchestration.

use godot::prelude::*;

use super::{Field, Session};

impl Field {
    /// Reports any runtime map-effect diagnostics on map entry, refresh, scene
    /// reload, or hot-reload. Field plane restoration already ran in
    /// [`psiv_frame::presenter::PresentationState`].
    pub(crate) fn prepare_field_map(&mut self) {
        self.sync_leader_char();
        let Some(runtime) = self.session.as_ref().map(Session::runtime) else {
            return;
        };
        let id = runtime.map_id().0;
        let fx = runtime.map_effects();
        for skipped in &runtime.map_updates().unsupported {
            godot_warn!(
                "map {id:#05x}: update {:#04x} requires {} (#41)",
                skipped.index,
                skipped.missing
            );
        }
        if fx.unresolved_layout_writes > 0 {
            godot_warn!(
                "map {id:#05x}: {} layout write(s) active but unresolved - collision/visual patch pending pack support",
                fx.unresolved_layout_writes
            );
        }
        if fx.undecoded_entries > 0 {
            godot_print!(
                "map {id:#05x}: {} undecoded effect entr(ies) - possibly incompletely patched",
                fx.undecoded_entries
            );
        }
        if fx.variant.is_some() {
            godot_print!("map {id:#05x}: layout variant active");
        }
    }

    /// Syncs camera, `FieldCanvas` upload, `StagePlane`, `WindowPlane`,
    /// letterbox and transitions once for the current observed simulation step.
    pub(super) fn sync_visuals(&mut self) {
        self.sync_leader_char();
        let Some(camera_position) = self.runtime().map(|rt| rt.camera().position()) else {
            return;
        };
        let center = self.presentation_camera_center_for(camera_position);
        if let Some(camera) = self.camera.as_mut() {
            camera.set_position(center);
        }
        self.render_field_canvas_step();
        self.sync_stage_plane();
        if self.defer_stage_upload {
            self.place_stage_plane();
        }
        self.sync_window_plane();
        self.place_letterbox();
        self.sync_transition();
    }
}
