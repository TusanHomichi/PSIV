//! Playfield-scoped GL-Compatibility (`gl_compatibility`) post-processing shaders.
//!
//! Uses a single `CanvasLayer` (`layer = 90`, below UI overlays at `100..=110`)
//! with a `ColorRect` positioned strictly over the active playfield reading
//! `hint_screen_texture`. Disabled and hidden cleanly when
//! `ShaderPreset::CrispRaw` or `verification_neutral` is active.

use godot::classes::control::MouseFilter;
use godot::classes::{CanvasLayer, ColorRect, ICanvasLayer, Material, Shader, ShaderMaterial};
use godot::prelude::*;
use psiv_data::{GraphicsSettings, ShaderPreset};

use crate::pillarbox::PillarboxMargins;
use psiv_frame::viewport::{BASE_HEIGHT, BASE_WIDTH};

const SHADER_SHARP_BILINEAR: &str = r#"shader_type canvas_item;
uniform sampler2D screen_tex : hint_screen_texture, filter_nearest;
uniform vec2 uv_min = vec2(0.0, 0.0);
uniform vec2 uv_max = vec2(1.0, 1.0);
uniform vec2 source_size = vec2(320.0, 224.0);

void fragment() {
    vec2 src = max(source_size, vec2(1.0));
    vec2 pos = UV * src;
    vec2 texel = pos - vec2(0.5);
    vec2 i0 = floor(texel);
    vec2 f = fract(texel);
    vec2 w = max(fwidth(pos), vec2(0.0001));
    vec2 s = clamp((f - vec2(0.5)) / w + vec2(0.5), vec2(0.0), vec2(1.0));
    vec2 half_px = vec2(0.5) / src;
    vec2 p0 = clamp((i0 + vec2(0.5)) / src, half_px, vec2(1.0) - half_px);
    vec2 p1 = clamp((i0 + vec2(1.5)) / src, half_px, vec2(1.0) - half_px);
    vec2 uv0 = mix(uv_min, uv_max, p0);
    vec2 uv1 = mix(uv_min, uv_max, p1);
    vec4 c00 = texture(screen_tex, vec2(uv0.x, uv0.y));
    vec4 c10 = texture(screen_tex, vec2(uv1.x, uv0.y));
    vec4 c01 = texture(screen_tex, vec2(uv0.x, uv1.y));
    vec4 c11 = texture(screen_tex, vec2(uv1.x, uv1.y));
    COLOR = mix(mix(c00, c10, s.x), mix(c01, c11, s.x), s.y);
}
"#;

const SHADER_CRT_SUBTLE: &str = r#"shader_type canvas_item;
uniform sampler2D screen_tex : hint_screen_texture, filter_linear;
uniform vec2 uv_min = vec2(0.0, 0.0);
uniform vec2 uv_max = vec2(1.0, 1.0);
uniform vec2 source_size = vec2(320.0, 224.0);
uniform float scanline_strength = 0.25;
uniform float vignette_strength = 0.15;

void fragment() {
    vec2 uv = UV;
    vec2 sample_uv = mix(uv_min, uv_max, clamp(uv, vec2(0.0), vec2(1.0)));
    vec3 col = texture(screen_tex, sample_uv).rgb;
    float scan = sin(uv.y * source_size.y * 3.14159265 * 2.0);
    float line_mul = 1.0 - scanline_strength * 0.35 * (0.5 - 0.5 * scan);
    float sub = mod(floor(FRAGCOORD.x), 3.0);
    vec3 grille = vec3(0.98, 0.98, 1.04);
    if (sub < 0.5) {
        grille = vec3(1.04, 0.98, 0.98);
    } else if (sub < 1.5) {
        grille = vec3(0.98, 1.04, 0.98);
    }
    vec2 v = uv * (vec2(1.0) - uv.yx);
    float vig = pow(max(v.x * v.y * 16.0, 0.0), max(vignette_strength * 0.45, 0.01));
    col *= line_mul * grille * mix(1.0, vig, vignette_strength) * 1.06;
    COLOR = vec4(col, 1.0);
}
"#;

const SHADER_CRT_CLASSIC: &str = r#"shader_type canvas_item;
uniform sampler2D screen_tex : hint_screen_texture, filter_linear;
uniform vec2 uv_min = vec2(0.0, 0.0);
uniform vec2 uv_max = vec2(1.0, 1.0);
uniform vec2 source_size = vec2(320.0, 224.0);
uniform float scanline_strength = 0.35;
uniform float curvature = 0.12;
uniform float vignette_strength = 0.20;

void fragment() {
    vec2 centered = UV * 2.0 - vec2(1.0);
    vec2 offset = centered.yx / mix(999.0, 3.2, clamp(curvature, 0.0, 1.0));
    vec2 uv = centered + centered * offset * offset;
    uv = uv * 0.5 + vec2(0.5);
    if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0) {
        COLOR = vec4(0.0, 0.0, 0.0, 1.0);
    } else {
        vec2 dx = vec2(0.4 / max(source_size.x, 1.0), 0.0);
        vec2 uv_r = mix(uv_min, uv_max, clamp(uv + dx, vec2(0.0), vec2(1.0)));
        vec2 uv_g = mix(uv_min, uv_max, clamp(uv, vec2(0.0), vec2(1.0)));
        vec2 uv_b = mix(uv_min, uv_max, clamp(uv - dx, vec2(0.0), vec2(1.0)));
        vec3 col = vec3(
            texture(screen_tex, uv_r).r,
            texture(screen_tex, uv_g).g,
            texture(screen_tex, uv_b).b
        );
        float scan = sin(uv.y * source_size.y * 3.14159265 * 2.0);
        col *= 1.0 - scanline_strength * 0.55 * (0.5 - 0.5 * scan);
        float sub = mod(floor(FRAGCOORD.x), 3.0);
        vec3 mask = vec3(0.96, 0.96, 1.08);
        if (sub < 0.5) {
            mask = vec3(1.08, 0.96, 0.96);
        } else if (sub < 1.5) {
            mask = vec3(0.96, 1.08, 0.96);
        }
        col *= mask;
        vec2 v = uv * (vec2(1.0) - uv.yx);
        float vig = pow(max(v.x * v.y * 16.0, 0.0), max(vignette_strength * 0.75, 0.01));
        col *= mix(1.0, vig, vignette_strength) * 1.06;
        COLOR = vec4(col, 1.0);
    }
}
"#;

const SHADER_COMPOSITE_DITHER: &str = r#"shader_type canvas_item;
uniform sampler2D screen_tex : hint_screen_texture, filter_linear;
uniform vec2 uv_min = vec2(0.0, 0.0);
uniform vec2 uv_max = vec2(1.0, 1.0);
uniform vec2 source_size = vec2(320.0, 224.0);
uniform float scanline_strength = 0.15;

void fragment() {
    vec2 uv = UV;
    vec2 step_x = vec2(0.75 / max(source_size.x, 1.0), 0.0);
    vec2 uv_c = mix(uv_min, uv_max, clamp(uv, vec2(0.0), vec2(1.0)));
    vec2 uv_l = mix(uv_min, uv_max, clamp(uv - step_x, vec2(0.0), vec2(1.0)));
    vec2 uv_r = mix(uv_min, uv_max, clamp(uv + step_x, vec2(0.0), vec2(1.0)));
    vec3 c0 = texture(screen_tex, uv_c).rgb;
    vec3 c_l = texture(screen_tex, uv_l).rgb;
    vec3 c_r = texture(screen_tex, uv_r).rgb;
    vec3 col = c0 * 0.50 + c_l * 0.25 + c_r * 0.25;
    float scan = sin(uv.y * source_size.y * 3.14159265 * 2.0);
    col *= (1.0 - scanline_strength * 0.25 * (0.5 - 0.5 * scan)) * 1.06;
    COLOR = vec4(col, 1.0);
}
"#;

/// Playfield rectangle and screen-UV bounds handed to post-processing shaders
/// so effects stay strictly inside the rendered game frame and never touch
/// pillarbox margins.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PlayfieldShaderRect {
    pub(crate) rect: Rect2,
    pub(crate) uv_min: Vector2,
    pub(crate) uv_max: Vector2,
    pub(crate) logical_size: Vector2,
}

impl PlayfieldShaderRect {
    pub(crate) fn compute(
        viewport_size: Vector2,
        playfield_size: Vector2,
        logical_size: Vector2,
    ) -> Self {
        let vw = viewport_size.x.max(1.0);
        let vh = viewport_size.y.max(1.0);
        let margins = PillarboxMargins::compute(viewport_size, playfield_size);
        let rect = margins.playfield;
        let uv_min = Vector2::new(
            (rect.position.x / vw).clamp(0.0, 1.0),
            (rect.position.y / vh).clamp(0.0, 1.0),
        );
        let uv_max = Vector2::new(
            ((rect.position.x + rect.size.x) / vw).clamp(uv_min.x, 1.0),
            ((rect.position.y + rect.size.y) / vh).clamp(uv_min.y, 1.0),
        );
        Self {
            rect,
            uv_min,
            uv_max,
            logical_size: Vector2::new(logical_size.x.max(1.0), logical_size.y.max(1.0)),
        }
    }

    /// Maps a playfield-local `UV` in `[0, 1]^2` into full-viewport `screen_tex` UV space.
    #[cfg(test)]
    pub(crate) fn map_uv(self, local_uv: Vector2) -> Vector2 {
        let u = local_uv.x.clamp(0.0, 1.0);
        let v = local_uv.y.clamp(0.0, 1.0);
        Vector2::new(
            self.uv_min.x + (self.uv_max.x - self.uv_min.x) * u,
            self.uv_min.y + (self.uv_max.y - self.uv_min.y) * v,
        )
    }
}

impl Default for PlayfieldShaderRect {
    fn default() -> Self {
        let base = Vector2::new(BASE_WIDTH, BASE_HEIGHT);
        Self::compute(base, base, base)
    }
}

#[derive(GodotClass)]
#[class(base=CanvasLayer, no_init)]
pub(crate) struct PostProcessLayer {
    base: Base<CanvasLayer>,
    rect: Option<Gd<ColorRect>>,
    active_preset: Option<ShaderPreset>,
    playfield: PlayfieldShaderRect,
}

impl PostProcessLayer {
    pub(crate) fn create() -> Gd<Self> {
        Gd::from_init_fn(|base| Self {
            base,
            rect: None,
            active_preset: None,
            playfield: PlayfieldShaderRect::default(),
        })
    }

    pub(crate) fn disable(&mut self) {
        let Some(rect) = self.rect.as_mut() else {
            return;
        };
        if rect.is_visible() || self.active_preset != Some(ShaderPreset::CrispRaw) {
            rect.set_visible(false);
            rect.set_material(Gd::<Material>::null_arg());
            self.active_preset = Some(ShaderPreset::CrispRaw);
        }
    }

    pub(crate) fn shutdown(&mut self) {
        self.disable();
    }

    pub(crate) fn sync_playfield(
        &mut self,
        viewport_size: Vector2,
        playfield_size: Vector2,
        logical_size: Vector2,
    ) {
        let next = PlayfieldShaderRect::compute(viewport_size, playfield_size, logical_size);
        if self.playfield == next {
            return;
        }
        self.playfield = next;
        self.apply_playfield_to_rect();
    }

    fn apply_playfield_to_rect(&mut self) {
        let pf = self.playfield;
        let Some(rect) = self.rect.as_mut() else {
            return;
        };
        rect.set_position(pf.rect.position);
        rect.set_size(pf.rect.size);
        if let Some(material) = rect.get_material()
            && let Ok(mut mat) = material.try_cast::<ShaderMaterial>()
        {
            mat.set_shader_parameter("uv_min", &pf.uv_min.to_variant());
            mat.set_shader_parameter("uv_max", &pf.uv_max.to_variant());
            mat.set_shader_parameter("source_size", &pf.logical_size.to_variant());
        }
    }

    pub(crate) fn apply(&mut self, graphics: &GraphicsSettings, neutral: bool) {
        if neutral || graphics.shader == ShaderPreset::CrispRaw {
            self.disable();
            return;
        }
        let code = shader_code(graphics.shader);
        let Some(rect) = self.rect.as_mut() else {
            return;
        };
        if self.active_preset != Some(graphics.shader) {
            let mut shader = Shader::new_gd();
            shader.set_code(code);
            let mut material = ShaderMaterial::new_gd();
            material.set_shader(&shader);
            rect.set_material(&material);
            self.active_preset = Some(graphics.shader);
        }
        let pf = self.playfield;
        rect.set_position(pf.rect.position);
        rect.set_size(pf.rect.size);
        if let Some(material) = rect.get_material()
            && let Ok(mut mat) = material.try_cast::<ShaderMaterial>()
        {
            mat.set_shader_parameter("uv_min", &pf.uv_min.to_variant());
            mat.set_shader_parameter("uv_max", &pf.uv_max.to_variant());
            mat.set_shader_parameter("source_size", &pf.logical_size.to_variant());
            mat.set_shader_parameter(
                "scanline_strength",
                &(f32::from(graphics.scanline_strength_pct) / 100.0).to_variant(),
            );
            mat.set_shader_parameter(
                "curvature",
                &(f32::from(graphics.curvature_pct) / 100.0).to_variant(),
            );
            mat.set_shader_parameter(
                "vignette_strength",
                &(f32::from(graphics.vignette_pct) / 100.0).to_variant(),
            );
        }
        rect.set_visible(true);
    }
}

pub(crate) fn shader_code(preset: ShaderPreset) -> &'static str {
    match preset {
        ShaderPreset::CrispRaw => "",
        ShaderPreset::SharpBilinear => SHADER_SHARP_BILINEAR,
        ShaderPreset::CrtSubtle => SHADER_CRT_SUBTLE,
        ShaderPreset::CrtClassic => SHADER_CRT_CLASSIC,
        ShaderPreset::CompositeDither => SHADER_COMPOSITE_DITHER,
    }
}

#[godot_api]
impl ICanvasLayer for PostProcessLayer {
    fn ready(&mut self) {
        self.base_mut()
            .set_layer(crate::shell_ui::LAYER_POST_PROCESS);
        let mut rect = ColorRect::new_alloc();
        rect.set_mouse_filter(MouseFilter::IGNORE);
        rect.set_color(Color::from_rgba(1.0, 1.0, 1.0, 1.0));
        rect.set_visible(false);
        self.base_mut().add_child(&rect);
        self.rect = Some(rect);
        self.apply_playfield_to_rect();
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
    fn every_shader_preset_has_expected_source_and_playfield_uv_invariants() {
        assert!(shader_code(ShaderPreset::CrispRaw).is_empty());
        for preset in [
            ShaderPreset::SharpBilinear,
            ShaderPreset::CrtSubtle,
            ShaderPreset::CrtClassic,
            ShaderPreset::CompositeDither,
        ] {
            let code = shader_code(preset);
            assert!(code.contains("shader_type canvas_item;"), "{preset:?}");
            assert!(code.contains("hint_screen_texture"), "{preset:?}");
            assert!(code.contains("uniform vec2 uv_min"), "{preset:?}");
            assert!(code.contains("uniform vec2 uv_max"), "{preset:?}");
            assert!(code.contains("uniform vec2 source_size"), "{preset:?}");
            assert!(
                !code.contains("SCREEN_UV"),
                "{preset:?} must operate on playfield-local UV, never full-window SCREEN_UV"
            );
        }

        let sharp = shader_code(ShaderPreset::SharpBilinear);
        assert!(sharp.contains("filter_nearest"));
        assert!(sharp.contains("fwidth("));
        assert!(
            sharp.contains("c00")
                && sharp.contains("c10")
                && sharp.contains("c01")
                && sharp.contains("c11")
        );

        for crt in [ShaderPreset::CrtSubtle, ShaderPreset::CrtClassic] {
            let code = shader_code(crt);
            assert!(code.contains("mod(floor(FRAGCOORD.x), 3.0)"), "{crt:?}");
            assert!(code.contains("1.06"), "{crt:?}");
        }
        assert!(shader_code(ShaderPreset::CompositeDither).contains("1.06"));
    }

    #[test]
    fn playfield_shader_rect_covers_4x3_widescreen_stretch_and_integer_letterbox() {
        let vp = Vector2::new(1920.0, 1080.0);

        // 1. 4:3 Fit on 1080p -> centered 1440x1080 playfield with 240px pillarboxes.
        let plan_4x3 = compute_viewport(ViewportInput {
            window_w: vp.x,
            window_h: vp.y,
            aspect: AspectMode::Retail4x3,
            scaling: ScalingMode::Fit,
            smart_room_pillarbox: true,
            is_full_field: true,
            map_pixel_size: Some((1024.0, 1024.0)),
        });
        let pf_4x3 = PlayfieldShaderRect::compute(
            vp,
            Vector2::new(
                plan_4x3.mask_world_w * plan_4x3.zoom_x,
                plan_4x3.mask_world_h * plan_4x3.zoom_y,
            ),
            Vector2::new(plan_4x3.mask_world_w, plan_4x3.mask_world_h),
        );
        assert_eq!(pf_4x3.rect.position, Vector2::new(240.0, 0.0));
        assert!(approx(pf_4x3.rect.size.x, 1440.0));
        assert!(approx(pf_4x3.rect.size.y, 1080.0));
        assert!(approx(pf_4x3.uv_min.x, 240.0 / 1920.0));
        assert!(approx(pf_4x3.uv_min.y, 0.0));
        assert!(approx(pf_4x3.uv_max.x, 1680.0 / 1920.0));
        assert!(approx(pf_4x3.uv_max.y, 1.0));
        assert_eq!(pf_4x3.logical_size, Vector2::new(320.0, 224.0));
        assert!(approx(pf_4x3.map_uv(Vector2::new(0.0, 0.5)).x, 0.125));
        assert!(approx(pf_4x3.map_uv(Vector2::new(0.5, 0.5)).x, 0.5));
        assert!(approx(pf_4x3.map_uv(Vector2::new(1.0, 0.5)).x, 0.875));

        // 2. 16:9 Widescreen Fit on 1080p -> full viewport, expanded logical width.
        let plan_wide = compute_viewport(ViewportInput {
            window_w: vp.x,
            window_h: vp.y,
            aspect: AspectMode::WidescreenField,
            scaling: ScalingMode::Fit,
            smart_room_pillarbox: true,
            is_full_field: true,
            map_pixel_size: Some((1024.0, 1024.0)),
        });
        let pf_wide = PlayfieldShaderRect::compute(
            vp,
            Vector2::new(
                plan_wide.mask_world_w * plan_wide.zoom_x,
                plan_wide.mask_world_h * plan_wide.zoom_y,
            ),
            Vector2::new(plan_wide.mask_world_w, plan_wide.mask_world_h),
        );
        assert_eq!(pf_wide.rect.position, Vector2::ZERO);
        assert!(approx(pf_wide.rect.size.x, 1920.0));
        assert!(approx(pf_wide.rect.size.y, 1080.0));
        assert!(approx(pf_wide.uv_min.x, 0.0) && approx(pf_wide.uv_min.y, 0.0));
        assert!(approx(pf_wide.uv_max.x, 1.0) && approx(pf_wide.uv_max.y, 1.0));
        assert!(approx(pf_wide.logical_size.x, 224.0 * 16.0 / 9.0));
        assert_eq!(pf_wide.logical_size.y, 224.0);

        // 3. Stretch on 1080p -> full viewport, logical 320x224.
        let pf_stretch = PlayfieldShaderRect::compute(vp, vp, Vector2::new(320.0, 224.0));
        assert_eq!(pf_stretch.rect, Rect2::new(Vector2::ZERO, vp));
        assert_eq!(pf_stretch.uv_min, Vector2::ZERO);
        assert_eq!(pf_stretch.uv_max, Vector2::ONE);
        assert_eq!(pf_stretch.logical_size, Vector2::new(320.0, 224.0));

        // 4. Integer SquarePixels letterbox on 1080p -> 4x = 1280x896 centered at (320, 92).
        let plan_int = compute_viewport(ViewportInput {
            window_w: vp.x,
            window_h: vp.y,
            aspect: AspectMode::SquarePixels,
            scaling: ScalingMode::Integer,
            smart_room_pillarbox: true,
            is_full_field: false,
            map_pixel_size: Some((320.0, 224.0)),
        });
        let pf_int = PlayfieldShaderRect::compute(
            vp,
            Vector2::new(BASE_WIDTH * plan_int.zoom_x, BASE_HEIGHT * plan_int.zoom_y),
            Vector2::new(BASE_WIDTH, BASE_HEIGHT),
        );
        assert_eq!(
            pf_int.rect,
            Rect2::new(Vector2::new(320.0, 92.0), Vector2::new(1280.0, 896.0))
        );
        assert!(approx(pf_int.uv_min.x, 320.0 / 1920.0));
        assert!(approx(pf_int.uv_min.y, 92.0 / 1080.0));
        assert!(approx(pf_int.uv_max.x, 1600.0 / 1920.0));
        assert!(approx(pf_int.uv_max.y, 988.0 / 1080.0));
        assert_eq!(pf_int.logical_size, Vector2::new(320.0, 224.0));
        // Out-of-range local UV clamps strictly inside [uv_min, uv_max].
        assert_eq!(
            pf_int.map_uv(Vector2::new(-0.5, 2.0)),
            Vector2::new(pf_int.uv_min.x, pf_int.uv_max.y)
        );
    }
}
