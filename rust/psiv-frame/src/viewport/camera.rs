//! Interpolation between integer runtime camera samples.
use crate::presenter::CameraTarget;
use psiv_core::{SCREEN_HEIGHT, SCREEN_WIDTH};

impl CameraTarget {
    /// Logical top left of the retail surface. The field scrolls in map
    /// coordinates. Battle and title use their own fixed plane.
    #[must_use]
    pub const fn surface_origin(self) -> (i32, i32) {
        match self {
            Self::Field(x, y) => (x, y),
            Self::BattleOrigin | Self::Title => (0, 0),
        }
    }
}

/// Maximum single-tick integer camera delta (in cartridge pixels) eligible for
/// sub-frame interpolation; larger jumps (warps, camera snaps) snap immediately.
pub const SMOOTH_CAMERA_MAX_STEP_PX: i32 = 16;

/// Tracks integer camera coordinates across simulation ticks for interpolation between draws.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SmoothCamera {
    target: CameraTarget,
    last_map_id: Option<u16>,
    prev: Option<(i32, i32)>,
    curr: Option<(i32, i32)>,
    applied_fractional: bool,
}

impl SmoothCamera {
    /// Apply a presenter observation, even on a tick that returns directly
    /// to the title without recording another field sample.
    pub fn select_target(&mut self, target: CameraTarget) {
        if matches!(target, CameraTarget::BattleOrigin | CameraTarget::Title) {
            // A fixed plane cannot inherit the last field interpolation.
            // Retire both endpoints even when the map will not change.
            *self = Self::default();
        }
        self.target = target;
    }

    /// Logical top left of the selected plane before viewport clamping.
    #[must_use]
    pub const fn surface_origin(&self) -> (i32, i32) {
        self.target.surface_origin()
    }

    /// Sample the selected field target once at the end of a physics tick.
    pub fn record_target(&mut self, map_id: u16, interpolate: bool) {
        match self.target {
            CameraTarget::Field(x, y) if interpolate => self.record_tick(map_id, (x, y)),
            CameraTarget::Field(x, y) => self.snap(map_id, (x, y)),
            CameraTarget::BattleOrigin | CameraTarget::Title => {}
        }
    }

    /// Immediately snaps both previous and current coordinates to `pos`.
    pub fn snap(&mut self, map_id: u16, pos: (i32, i32)) {
        self.target = CameraTarget::Field(pos.0, pos.1);
        self.last_map_id = Some(map_id);
        self.prev = Some(pos);
        self.curr = Some(pos);
    }

    /// Records a physics tick's integer camera position, snapping immediately on
    /// map change or any jump larger than [`SMOOTH_CAMERA_MAX_STEP_PX`].
    pub fn record_tick(&mut self, map_id: u16, pos: (i32, i32)) {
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
        self.target = CameraTarget::Field(pos.0, pos.1);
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
    #[must_use]
    pub fn planned_endpoints(&self, map_id: u16, pos: (i32, i32)) -> ((i32, i32), (i32, i32)) {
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
    #[must_use]
    pub fn snapped_center(&self) -> Option<(f32, f32)> {
        let (x, y) = self.curr?;
        Some(camera_center(x as f32, y as f32))
    }

    /// Linearly interpolated camera center at `fraction` (`0.0..=1.0`).
    /// Returns `None` when not initialized or when `enabled` is false.
    #[must_use]
    pub fn interpolated_center(&self, enabled: bool, fraction: f32) -> Option<(f32, f32)> {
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
    #[must_use]
    pub fn had_fractional(&self) -> bool {
        self.applied_fractional
    }

    pub fn set_applied_fractional(&mut self, applied: bool) {
        self.applied_fractional = applied;
    }
}

fn camera_center(x: f32, y: f32) -> (f32, f32) {
    (
        x + (SCREEN_WIDTH / 2) as f32,
        y + (SCREEN_HEIGHT / 2) as f32,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_planes_retire_fractional_field_motion_even_on_the_same_map() {
        for fixed in [CameraTarget::BattleOrigin, CameraTarget::Title] {
            let mut camera = SmoothCamera::default();
            let start = CameraTarget::Field(100, 54);
            assert_eq!(start.surface_origin(), (100, 54));
            camera.select_target(start);
            camera.record_target(1, true);
            camera.select_target(CameraTarget::Field(104, 56));
            camera.record_target(1, true);
            assert_eq!(camera.interpolated_center(true, 0.5), Some((262.0, 167.0)));
            camera.set_applied_fractional(true);

            // The title path returns before the end-of-tick sample. A render
            // can run immediately and must not restore the old field camera.
            camera.select_target(fixed);
            assert_eq!(camera.surface_origin(), (0, 0));
            assert!(!camera.had_fractional());
            assert_eq!(camera.snapped_center(), None);
            assert_eq!(camera.interpolated_center(true, 0.5), None);

            camera.select_target(CameraTarget::Field(108, 58));
            camera.record_target(1, true);
            assert_eq!(camera.interpolated_center(true, 0.25), Some((268.0, 170.0)));
        }
    }

    #[test]
    fn stopping_interpolation_while_still_on_the_field_restores_the_latest_integer_sample() {
        let mut camera = SmoothCamera::default();
        camera.select_target(CameraTarget::Field(100, 54));
        camera.record_target(1, true);
        camera.set_applied_fractional(true);
        camera.select_target(CameraTarget::Field(104, 56));
        camera.record_target(1, false);
        assert!(camera.had_fractional());
        assert_eq!(camera.snapped_center(), Some((264.0, 168.0)));
        assert_eq!(
            camera.interpolated_center(true, 0.5),
            camera.snapped_center()
        );
    }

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
