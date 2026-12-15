//! Integer field canvas bounds for a display aperture and a camera step.
use super::SMOOTH_CAMERA_MAX_STEP_PX;
use crate::field::FieldViewport;

/// Smooth-camera guard policy for planning an integer [`FieldViewport`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SmoothViewportGuard {
    /// No smooth-camera guard border; cover only the live aperture.
    Disabled,
    /// Reserve a stable-size smooth-camera guard covering `presentation_center`
    /// and both clamped presentation interpolation endpoints `(prev, curr)`
    /// when they form a legal [`SMOOTH_CAMERA_MAX_STEP_PX`] step.
    Enabled { endpoints: ((f32, f32), (f32, f32)) },
}

/// Inputs for computing the integer [`FieldViewport`] to render and upload.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CanvasViewportRequest {
    pub verification_neutral: bool,
    pub runtime_camera: (i32, i32),
    pub presentation_center: (f32, f32),
    pub aperture: (f32, f32),
    pub smooth_guard: SmoothViewportGuard,
    pub wrapping_bounds: Option<(usize, usize)>,
}

/// Integer world-pixel span `[start, end)` required to cover a world-space
/// aperture centered at `center` with width/height `span`.
fn required_axis_bounds(center: f32, span: f32) -> Option<(i32, i32)> {
    if !center.is_finite() || !span.is_finite() {
        return None;
    }
    let half = span.max(1.0) * 0.5;
    let start = (center - half).floor() as i32;
    let end = (center + half).ceil() as i32;
    Some((start, end.max(start.saturating_add(1))))
}

/// Stable integer smooth-camera axis length for `span`: worst-case fractional
/// single-frame span (`ceil(span) + 1`) plus a legal
/// [`SMOOTH_CAMERA_MAX_STEP_PX`] interpolation step.
fn smooth_stable_axis_len(span: f32) -> usize {
    (span.max(1.0).ceil() as usize)
        .saturating_add(1)
        .saturating_add(SMOOTH_CAMERA_MAX_STEP_PX as usize)
}

/// Computes `(origin, length)` along one axis within `limit`, always covering
/// `center` across `span`.
///
/// When `smooth_endpoints` is `Some((ep0, ep1))`, sizes the axis to the stable
/// smooth-camera width `smooth_stable_axis_len(span).min(limit)` and centers on
/// `center`, shifting only as needed to include both endpoints without ever
/// uncovering `center`.
fn plan_axis_viewport(
    center: f32,
    span: f32,
    smooth_endpoints: Option<(f32, f32)>,
    limit: usize,
) -> Option<(i32, usize)> {
    let (req_lo, req_hi) = required_axis_bounds(center, span)?;
    let req_len = usize::try_from(req_hi.checked_sub(req_lo)?).ok()?;
    if req_len == 0 || req_len > limit {
        return None;
    }
    let Some((ep0, ep1)) = smooth_endpoints else {
        return Some((req_lo, req_len));
    };
    let target_len = smooth_stable_axis_len(span).clamp(req_len, limit);
    let spare = target_len - req_len;
    let req_lo64 = i64::from(req_lo);
    let req_hi64 = i64::from(req_hi);
    let target64 = target_len as i64;
    let min_lo = req_lo64 - spare as i64;
    let max_lo = req_lo64;
    let centered_lo = req_lo64 - (spare / 2) as i64;

    let (ep0_lo, ep0_hi) = required_axis_bounds(ep0, span)?;
    let (ep1_lo, ep1_hi) = required_axis_bounds(ep1, span)?;
    let union_lo = req_lo64.min(i64::from(ep0_lo)).min(i64::from(ep1_lo));
    let union_hi = req_hi64.max(i64::from(ep0_hi)).max(i64::from(ep1_hi));

    let chosen_lo = if union_hi - union_lo <= target64 {
        let need_min_lo = union_hi - target64;
        let need_max_lo = union_lo;
        centered_lo.clamp(need_min_lo, need_max_lo)
    } else {
        // Wrapping period capped `target_len` below the full two-endpoint span:
        // guarantee `center` stays covered while biasing spare pixels toward
        // the opposite endpoint.
        let biased_lo = (union_lo + union_hi - target64).div_euclid(2);
        biased_lo.clamp(min_lo, max_lo)
    };
    let origin = i32::try_from(chosen_lo).ok()?;
    origin.checked_add(i32::try_from(target_len).ok()?)?;
    Some((origin, target_len))
}

/// Computes the validated integer [`FieldViewport`] for `request`.
///
/// - `verification_neutral` always uses the exact native `320x224` retail
///   viewport at `runtime_camera`.
/// - Ordinary modes cover the visible playfield aperture around
///   `presentation_center`, reserving a stable-size smooth-camera guard that
///   covers both clamped presentation endpoints of a legal
///   [`SMOOTH_CAMERA_MAX_STEP_PX`] interpolation without exceeding
///   `FieldViewport::MAX_WIDTH x MAX_HEIGHT` (`416x241`) or a wrapping map's
///   period.
#[must_use]
pub fn plan_field_viewport(request: CanvasViewportRequest) -> Option<FieldViewport> {
    if request.verification_neutral {
        return Some(FieldViewport::native(request.runtime_camera));
    }
    let max_w = request
        .wrapping_bounds
        .map_or(FieldViewport::MAX_WIDTH, |(w, _)| {
            FieldViewport::MAX_WIDTH.min(w)
        });
    let max_h = request
        .wrapping_bounds
        .map_or(FieldViewport::MAX_HEIGHT, |(_, h)| {
            FieldViewport::MAX_HEIGHT.min(h)
        });
    let center = request.presentation_center;
    let (smooth_x, smooth_y) = match request.smooth_guard {
        SmoothViewportGuard::Disabled => (None, None),
        SmoothViewportGuard::Enabled {
            endpoints: (ep0, ep1),
        } => {
            let max_step = SMOOTH_CAMERA_MAX_STEP_PX as f32 + 1e-3;
            let within_step =
                |a: f32, b: f32| a.is_finite() && b.is_finite() && (a - b).abs() <= max_step;
            let legal_endpoints = within_step(ep0.0, ep1.0)
                && within_step(ep0.1, ep1.1)
                && within_step(ep0.0, center.0)
                && within_step(ep1.0, center.0)
                && within_step(ep0.1, center.1)
                && within_step(ep1.1, center.1);
            if legal_endpoints {
                (Some((ep0.0, ep1.0)), Some((ep0.1, ep1.1)))
            } else {
                // Un-snapped warp or stale endpoints fall back to centering on
                // `presentation_center` so a huge jump is never double-counted.
                (Some((center.0, center.0)), Some((center.1, center.1)))
            }
        }
    };
    let (x0, width) = plan_axis_viewport(center.0, request.aperture.0, smooth_x, max_w)?;
    let (y0, height) = plan_axis_viewport(center.1, request.aperture.1, smooth_y, max_h)?;
    FieldViewport::new((x0, y0), width, height)
}

/// True when `viewport` completely covers the integer world-pixel box needed
/// for `aperture` centered at `center`.
#[must_use]
pub fn viewport_covers(viewport: FieldViewport, center: (f32, f32), aperture: (f32, f32)) -> bool {
    let Some((req_x0, req_x1)) = required_axis_bounds(center.0, aperture.0) else {
        return false;
    };
    let Some((req_y0, req_y1)) = required_axis_bounds(center.1, aperture.1) else {
        return false;
    };
    let (ox, oy) = viewport.origin();
    let Some(vx1) = ox.checked_add(viewport.width() as i32) else {
        return false;
    };
    let Some(vy1) = oy.checked_add(viewport.height() as i32) else {
        return false;
    };
    ox <= req_x0 && req_x1 <= vx1 && oy <= req_y0 && req_y1 <= vy1
}

#[cfg(test)]
mod tests;
