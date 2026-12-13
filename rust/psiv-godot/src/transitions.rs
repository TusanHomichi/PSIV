//! Godot layer order and accessibility colours for the shared covers.

use godot::classes::{ColorRect, Material, Shader, ShaderMaterial};
use godot::prelude::*;
use psiv_frame::display::CoverPlane;
use psiv_frame::transitions::{TransitionKind, TransitionVisual};

/// The field's single screen read, below the later post-process canvas.
/// A vec4 holds four consecutive channel values. Each RGB component reads
/// its byte from the shared transfer without a hardware alpha blend.
const COVER: &str = r#"shader_type canvas_item;
render_mode unshaded, blend_disabled;
uniform sampler2D game_pixels : hint_screen_texture, filter_nearest, repeat_disable;
uniform vec4 channels[64];

float remap(float sample_value) {
    int index = int(round(clamp(sample_value, 0.0, 1.0) * 255.0));
    return channels[index / 4][index % 4];
}

void fragment() {
    vec3 pixel = textureLod(game_pixels, SCREEN_UV, 0.0).rgb;
    COLOR = vec4(remap(pixel.r), remap(pixel.g), remap(pixel.b), 1.0);
}"#;

#[derive(Default)]
pub(super) struct FadeMaterial {
    shader: Option<Gd<ShaderMaterial>>,
    level: Option<u8>,
}

impl FadeMaterial {
    /// Only the first rectangle draws a partial full-screen black cover.
    /// Full black, wipes, entry bands and accessibility colours keep the
    /// ordinary solid material. Hidden rectangles never sample the screen.
    pub(super) fn apply(&mut self, rect: &mut Gd<ColorRect>, visual: TransitionVisual) {
        let Some(channels) = visual.black_ramp() else {
            if self.level.take().is_some() {
                rect.set_material(Gd::<Material>::null_arg());
            }
            return;
        };
        if self.level == Some(visual.level) {
            return;
        }
        let material = self.shader.get_or_insert_with(|| {
            let mut shader = Shader::new_gd();
            shader.set_code(COVER);
            let mut mat = ShaderMaterial::new_gd();
            mat.set_shader(&shader);
            mat
        });
        let mut packed = PackedColorArray::new();
        for &[r, g, b, a] in channels.as_chunks::<4>().0 {
            packed.push(Color::from_rgba8(r, g, b, a));
        }
        material.set_shader_parameter("channels", &packed.to_variant());
        if self.level.is_none() {
            rect.set_material(&*material);
        }
        self.level = Some(visual.level);
    }
}

/// Scene fades sit below field windows. A uniform screen replaces every
/// field surface, including a window whose text has already returned.
pub(crate) fn z_index(kind: TransitionKind) -> i32 {
    match kind.plane() {
        CoverPlane::AboveWindows => super::dialogue::Z_INDEX + 100,
        CoverPlane::Scene => 600,
        CoverPlane::Field => 25,
    }
}

/// Converts a cartridge CRAM transition RGB triple into the screen overlay color,
/// softly attenuating bright full-screen flashes when accessibility `reduce_flashes`
/// is enabled outside `verification_neutral`.
pub(crate) fn cram_transition_color(
    rgb: [u8; 3],
    reduce_flashes: bool,
    neutral: bool,
) -> godot::prelude::Color {
    let [r, g, b] = rgb;
    if neutral || !reduce_flashes {
        return godot::prelude::Color::from_rgba8(r, g, b, 255);
    }
    let rf = f32::from(r) / 255.0;
    let gf = f32::from(g) / 255.0;
    let bf = f32::from(b) / 255.0;
    let luma = 0.299 * rf + 0.587 * gf + 0.114 * bf;
    if luma > 0.60 {
        let scale = 0.45 / luma;
        godot::prelude::Color::from_rgba(rf * scale, gf * scale, bf * scale, 0.62)
    } else {
        godot::prelude::Color::from_rgba8(r, g, b, 255)
    }
}

#[cfg(test)]
mod tests {
    use super::{TransitionKind, cram_transition_color, z_index};

    #[test]
    fn transition_layer_order_keeps_scene_fades_below_windows_and_entry_above() {
        let band = psiv_runtime::EventBattleBand {
            top: 104,
            bottom: 120,
            word: 0xEEE,
        };
        assert!(z_index(TransitionKind::Band(band)) > crate::dialogue::Z_INDEX);
        assert!(z_index(TransitionKind::Screen(0xCCC)) > crate::dialogue::Z_INDEX);
        assert!(z_index(TransitionKind::SceneFadeOut) < crate::dialogue::Z_INDEX);
    }

    #[test]
    fn reduce_flashes_attenuates_bright_cram_screens_unless_verification_neutral() {
        let white = cram_transition_color([255, 255, 255], true, true);
        assert_eq!(white.a, 1.0);
        assert!((white.r - 1.0).abs() < 1e-5);

        let softened = cram_transition_color([255, 255, 255], true, false);
        assert!(softened.r < 0.5 && softened.a < 0.7);

        let dark = cram_transition_color([0, 0, 0], true, false);
        assert_eq!(dark.r, 0.0);
        assert_eq!(dark.a, 1.0);
    }
}
