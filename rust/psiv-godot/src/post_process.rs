//! Full-screen GL-Compatibility (`gl_compatibility`) post-processing shaders.
//!
//! Uses a single `CanvasLayer` (`layer = 90`, below UI overlays at `100..=110`)
//! with a `ColorRect` reading `hint_screen_texture`. Disabled and hidden cleanly
//! when `ShaderPreset::CrispRaw` or `verification_neutral` is active.

use godot::classes::control::{LayoutPreset, MouseFilter};
use godot::classes::{CanvasLayer, ColorRect, ICanvasLayer, Material, Shader, ShaderMaterial};
use godot::prelude::*;
use psiv_data::{GraphicsSettings, ShaderPreset};

const SHADER_SHARP_BILINEAR: &str = r#"shader_type canvas_item;
uniform sampler2D screen_tex : hint_screen_texture, filter_linear_mipmap;
uniform vec2 source_size = vec2(320.0, 224.0);

void fragment() {
    vec2 texel = SCREEN_UV * source_size;
    vec2 f = fract(texel);
    vec2 w = max(fwidth(texel), vec2(0.0001));
    vec2 s = clamp((f - 0.5) / w + 0.5, 0.0, 1.0);
    vec2 snapped = (floor(texel) + s) / source_size;
    COLOR = texture(screen_tex, clamp(snapped, vec2(0.0), vec2(1.0)));
}
"#;

const SHADER_CRT_SUBTLE: &str = r#"shader_type canvas_item;
uniform sampler2D screen_tex : hint_screen_texture, filter_linear;
uniform vec2 source_size = vec2(320.0, 224.0);
uniform float scanline_strength = 0.25;
uniform float vignette_strength = 0.15;

void fragment() {
    vec3 col = texture(screen_tex, SCREEN_UV).rgb;
    float scan = sin(SCREEN_UV.y * source_size.y * 3.14159265 * 2.0);
    float line_mul = 1.0 - scanline_strength * 0.35 * (0.5 - 0.5 * scan);
    float grille = 1.0 - 0.04 * sin(SCREEN_UV.x * source_size.x * 3.14159265 * 3.0);
    vec2 v = SCREEN_UV * (1.0 - SCREEN_UV.yx);
    float vig = pow(max(v.x * v.y * 16.0, 0.0), max(vignette_strength * 0.45, 0.01));
    col *= line_mul * grille * mix(1.0, vig, vignette_strength);
    COLOR = vec4(col, 1.0);
}
"#;

const SHADER_CRT_CLASSIC: &str = r#"shader_type canvas_item;
uniform sampler2D screen_tex : hint_screen_texture, filter_linear;
uniform vec2 source_size = vec2(320.0, 224.0);
uniform float scanline_strength = 0.35;
uniform float curvature = 0.12;
uniform float vignette_strength = 0.20;

void fragment() {
    vec2 centered = SCREEN_UV * 2.0 - 1.0;
    vec2 offset = centered.yx / mix(999.0, 3.2, clamp(curvature, 0.0, 1.0));
    vec2 uv = centered + centered * offset * offset;
    uv = uv * 0.5 + 0.5;
    if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0) {
        COLOR = vec4(0.0, 0.0, 0.0, 1.0);
    } else {
        vec2 dx = vec2(0.4 / source_size.x, 0.0);
        float r = texture(screen_tex, uv + dx).r;
        float g = texture(screen_tex, uv).g;
        float b = texture(screen_tex, uv - dx).b;
        vec3 col = vec3(r, g, b);
        float scan = sin(uv.y * source_size.y * 3.14159265 * 2.0);
        col *= 1.0 - scanline_strength * 0.55 * (0.5 - 0.5 * scan);
        float mask = mix(0.92, 1.04, 0.5 + 0.5 * sin(uv.x * source_size.x * 3.14159265 * 3.0));
        col *= mask;
        vec2 v = uv * (1.0 - uv.yx);
        float vig = pow(max(v.x * v.y * 16.0, 0.0), max(vignette_strength * 0.75, 0.01));
        col *= mix(1.0, vig, vignette_strength);
        COLOR = vec4(col, 1.0);
    }
}
"#;

const SHADER_COMPOSITE_DITHER: &str = r#"shader_type canvas_item;
uniform sampler2D screen_tex : hint_screen_texture, filter_linear;
uniform vec2 source_size = vec2(320.0, 224.0);
uniform float scanline_strength = 0.15;

void fragment() {
    vec2 step_x = vec2(0.75 / source_size.x, 0.0);
    vec3 c0 = texture(screen_tex, SCREEN_UV).rgb;
    vec3 c_l = texture(screen_tex, clamp(SCREEN_UV - step_x, vec2(0.0), vec2(1.0))).rgb;
    vec3 c_r = texture(screen_tex, clamp(SCREEN_UV + step_x, vec2(0.0), vec2(1.0))).rgb;
    vec3 col = c0 * 0.50 + c_l * 0.25 + c_r * 0.25;
    float scan = sin(SCREEN_UV.y * source_size.y * 3.14159265 * 2.0);
    col *= 1.0 - scanline_strength * 0.25 * (0.5 - 0.5 * scan);
    COLOR = vec4(col, 1.0);
}
"#;

#[derive(GodotClass)]
#[class(base=CanvasLayer, no_init)]
pub(crate) struct PostProcessLayer {
    base: Base<CanvasLayer>,
    rect: Option<Gd<ColorRect>>,
    active_preset: Option<ShaderPreset>,
}

impl PostProcessLayer {
    pub(crate) fn create() -> Gd<Self> {
        Gd::from_init_fn(|base| Self {
            base,
            rect: None,
            active_preset: None,
        })
    }

    pub(crate) fn apply(&mut self, graphics: &GraphicsSettings, neutral: bool) {
        let Some(rect) = self.rect.as_mut() else {
            return;
        };
        if neutral || graphics.shader == ShaderPreset::CrispRaw {
            rect.set_visible(false);
            rect.set_material(Gd::<Material>::null_arg());
            self.active_preset = Some(ShaderPreset::CrispRaw);
            return;
        }
        let code = shader_code(graphics.shader);
        if self.active_preset != Some(graphics.shader) {
            let mut shader = Shader::new_gd();
            shader.set_code(code);
            let mut material = ShaderMaterial::new_gd();
            material.set_shader(&shader);
            rect.set_material(&material);
            self.active_preset = Some(graphics.shader);
        }
        if let Some(material) = rect.get_material()
            && let Ok(mut mat) = material.try_cast::<ShaderMaterial>()
        {
            mat.set_shader_parameter("source_size", &Vector2::new(320.0, 224.0).to_variant());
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
        rect.set_anchors_preset(LayoutPreset::FULL_RECT);
        rect.set_mouse_filter(MouseFilter::IGNORE);
        rect.set_color(Color::from_rgba(1.0, 1.0, 1.0, 1.0));
        rect.set_visible(false);
        self.base_mut().add_child(&rect);
        self.rect = Some(rect);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_shader_preset_has_expected_source() {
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
        }
    }
}
