//! Opt-in sub-frame field camera presentation interpolation and live QoL sync.
//!
//! Completely bypassed when `smooth_camera` is off, when `SettingsStore` is
//! verification-neutral, or while any menu, cutscene, dialogue, transition, or
//! battle owns the screen so unmodified retail captures stay bit-identical.

use godot::classes::Engine;
use godot::obj::Singleton;
use godot::prelude::*;
use psiv_data::TextSpeed;

use crate::Field;

impl Field {
    /// Syncs live opt-in QoL settings (`TextSpeed`, `SmoothCamera` restore) from
    /// `self.settings_store` into the active `Session` and presentation state.
    pub(crate) fn sync_qol_settings(&mut self) {
        let neutral = self.settings_store.is_verification_neutral();
        let desired_text_speed = if neutral {
            TextSpeed::Retail
        } else {
            self.settings_store.settings().gameplay.text_speed
        };
        if let Some(session) = self.session.as_mut()
            && session.text_speed() != desired_text_speed
        {
            session.set_text_speed(desired_text_speed);
        }
        if (neutral || !self.settings_store.settings().graphics.smooth_camera)
            && self.smooth_camera.had_fractional()
        {
            self.restore_snapped_camera();
        }
    }

    /// True iff presentation-only sub-frame camera interpolation is allowed right now.
    pub(crate) fn smooth_camera_allowed(&self) -> bool {
        if self.settings_store.is_verification_neutral()
            || !self.settings_store.settings().graphics.smooth_camera
        {
            return false;
        }
        let Some(session) = self.session.as_ref() else {
            return false;
        };
        !self.pause_drawer_open()
            && !self
                .options_ui
                .as_ref()
                .is_some_and(|ui| ui.bind().is_open())
            && self.presenter.borrow().can_interpolate_camera(session)
    }

    /// Snaps smooth camera tracking to the runtime's current integer camera.
    pub(crate) fn snap_smooth_camera(&mut self) {
        if let Some(rt) = self.runtime() {
            let map_id = rt.map_id().0;
            let pos = rt.camera().position();
            self.smooth_camera.snap(map_id, pos);
        }
    }

    /// Records the latest integer camera position at the end of a physics tick.
    pub(crate) fn record_smooth_camera_tick(&mut self) {
        let Some(rt) = self.runtime() else {
            return;
        };
        let map_id = rt.map_id().0;
        let pos = rt.camera().position();
        if self.smooth_camera_allowed() {
            self.smooth_camera.record_tick(map_id, pos);
        } else {
            self.smooth_camera.snap(map_id, pos);
            if self.smooth_camera.had_fractional() {
                self.restore_snapped_camera();
            }
        }
    }

    /// Applies interpolated camera presentation during `Node2D::process()`.
    /// Completely bypassed when disabled or verification-neutral.
    pub(crate) fn apply_smooth_camera_presentation(&mut self) {
        if !self.smooth_camera_allowed() {
            if self.smooth_camera.had_fractional() {
                self.restore_snapped_camera();
            }
            return;
        }
        let fraction = Engine::singleton().get_physics_interpolation_fraction() as f32;
        if let Some(center) = self.smooth_camera.interpolated_center(true, fraction) {
            self.apply_presentation_camera(Vector2::new(center.0, center.1));
            self.smooth_camera.set_applied_fractional(true);
        }
    }

    fn restore_snapped_camera(&mut self) {
        if let Some(center) = self.smooth_camera.snapped_center() {
            self.apply_presentation_camera(Vector2::new(center.0, center.1));
        }
        self.smooth_camera.set_applied_fractional(false);
    }
}
