//! Procedural Algo starfield backdrop for standalone screens (`SetupBackdrop`)
//! and 2-pass Kawase frosted-glass blur backdrop for overlays (`BlurBackdrop`).

use godot::classes::back_buffer_copy::CopyMode;
use godot::classes::canvas_item::TextureFilter;
use godot::classes::control::{LayoutPreset, MouseFilter};
use godot::classes::image::Format;
use godot::classes::{
    BackBufferCopy, CanvasLayer, ColorRect, Control, IControl, Image, ImageTexture, Shader,
    ShaderMaterial,
};
use godot::prelude::*;

const BACKDROP_W: i32 = 320;
const BACKDROP_H: i32 = 200;

const SHADER_KAWASE_PASS: &str = r#"shader_type canvas_item;
uniform sampler2D screen_tex : hint_screen_texture, filter_linear;
uniform float offset_px = 1.5;
uniform float max_u = 1.0;
uniform vec4 tint = vec4(0.0, 0.0, 0.0, 0.0);

void fragment() {
    vec2 d = SCREEN_PIXEL_SIZE * offset_px;
    vec2 lo = vec2(0.0005);
    vec2 hi = vec2(max(max_u - 0.0005, 0.001), 0.9995);
    vec3 c = texture(screen_tex, clamp(SCREEN_UV + vec2(-d.x, -d.y), lo, hi)).rgb;
    c += texture(screen_tex, clamp(SCREEN_UV + vec2( d.x, -d.y), lo, hi)).rgb;
    c += texture(screen_tex, clamp(SCREEN_UV + vec2(-d.x,  d.y), lo, hi)).rgb;
    c += texture(screen_tex, clamp(SCREEN_UV + vec2( d.x,  d.y), lo, hi)).rgb;
    vec3 blurred = c * 0.25;
    COLOR = vec4(mix(blurred, tint.rgb, tint.a), 1.0);
}
"#;

/// Procedural 16-bit space starfield backdrop baked at 320x200 with a
/// checkerboard-dithered cosmic nebula band, distant twin-star glow, moon,
/// planet horizon, and ~12 Hz twinkling stars.
#[derive(GodotClass)]
#[class(base=Control)]
pub(crate) struct SetupBackdrop {
    base: Base<Control>,
    texture: Option<Gd<ImageTexture>>,
    elapsed: f64,
    last_redraw: f64,
}

impl SetupBackdrop {
    fn build_backdrop_texture() -> Option<Gd<ImageTexture>> {
        let mut pixels = PackedByteArray::new();
        pixels.resize((BACKDROP_W * BACKDROP_H * 4) as usize);
        let data = pixels.as_mut_slice();

        let planet_cx = BACKDROP_W as f32 * 0.90;
        let planet_cy = BACKDROP_H as f32 * 1.24;
        let planet_r = BACKDROP_H as f32 * 0.62;
        let moon_cx = BACKDROP_W as f32 * 0.13;
        let moon_cy = BACKDROP_H as f32 * 0.21;
        let moon_r = 13.0_f32;
        let star_cx = BACKDROP_W as f32 * 0.86;
        let star_cy = BACKDROP_H as f32 * 0.20;

        for y in 0..BACKDROP_H {
            let fy = y as f32;
            let ny = fy / BACKDROP_H as f32;
            for x in 0..BACKDROP_W {
                let fx = x as f32;
                let nx = fx / BACKDROP_W as f32;
                let checker = (x + y) & 1 == 0;
                let sparse = (x & 1 == 0) && (y & 1 == 0);

                let band_center = 0.24 + 0.44 * nx + 0.06 * (nx * std::f32::consts::TAU).sin();
                let dist = ((ny - band_center) * 2.1).abs();
                let mut rgb: [u8; 3] = if dist < 0.14 {
                    if checker { [18, 42, 108] } else { [13, 33, 92] }
                } else if dist < 0.26 {
                    if checker { [13, 32, 88] } else { [9, 23, 68] }
                } else if dist < 0.40 {
                    if checker { [8, 20, 60] } else { [5, 13, 42] }
                } else if dist < 0.56 {
                    if sparse { [6, 14, 44] } else { [3, 6, 20] }
                } else {
                    [3, 5, 16]
                };

                let sdx = (fx - star_cx).abs();
                let sdy = (fy - star_cy).abs();
                let sd = (sdx * sdx + sdy * sdy).sqrt();
                if sd <= 2.2 {
                    rgb = [252, 238, 178];
                } else if (sdx <= 0.6 && sdy <= 9.0) || (sdy <= 0.6 && sdx <= 9.0) {
                    if checker || sd <= 5.0 {
                        rgb = [228, 184, 92];
                    }
                } else if sd <= 8.5 {
                    if checker {
                        rgb = [88, 66, 48];
                    }
                } else if sd <= 15.0 && sparse {
                    rgb = [34, 28, 46];
                }

                let mdx = fx - moon_cx;
                let mdy = fy - moon_cy;
                let md = (mdx * mdx + mdy * mdy).sqrt();
                if md <= moon_r + 1.5 {
                    let shade = (mdx * 0.7 - mdy * 0.7) / moon_r;
                    if md > moon_r {
                        if checker {
                            rgb = [40, 88, 128];
                        }
                    } else if shade > 0.35 {
                        rgb = if checker {
                            [132, 190, 212]
                        } else {
                            [98, 152, 188]
                        };
                    } else if shade > -0.15 {
                        rgb = if checker {
                            [66, 114, 162]
                        } else {
                            [46, 84, 134]
                        };
                    } else {
                        rgb = if checker { [24, 46, 88] } else { [14, 28, 60] };
                    }
                }

                let pdx = fx - planet_cx;
                let pdy = fy - planet_cy;
                let pd = (pdx * pdx + pdy * pdy).sqrt();
                if pd <= planet_r + 3.0 {
                    let band = ((fx * 0.06 + fy * 0.11).sin() * 0.5 + 0.5) > 0.55;
                    if pd > planet_r {
                        if checker {
                            rgb = [46, 164, 174];
                        }
                    } else if pd > planet_r - 3.0 {
                        rgb = [98, 224, 216];
                    } else if pd > planet_r - 8.5 {
                        rgb = if checker {
                            [42, 152, 168]
                        } else {
                            [26, 108, 142]
                        };
                    } else if pd > planet_r - 22.0 {
                        rgb = if band && checker {
                            [30, 112, 140]
                        } else if checker {
                            [18, 78, 116]
                        } else {
                            [12, 54, 94]
                        };
                    } else {
                        rgb = if band && checker {
                            [16, 62, 98]
                        } else if checker {
                            [10, 38, 74]
                        } else {
                            [7, 26, 56]
                        };
                    }
                }

                let idx = ((y * BACKDROP_W + x) * 4) as usize;
                data[idx] = rgb[0];
                data[idx + 1] = rgb[1];
                data[idx + 2] = rgb[2];
                data[idx + 3] = 255;
            }
        }

        let image = Image::create_from_data(BACKDROP_W, BACKDROP_H, false, Format::RGBA8, &pixels)?;
        ImageTexture::create_from_image(&image)
    }
}

#[godot_api]
impl IControl for SetupBackdrop {
    fn init(base: Base<Control>) -> Self {
        Self {
            base,
            texture: None,
            elapsed: 0.0,
            last_redraw: -1.0,
        }
    }

    fn ready(&mut self) {
        self.base_mut()
            .set_anchors_and_offsets_preset(LayoutPreset::FULL_RECT);
        self.base_mut().set_mouse_filter(MouseFilter::IGNORE);
        self.base_mut().set_texture_filter(TextureFilter::NEAREST);
        self.texture = Self::build_backdrop_texture();
        self.base_mut().queue_redraw();
    }

    fn process(&mut self, delta: f64) {
        self.elapsed += delta;
        if self.elapsed - self.last_redraw >= 0.08 {
            self.last_redraw = self.elapsed;
            self.base_mut().queue_redraw();
        }
    }

    fn draw(&mut self) {
        let size = self.base().get_size();
        let w = size.x.max(1.0);
        let h = size.y.max(1.0);

        if let Some(tex) = self.texture.clone() {
            self.base_mut().draw_texture_rect(
                &tex,
                Rect2::new(Vector2::ZERO, Vector2::new(w, h)),
                false,
            );
        } else {
            self.base_mut().draw_rect(
                Rect2::new(Vector2::ZERO, Vector2::new(w, h)),
                Color::from_rgb(0.012, 0.02, 0.063),
            );
        }

        let sx_scale = w / BACKDROP_W as f32;
        let sy_scale = h / BACKDROP_H as f32;
        let planet_cx = BACKDROP_W as f32 * 0.90;
        let planet_cy = BACKDROP_H as f32 * 1.24;
        let planet_r = BACKDROP_H as f32 * 0.62 + 3.0;
        let moon_cx = BACKDROP_W as f32 * 0.13;
        let moon_cy = BACKDROP_H as f32 * 0.21;
        let moon_r = 16.0_f32;

        let mut seed: u32 = 0x5053_4956;
        let step_rng = |s: &mut u32| -> u32 {
            *s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *s
        };
        for i in 0..135 {
            let gx = (step_rng(&mut seed) % BACKDROP_W as u32) as f32;
            let gy = (step_rng(&mut seed) % BACKDROP_H as u32) as f32;
            let kind = step_rng(&mut seed) % 12;
            let phase = (step_rng(&mut seed) % 628) as f64 / 100.0;

            let pdx = gx - planet_cx;
            let pdy = gy - planet_cy;
            let mdx = gx - moon_cx;
            let mdy = gy - moon_cy;
            if pdx * pdx + pdy * pdy <= planet_r * planet_r
                || mdx * mdx + mdy * mdy <= moon_r * moon_r
            {
                continue;
            }

            let pulse = (self.elapsed * 2.4 + phase).sin() as f32 * 0.24 + 0.76;
            let base_color = match kind {
                0 => Color::from_rgb(0.48, 0.95, 0.92),
                1 | 2 => Color::from_rgb(0.48, 0.72, 1.0),
                3 => Color::from_rgb(0.98, 0.85, 0.48),
                _ => Color::from_rgb(0.88, 0.93, 1.0),
            };
            let alpha = if i % 4 == 0 {
                0.96 * pulse
            } else {
                0.58 * pulse
            };
            let color = Color::from_rgba(base_color.r, base_color.g, base_color.b, alpha);
            let px_x = gx * sx_scale;
            let px_y = gy * sy_scale;
            let dot_w = sx_scale.max(2.0);
            let dot_h = sy_scale.max(2.0);
            self.base_mut().draw_rect(
                Rect2::new(Vector2::new(px_x, px_y), Vector2::new(dot_w, dot_h)),
                color,
            );
            if i % 19 == 0 {
                let arm = Color::from_rgba(base_color.r, base_color.g, base_color.b, alpha * 0.48);
                self.base_mut().draw_rect(
                    Rect2::new(
                        Vector2::new(px_x - dot_w, px_y),
                        Vector2::new(dot_w * 3.0, dot_h),
                    ),
                    arm,
                );
                self.base_mut().draw_rect(
                    Rect2::new(
                        Vector2::new(px_x, px_y - dot_h),
                        Vector2::new(dot_w, dot_h * 3.0),
                    ),
                    arm,
                );
            }
        }
    }
}

fn make_kawase_rect(offset_px: f32, tint: Color) -> Gd<ColorRect> {
    let mut shader = Shader::new_gd();
    shader.set_code(SHADER_KAWASE_PASS);
    let mut material = ShaderMaterial::new_gd();
    material.set_shader(&shader);
    material.set_shader_parameter("offset_px", &offset_px.to_variant());
    material.set_shader_parameter("max_u", &1.0_f32.to_variant());
    material.set_shader_parameter("tint", &tint.to_variant());

    let mut rect = ColorRect::new_alloc();
    rect.set_anchors_preset(LayoutPreset::FULL_RECT);
    rect.set_mouse_filter(MouseFilter::IGNORE);
    rect.set_color(Color::from_rgba(1.0, 1.0, 1.0, 1.0));
    rect.set_material(&material);
    rect.set_visible(false);
    rect
}

/// 2-pass Kawase frosted-glass backdrop tested for `gl_compatibility` under
/// `CanvasLayer` (`bbc1 -> pass1 -> bbc2 -> pass2`), disabled cleanly when closed.
pub(crate) struct BlurBackdrop {
    bbc1: Gd<BackBufferCopy>,
    pass1: Gd<ColorRect>,
    bbc2: Gd<BackBufferCopy>,
    pass2: Gd<ColorRect>,
}

impl BlurBackdrop {
    /// Creates and attaches all four frosted-glass nodes to `parent` in an inactive state.
    pub(crate) fn attach_to(parent: &mut Gd<CanvasLayer>, tint: Color) -> Self {
        let mut bbc1 = BackBufferCopy::new_alloc();
        bbc1.set_copy_mode(CopyMode::DISABLED);
        bbc1.set_visible(false);
        parent.add_child(&bbc1);

        let pass1 = make_kawase_rect(1.5, Color::from_rgba(0.0, 0.0, 0.0, 0.0));
        parent.add_child(&pass1);

        let mut bbc2 = BackBufferCopy::new_alloc();
        bbc2.set_copy_mode(CopyMode::DISABLED);
        bbc2.set_visible(false);
        parent.add_child(&bbc2);

        let pass2 = make_kawase_rect(3.2, tint);
        parent.add_child(&pass2);

        Self {
            bbc1,
            pass1,
            bbc2,
            pass2,
        }
    }

    /// Toggles backbuffer copies and blur quads cleanly; zero GPU work when inactive.
    pub(crate) fn set_active(&mut self, active: bool) {
        let mode = if active {
            CopyMode::VIEWPORT
        } else {
            CopyMode::DISABLED
        };
        self.bbc1.set_copy_mode(mode);
        self.bbc2.set_copy_mode(mode);
        self.bbc1.set_visible(active);
        self.pass1.set_visible(active);
        self.bbc2.set_visible(active);
        self.pass2.set_visible(active);
    }

    /// Updates blur rectangle geometry (full screen or side drawer) and UV clamping.
    pub(crate) fn set_region(&mut self, rect: Rect2, viewport_w: f32, tint: Color) {
        let max_u = ((rect.position.x + rect.size.x) / viewport_w.max(1.0)).clamp(0.05, 1.0);
        for pass in [&mut self.pass1, &mut self.pass2] {
            pass.set_position(rect.position);
            pass.set_size(rect.size);
            if let Some(mat) = pass.get_material()
                && let Ok(mut smat) = mat.try_cast::<ShaderMaterial>()
            {
                smat.set_shader_parameter("max_u", &max_u.to_variant());
            }
        }
        if let Some(mat) = self.pass2.get_material()
            && let Ok(mut smat) = mat.try_cast::<ShaderMaterial>()
        {
            smat.set_shader_parameter("tint", &tint.to_variant());
        }
    }

    /// Scales blur kernel radii and scrim opacity smoothly during fade transitions.
    pub(crate) fn set_intensity(&mut self, alpha: f32, target_tint: Color) {
        let a = alpha.clamp(0.0, 1.0);
        if let Some(mat) = self.pass1.get_material()
            && let Ok(mut smat) = mat.try_cast::<ShaderMaterial>()
        {
            smat.set_shader_parameter("offset_px", &(1.5 * a).to_variant());
        }
        if let Some(mat) = self.pass2.get_material()
            && let Ok(mut smat) = mat.try_cast::<ShaderMaterial>()
        {
            smat.set_shader_parameter("offset_px", &(3.2 * a).to_variant());
            let scaled = Color::from_rgba(
                target_tint.r,
                target_tint.g,
                target_tint.b,
                target_tint.a * a,
            );
            smat.set_shader_parameter("tint", &scaled.to_variant());
        }
    }
}
