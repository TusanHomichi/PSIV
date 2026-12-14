//! Native window CRAM line shader material.
//!
//! Scene panels, pictures, opening art, text-plane glyphs and field surfaces
//! recolour indexed art in `psiv-frame` directly from [`psiv_frame::palette::CramState`].
//! This module only builds and updates the `ShaderMaterial` that recolours
//! Godot's native window nodes (`window_palette::WindowFamily`).

use godot::prelude::*;

/// The native windows (`window_palette::WindowFamily`) draw tiles, glyphs
/// and portraits cut from art baked in line 2's `Pal_Init_Line_3` colours,
/// each pixel one of its sixteen. The shader finds a pixel's colour among
/// `baked` (indices 1-15; 0 is the transparent colour) and draws the live
/// word at that index instead, so the window follows line 2 of the CRAM
/// (the software frame draws the same rule from the art's indices,
/// `psiv_frame::software`). Line 2's baked colours
/// are distinct apart from index 0's black, which index 1 shares; no window
/// pixel is an opaque index 0.
const WINDOW_LINE_SHADER: &str = r#"
shader_type canvas_item;
render_mode unshaded;
uniform vec3 baked[16];
uniform vec3 live[16];
varying vec4 tint;
void vertex() {
    tint = COLOR;
}
void fragment() {
    vec4 pixel = texture(TEXTURE, UV);
    ivec3 found = ivec3(round(pixel.rgb * 255.0));
    vec3 rgb = pixel.rgb;
    for (int i = 1; i < 16; i++) {
        if (ivec3(round(baked[i] * 255.0)) == found) {
            rgb = live[i];
            break;
        }
    }
    COLOR = vec4(rgb, pixel.a) * tint;
}
"#;

/// A material for the nodes whose art is baked in line 2's colours. The
/// shell makes one and attaches it to every `window_palette::WindowNode`.
pub(crate) fn window_line_material() -> Gd<godot::classes::ShaderMaterial> {
    let mut shader = godot::classes::Shader::new_gd();
    shader.set_code(WINDOW_LINE_SHADER);
    let mut material = godot::classes::ShaderMaterial::new_gd();
    material.set_shader(&shader);
    material
}

/// Points `material` at `line`: the art's baked words and the live ones.
pub(crate) fn set_window_line(
    material: &mut Gd<godot::classes::ShaderMaterial>,
    line: &crate::window_palette::WindowLine,
) {
    let colours = |words: &[u16; 16]| {
        let mut array = PackedVector3Array::new();
        for &word in words {
            let [r, g, b] = psiv_data::color::cram_rgb(word);
            array.push(Vector3::new(
                f32::from(r) / 255.0,
                f32::from(g) / 255.0,
                f32::from(b) / 255.0,
            ));
        }
        array
    };
    material.set_shader_parameter("baked", &colours(&line.baked).to_variant());
    material.set_shader_parameter("live", &colours(&line.live).to_variant());
}
