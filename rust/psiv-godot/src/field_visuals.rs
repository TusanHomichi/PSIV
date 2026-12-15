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

    /// Syncs credits, camera, `FieldCanvas` upload, letterbox and transitions
    /// for the current observed simulation step.
    pub(super) fn sync_visuals(&mut self) {
        self.sync_leader_char();
        self.sync_credits_view();
        let Some(camera_position) = self.runtime().map(|rt| rt.camera().position()) else {
            return;
        };
        let center = self.presentation_camera_center_for(camera_position);
        if let Some(camera) = self.camera.as_mut() {
            camera.set_position(center);
        }
        self.render_field_canvas_step();
        self.place_window_plane();
        self.place_letterbox();
        self.sync_transition();
    }

    pub(super) fn sync_credits_view(&mut self) {
        if let Some(layer) = self.cutscene_layer.as_mut() {
            let credits = self
                .session
                .as_ref()
                .and_then(|session| session.runtime().ending_credits());
            layer.bind_mut().sync_credits(credits);
        }
    }

    /// Reconciles Godot's VDP backdrop clear colour with the
    /// observed [`psiv_frame::palette::CramState`] on [`Field::presenter`].
    pub(super) fn sync_cram_gpu(&mut self, changed: bool) {
        if !changed {
            return;
        }
        let backdrop = {
            let state = self.presenter.borrow();
            let cram = state.cram();
            if cram.live() {
                psiv_data::color::cram_rgb(cram.words()[0])
            } else {
                [0, 0, 0]
            }
        };
        let [r, g, b] = backdrop;
        godot::classes::RenderingServer::singleton()
            .set_default_clear_color(Color::from_rgba8(r, g, b, 255));
    }

    /// Reconciles [`CutsceneLayer`] and [`TextPlaneLayer`] against the
    /// immutable observed [`psiv_frame::presenter::PresentationState`].
    pub(super) fn sync_cutscene_layer(
        &mut self,
        cram_changed: bool,
        palette_refresh: bool,
        cutscene_changed: bool,
    ) {
        let state = self.presenter.borrow();
        if let Some(layer) = self.cutscene_layer.as_mut() {
            layer.bind_mut().sync_from_presentation(
                &state,
                cram_changed,
                palette_refresh,
                cutscene_changed,
            );
        }
    }
}
