//! Opt-in sub-frame field camera presentation interpolation and live QoL sync.
//!
//! Completely bypassed when `smooth_camera` is off, when `SettingsStore` is
//! verification-neutral, or while any menu, cutscene, dialogue, transition, or
//! battle owns the screen so unmodified retail captures stay bit-identical.

use godot::classes::Engine;
use godot::obj::Singleton;
use godot::prelude::*;
use psiv_core::{SCREEN_HEIGHT, SCREEN_WIDTH};
use psiv_data::TextSpeed;

use crate::Field;

/// Maximum single-tick integer camera delta (in cartridge pixels) eligible for
/// sub-frame interpolation; larger jumps (warps, camera snaps) snap immediately.
pub(crate) const SMOOTH_CAMERA_MAX_STEP_PX: i32 = 16;

/// Tracks previous and current integer camera coordinates across `physics_process`
/// ticks for presentation-only interpolation in `process()`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SmoothCamera {
    last_map_id: Option<u16>,
    prev: Option<(i32, i32)>,
    curr: Option<(i32, i32)>,
    applied_fractional: bool,
}

impl SmoothCamera {
    /// Immediately snaps both previous and current coordinates to `pos`.
    pub(crate) fn snap(&mut self, map_id: u16, pos: (i32, i32)) {
        self.last_map_id = Some(map_id);
        self.prev = Some(pos);
        self.curr = Some(pos);
    }

    /// Records a physics tick's integer camera position, snapping immediately on
    /// map change or any jump larger than [`SMOOTH_CAMERA_MAX_STEP_PX`].
    pub(crate) fn record_tick(&mut self, map_id: u16, pos: (i32, i32)) {
        if self.last_map_id != Some(map_id) {
            self.snap(map_id, pos);
            return;
        }
        let Some(prev_curr) = self.curr else {
            self.snap(map_id, pos);
            return;
        };
        let max_step = SMOOTH_CAMERA_MAX_STEP_PX as u32;
        if pos.0.abs_diff(prev_curr.0) > max_step || pos.1.abs_diff(prev_curr.1) > max_step {
            self.snap(map_id, pos);
            return;
        }
        self.prev = Some(prev_curr);
        self.curr = Some(pos);
    }

    /// Returns the integer `(prev, curr)` endpoints that `process()` will
    /// interpolate across for the tick at `(map_id, pos)`, matching
    /// [`Self::record_tick`] whether queried before simulation render records
    /// the tick or after `record_tick` has already updated `prev`/`curr`.
    ///
    /// Snaps to `(pos, pos)` when uninitialized, on map change, or when the
    /// single-tick delta exceeds [`SMOOTH_CAMERA_MAX_STEP_PX`] so warps and
    /// wrapping-seam jumps are never spanned or double-counted.
    pub(crate) fn planned_endpoints(
        &self,
        map_id: u16,
        pos: (i32, i32),
    ) -> ((i32, i32), (i32, i32)) {
        if self.last_map_id != Some(map_id) {
            return (pos, pos);
        }
        let Some(recorded_curr) = self.curr else {
            return (pos, pos);
        };
        let max_step = SMOOTH_CAMERA_MAX_STEP_PX as u32;
        if recorded_curr == pos {
            if let Some(recorded_prev) = self.prev
                && recorded_curr.0.abs_diff(recorded_prev.0) <= max_step
                && recorded_curr.1.abs_diff(recorded_prev.1) <= max_step
            {
                return (recorded_prev, recorded_curr);
            }
            return (pos, pos);
        }
        if pos.0.abs_diff(recorded_curr.0) > max_step || pos.1.abs_diff(recorded_curr.1) > max_step
        {
            return (pos, pos);
        }
        (recorded_curr, pos)
    }

    /// Exact integer camera center corresponding to `curr`.
    pub(crate) fn snapped_center(&self) -> Option<Vector2> {
        let (x, y) = self.curr?;
        Some(camera_center(x as f32, y as f32))
    }

    /// Linearly interpolated camera center at `fraction` (`0.0..=1.0`).
    /// Returns `None` when not initialized or when `enabled` is false.
    pub(crate) fn interpolated_center(&self, enabled: bool, fraction: f32) -> Option<Vector2> {
        if !enabled {
            return None;
        }
        let (px, py) = self.prev?;
        let (cx, cy) = self.curr?;
        let t = fraction.clamp(0.0, 1.0);
        let x = px as f32 + (cx - px) as f32 * t;
        let y = py as f32 + (cy - py) as f32 * t;
        Some(camera_center(x, y))
    }

    /// Whether a fractional position was applied on the previous render frame.
    pub(crate) fn had_fractional(&self) -> bool {
        self.applied_fractional
    }

    pub(crate) fn set_applied_fractional(&mut self, applied: bool) {
        self.applied_fractional = applied;
    }
}

fn camera_center(x: f32, y: f32) -> Vector2 {
    Vector2::new(
        x + (SCREEN_WIDTH / 2) as f32,
        y + (SCREEN_HEIGHT / 2) as f32,
    )
}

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
        if session.title().is_some()
            || session.battle_active()
            || self.battle_presentation_active()
            || session.game_over_active()
            || session.camp_view().is_some()
            || session.shop_view().is_some()
            || self.presenter.borrow().display().transition().is_some()
        {
            return false;
        }
        if self
            .options_ui
            .as_ref()
            .is_some_and(|ui| ui.bind().is_open())
            || self.pause_ui.as_ref().is_some_and(|ui| ui.bind().is_open())
            || self.destination.as_ref().is_some_and(|d| d.is_visible())
            || self.world_map.as_ref().is_some_and(|w| w.is_visible())
            || self.job_board.as_ref().is_some_and(|j| j.is_visible())
        {
            return false;
        }
        let rt = session.runtime();
        !rt.scene_active() && !rt.dialogue_open() && !rt.teleporting()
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
            self.apply_presentation_camera(center);
            self.smooth_camera.set_applied_fractional(true);
        }
    }

    fn restore_snapped_camera(&mut self) {
        if let Some(center) = self.smooth_camera.snapped_center() {
            self.apply_presentation_camera(center);
        }
        self.smooth_camera.set_applied_fractional(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smooth_camera_interpolates_small_steps_and_snaps_on_map_change_or_large_jump() {
        let mut cam = SmoothCamera::default();
        assert_eq!(cam.interpolated_center(true, 0.5), None);

        // Initial snap.
        cam.record_tick(0x010, (100, 200));
        assert_eq!(
            cam.interpolated_center(true, 0.5),
            Some(camera_center(100.0, 200.0))
        );

        // Normal 4 px horizontal step interpolates cleanly.
        cam.record_tick(0x010, (104, 200));
        assert_eq!(
            cam.interpolated_center(true, 0.0),
            Some(camera_center(100.0, 200.0))
        );
        assert_eq!(
            cam.interpolated_center(true, 0.25),
            Some(camera_center(101.0, 200.0))
        );
        assert_eq!(
            cam.interpolated_center(true, 0.5),
            Some(camera_center(102.0, 200.0))
        );
        assert_eq!(
            cam.interpolated_center(true, 1.0),
            Some(camera_center(104.0, 200.0))
        );

        // Disabled bypass returns None.
        assert_eq!(cam.interpolated_center(false, 0.5), None);

        // Jump > 16 px snaps immediately.
        cam.record_tick(0x010, (140, 200));
        assert_eq!(
            cam.interpolated_center(true, 0.25),
            Some(camera_center(140.0, 200.0))
        );

        // Map change snaps immediately even for a 1 px coordinate delta.
        cam.record_tick(0x011, (141, 200));
        assert_eq!(
            cam.interpolated_center(true, 0.25),
            Some(camera_center(141.0, 200.0))
        );
    }

    #[test]
    fn planned_endpoints_matches_record_tick_before_and_after_across_steps_warps_and_maps() {
        let mut cam = SmoothCamera::default();

        // Uninitialized snaps to current position.
        assert_eq!(
            cam.planned_endpoints(0x010, (100, 200)),
            ((100, 200), (100, 200))
        );
        cam.record_tick(0x010, (100, 200));
        assert_eq!(
            cam.planned_endpoints(0x010, (100, 200)),
            ((100, 200), (100, 200))
        );

        // Ordinary 2px walk, 4px vehicle, reversing, and legal 16px steps agree
        // identically before `record_tick` (during `sync_visuals`) and after it.
        for next in [
            (102, 200),
            (106, 204),
            (104, 204),
            (100, 200),
            (116, 184),
            (100, 200),
        ] {
            let expected_prev = cam.curr.expect("initialized");
            assert_eq!(
                cam.planned_endpoints(0x010, next),
                (expected_prev, next),
                "before record_tick for {next:?}"
            );
            cam.record_tick(0x010, next);
            assert_eq!(
                cam.planned_endpoints(0x010, next),
                (expected_prev, next),
                "after record_tick for {next:?}"
            );
        }

        // Jump > 16px (warp or wrapping seam 4094 -> 0) snaps both before and
        // after `record_tick` without spanning the warp.
        assert_eq!(
            cam.planned_endpoints(0x010, (117, 200)),
            ((117, 200), (117, 200))
        );
        cam.record_tick(0x010, (117, 200));
        assert_eq!(
            cam.planned_endpoints(0x010, (117, 200)),
            ((117, 200), (117, 200))
        );

        cam.snap(0x020, (4094, 128));
        assert_eq!(cam.planned_endpoints(0x020, (0, 128)), ((0, 128), (0, 128)));
        cam.record_tick(0x020, (0, 128));
        assert_eq!(cam.planned_endpoints(0x020, (0, 128)), ((0, 128), (0, 128)));

        // Map change snaps even on a 1px delta, before and after `record_tick`.
        assert_eq!(cam.planned_endpoints(0x021, (1, 128)), ((1, 128), (1, 128)));
        cam.record_tick(0x021, (1, 128));
        assert_eq!(cam.planned_endpoints(0x021, (1, 128)), ((1, 128), (1, 128)));

        // Extreme coordinates never overflow `abs_diff`.
        cam.snap(0x021, (i32::MIN, i32::MAX));
        assert_eq!(
            cam.planned_endpoints(0x021, (i32::MAX, i32::MIN)),
            ((i32::MAX, i32::MIN), (i32::MAX, i32::MIN))
        );
        cam.record_tick(0x021, (i32::MAX, i32::MIN));
        assert_eq!(
            cam.planned_endpoints(0x021, (i32::MAX, i32::MIN)),
            ((i32::MAX, i32::MIN), (i32::MAX, i32::MIN))
        );
    }
}
