//! Engine-free pillarbox geometry, playfield shader UV bounds, AmbientGlow
//! sampling math, and shader/pillarbox code tables shared across native hosts.

use psiv_data::{PillarboxStyle, ShaderPreset};
use psiv_frame::viewport::{BASE_HEIGHT, BASE_WIDTH};

/// Minimum normalized distance-falloff span for `AmbientGlow` borders.
pub const MIN_FALLOFF_SPAN: f32 = 0.04;

/// Weight applied to the smoothstep outer falloff term in `AmbientGlow`.
pub const AMBIENT_GLOW_FALLOFF_WEIGHT: f32 = 0.85;

/// Engine-free axis-aligned floating-point rectangle `(x, y, w, h)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl RectF {
    /// Constructs a [`RectF`] from origin `(x, y)` and size `(w, h)`.
    #[must_use]
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
}

/// Exact outer margin rectangles surrounding the centered game playfield.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PillarboxMargins {
    pub playfield: RectF,
    pub left: RectF,
    pub right: RectF,
    pub top: RectF,
    pub bottom: RectF,
}

impl PillarboxMargins {
    /// Partitions `viewport \ playfield` into `(left, right, top, bottom)`
    /// rectangles without ever overlapping the active playfield.
    #[must_use]
    pub fn compute(viewport_w: f32, viewport_h: f32, playfield_w: f32, playfield_h: f32) -> Self {
        let vw = viewport_w.max(1.0);
        let vh = viewport_h.max(1.0);
        let pw = playfield_w.clamp(0.0, vw);
        let ph = playfield_h.clamp(0.0, vh);
        let px = ((vw - pw) * 0.5).floor().max(0.0);
        let py = ((vh - ph) * 0.5).floor().max(0.0);
        let pr = (px + pw).min(vw);
        let pb = (py + ph).min(vh);

        Self {
            playfield: RectF::new(px, py, pw, ph),
            left: RectF::new(0.0, 0.0, px, vh),
            right: RectF::new(pr, 0.0, (vw - pr).max(0.0), vh),
            top: RectF::new(px, 0.0, pw, py),
            bottom: RectF::new(px, pb, pw, (vh - pb).max(0.0)),
        }
    }

    /// Returns `[left, right, top, bottom]` margin rectangles in fixed order.
    #[must_use]
    pub const fn as_array(self) -> [RectF; 4] {
        [self.left, self.right, self.top, self.bottom]
    }

    /// Returns `true` when at least one outer margin has `>= 1 px` extent.
    #[must_use]
    pub fn has_margins(self) -> bool {
        self.as_array()
            .into_iter()
            .any(|r| r.w >= 1.0 && r.h >= 1.0)
    }
}

/// Playfield rectangle and normalized screen-UV bounds handed to post-processing
/// shaders so effects stay strictly inside the rendered game frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlayfieldShaderRect {
    pub rect: RectF,
    pub uv_min: [f32; 2],
    pub uv_max: [f32; 2],
    pub logical_size: [f32; 2],
}

impl PlayfieldShaderRect {
    /// Computes playfield placement and normalized screen UV bounds inside `(viewport_w, viewport_h)`.
    #[must_use]
    pub fn compute(
        viewport_w: f32,
        viewport_h: f32,
        playfield_w: f32,
        playfield_h: f32,
        logical_w: f32,
        logical_h: f32,
    ) -> Self {
        let vw = viewport_w.max(1.0);
        let vh = viewport_h.max(1.0);
        let margins = PillarboxMargins::compute(vw, vh, playfield_w, playfield_h);
        let rect = margins.playfield;
        let uv_min = [(rect.x / vw).clamp(0.0, 1.0), (rect.y / vh).clamp(0.0, 1.0)];
        let uv_max = [
            ((rect.x + rect.w) / vw).clamp(uv_min[0], 1.0),
            ((rect.y + rect.h) / vh).clamp(uv_min[1], 1.0),
        ];
        Self {
            rect,
            uv_min,
            uv_max,
            logical_size: [logical_w.max(1.0), logical_h.max(1.0)],
        }
    }

    /// Maps a playfield-local `UV` in `[0, 1]^2` into full-viewport `UV` space.
    #[must_use]
    pub fn map_uv(self, u: f32, v: f32) -> [f32; 2] {
        let cu = u.clamp(0.0, 1.0);
        let cv = v.clamp(0.0, 1.0);
        [
            self.uv_min[0] + (self.uv_max[0] - self.uv_min[0]) * cu,
            self.uv_min[1] + (self.uv_max[1] - self.uv_min[1]) * cv,
        ]
    }
}

impl Default for PlayfieldShaderRect {
    fn default() -> Self {
        Self::compute(
            BASE_WIDTH,
            BASE_HEIGHT,
            BASE_WIDTH,
            BASE_HEIGHT,
            BASE_WIDTH,
            BASE_HEIGHT,
        )
    }
}

/// Computes normalized `(uv_min, uv_max, falloff_span)` shader parameters for
/// `AmbientGlow` from the active viewport and playfield rectangle.
#[must_use]
pub fn ambient_glow_uv_params(
    viewport_w: f32,
    viewport_h: f32,
    playfield: RectF,
) -> ([f32; 2], [f32; 2], f32) {
    let vw = viewport_w.max(1.0);
    let vh = viewport_h.max(1.0);
    let inset_u = (4.0 / vw).min((playfield.w / vw) * 0.2);
    let inset_v = (4.0 / vh).min((playfield.h / vh) * 0.2);
    let uv_min = [
        (playfield.x / vw + inset_u).clamp(0.001, 0.99),
        (playfield.y / vh + inset_v).clamp(0.001, 0.99),
    ];
    let uv_max = [
        ((playfield.x + playfield.w) / vw - inset_u).clamp(uv_min[0] + 0.002, 0.999),
        ((playfield.y + playfield.h) / vh - inset_v).clamp(uv_min[1] + 0.002, 0.999),
    ];
    let max_margin_u = (playfield.x / vw).max((vw - (playfield.x + playfield.w)) / vw);
    let max_margin_v = (playfield.y / vh).max((vh - (playfield.y + playfield.h)) / vh);
    let falloff_span = max_margin_u.max(max_margin_v).max(MIN_FALLOFF_SPAN);
    (uv_min, uv_max, falloff_span)
}

/// Pure mirror of the `AmbientGlow` smoothstep distance-falloff blend factor
/// from playfield border (`dist_uv = 0`) toward the outer margin edge.
#[must_use]
pub fn ambient_glow_falloff_mix(dist_uv: f32, falloff_span: f32, dim_amount: f32) -> f32 {
    let t = (dist_uv.max(0.0) / falloff_span.max(MIN_FALLOFF_SPAN)).clamp(0.0, 1.0);
    let smooth = t * t * (3.0 - 2.0 * t);
    (dim_amount + (1.0 - dim_amount) * smooth * AMBIENT_GLOW_FALLOFF_WEIGHT).clamp(0.0, 1.0)
}

/// Bit-exact key tracking inputs to pillarbox sync so unchanged frames skip work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PillarboxSyncKey {
    style: PillarboxStyle,
    viewport_bits: (u32, u32),
    playfield_bits: (u32, u32),
    neutral: bool,
}

impl PillarboxSyncKey {
    /// Builds a normalized sync key (mapping `-0.0` to `+0.0`).
    #[must_use]
    pub fn new(
        style: PillarboxStyle,
        viewport: [f32; 2],
        playfield_size: [f32; 2],
        neutral: bool,
    ) -> Self {
        let bits = |v: f32| {
            if v == 0.0 {
                0.0_f32.to_bits()
            } else {
                v.to_bits()
            }
        };
        Self {
            style,
            viewport_bits: (bits(viewport[0]), bits(viewport[1])),
            playfield_bits: (bits(playfield_size[0]), bits(playfield_size[1])),
            neutral,
        }
    }
}

/// Stable GPU uniform code for each [`ShaderPreset`].
#[must_use]
pub const fn shader_preset_code(preset: ShaderPreset) -> u32 {
    match preset {
        ShaderPreset::CrispRaw => 0,
        ShaderPreset::SharpBilinear => 1,
        ShaderPreset::CrtSubtle => 2,
        ShaderPreset::CrtClassic => 3,
        ShaderPreset::CompositeDither => 4,
    }
}

/// Stable GPU uniform code for each [`PillarboxStyle`].
#[must_use]
pub const fn pillarbox_style_code(style: PillarboxStyle) -> u32 {
    match style {
        PillarboxStyle::Black => 0,
        PillarboxStyle::AlgoStarfield => 1,
        PillarboxStyle::AmbientGlow => 2,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use psiv_data::{AspectMode, ScalingMode};
    use psiv_frame::viewport::{ViewportInput, compute_viewport};

    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn pillarbox_margins_compute_exact_4x3_fullbleed_and_tiny_viewports() {
        let m_1280 = PillarboxMargins::compute(1280.0, 800.0, 1066.6, 800.0);
        assert!(m_1280.has_margins());
        assert_eq!(m_1280.top.h, 0.0);
        assert_eq!(m_1280.bottom.h, 0.0);
        assert!(m_1280.left.w >= 106.0 && m_1280.right.w >= 106.0);
        assert_eq!(
            (m_1280.left.w + m_1280.playfield.w + m_1280.right.w).round(),
            1280.0
        );

        let m_1080 = PillarboxMargins::compute(1920.0, 1080.0, 1440.0, 1080.0);
        assert_eq!(m_1080.left, RectF::new(0.0, 0.0, 240.0, 1080.0));
        assert_eq!(m_1080.right, RectF::new(1680.0, 0.0, 240.0, 1080.0));

        let full = PillarboxMargins::compute(1920.0, 1080.0, 1920.0, 1080.0);
        assert!(!full.has_margins());

        let tiny = PillarboxMargins::compute(1280.0, 800.0, 640.0, 448.0);
        assert!(tiny.left.w > 0.0 && tiny.right.w > 0.0);
        assert!(tiny.top.h > 0.0 && tiny.bottom.h > 0.0);
    }

    #[test]
    fn playfield_shader_rect_maps_all_viewport_modes() {
        let vw = 1920.0;
        let vh = 1080.0;
        let plan_4x3 = compute_viewport(ViewportInput {
            window_w: vw,
            window_h: vh,
            aspect: AspectMode::Retail4x3,
            scaling: ScalingMode::Fit,
            smart_room_pillarbox: true,
            is_full_field: true,
            map_pixel_size: Some((1024.0, 1024.0)),
        });
        let pf_4x3 = PlayfieldShaderRect::compute(
            vw,
            vh,
            plan_4x3.mask_world_w * plan_4x3.zoom_x,
            plan_4x3.mask_world_h * plan_4x3.zoom_y,
            plan_4x3.mask_world_w,
            plan_4x3.mask_world_h,
        );
        assert_eq!(pf_4x3.rect, RectF::new(240.0, 0.0, 1440.0, 1080.0));
        assert!(approx(pf_4x3.uv_min[0], 240.0 / 1920.0));
        assert!(approx(pf_4x3.uv_max[0], 1680.0 / 1920.0));
        assert!(approx(pf_4x3.map_uv(0.5, 0.5)[0], 0.5));
        assert_eq!(
            pf_4x3.map_uv(-0.5, 2.0),
            [pf_4x3.uv_min[0], pf_4x3.uv_max[1]]
        );

        let def = PlayfieldShaderRect::default();
        assert_eq!(def.rect, RectF::new(0.0, 0.0, BASE_WIDTH, BASE_HEIGHT));
        assert_eq!(def.logical_size, [BASE_WIDTH, BASE_HEIGHT]);
    }

    #[test]
    fn ambient_glow_sync_key_and_codes_match_expected_contracts() {
        let m_1080 = PillarboxMargins::compute(1920.0, 1080.0, 1440.0, 1080.0);
        let (min_1080, max_1080, span_1080) =
            ambient_glow_uv_params(1920.0, 1080.0, m_1080.playfield);
        let m_4k = PillarboxMargins::compute(3840.0, 2160.0, 2880.0, 2160.0);
        let (min_4k, max_4k, span_4k) = ambient_glow_uv_params(3840.0, 2160.0, m_4k.playfield);
        assert!(approx(span_1080, 0.125));
        assert!(approx(span_4k, 0.125));
        assert!(((max_1080[0] - min_1080[0]) - (max_4k[0] - min_4k[0])).abs() < 0.005);

        let at_edge = ambient_glow_falloff_mix(0.0, span_4k, 0.48);
        let mid = ambient_glow_falloff_mix(span_4k * 0.5, span_4k, 0.48);
        let far = ambient_glow_falloff_mix(span_4k, span_4k, 0.48);
        assert!((at_edge - 0.48).abs() < 1e-5);
        assert!(mid > at_edge && far > mid && far <= 1.0);

        assert_eq!(
            PillarboxSyncKey::new(PillarboxStyle::Black, [-0.0, 0.0], [0.0, 0.0], true),
            PillarboxSyncKey::new(PillarboxStyle::Black, [0.0, 0.0], [0.0, 0.0], true),
        );
        assert_ne!(
            PillarboxSyncKey::new(
                PillarboxStyle::Black,
                [1920.0, 1080.0],
                [1440.0, 1080.0],
                false
            ),
            PillarboxSyncKey::new(
                PillarboxStyle::AmbientGlow,
                [1920.0, 1080.0],
                [1440.0, 1080.0],
                false
            ),
        );

        let shader_codes: Vec<u32> = ShaderPreset::ALL
            .iter()
            .copied()
            .map(shader_preset_code)
            .collect();
        assert_eq!(shader_codes, vec![0, 1, 2, 3, 4]);
        let style_codes: Vec<u32> = PillarboxStyle::ALL
            .iter()
            .copied()
            .map(pillarbox_style_code)
            .collect();
        assert_eq!(style_codes, vec![0, 1, 2]);
    }
}
