//! Presentation pillarbox border artwork (`AlgoStarfield` and `AmbientGlow`)
//! rendered cleanly outside the active playfield rectangle on `LAYER_PILLARBOX`.
//!
//! Bypassed (`Black`) and completely hidden whenever `verification_neutral`
//! is active or when the playfield fills the viewport.

use godot::classes::back_buffer_copy::CopyMode;
use godot::classes::canvas_item::TextureFilter;
use godot::classes::control::MouseFilter;
use godot::classes::texture_rect::{ExpandMode, StretchMode};
use godot::classes::{
    BackBufferCopy, CanvasLayer, ColorRect, ICanvasLayer, ImageTexture, Material, Shader,
    ShaderMaterial, Texture2D, TextureRect,
};
use godot::prelude::*;
use psiv_data::PillarboxStyle;

use crate::shell_ui::{BORDER_GLASS, LAYER_PILLARBOX, build_algo_starfield_texture};

const SHADER_AMBIENT_GLOW: &str = r#"shader_type canvas_item;
uniform sampler2D screen_tex : hint_screen_texture, filter_linear;
uniform vec2 uv_min = vec2(0.05, 0.0);
uniform vec2 uv_max = vec2(0.95, 1.0);
uniform float dim_amount = 0.48;

void fragment() {
    vec2 edge = clamp(SCREEN_UV, uv_min, uv_max);
    vec2 step_uv = SCREEN_PIXEL_SIZE * 6.0;
    vec3 col = texture(screen_tex, clamp(edge + vec2(-step_uv.x, -step_uv.y), uv_min, uv_max)).rgb;
    col += texture(screen_tex, clamp(edge + vec2(step_uv.x, -step_uv.y), uv_min, uv_max)).rgb;
    col += texture(screen_tex, clamp(edge + vec2(-step_uv.x, step_uv.y), uv_min, uv_max)).rgb;
    col += texture(screen_tex, clamp(edge + vec2(step_uv.x, step_uv.y), uv_min, uv_max)).rgb;
    vec3 base = vec3(0.03, 0.05, 0.11);
    COLOR = vec4(mix(col * 0.25, base, dim_amount), 1.0);
}
"#;

/// Exact outer margin rectangles surrounding the centered game playfield.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PillarboxMargins {
    pub(crate) playfield: Rect2,
    pub(crate) left: Rect2,
    pub(crate) right: Rect2,
    pub(crate) top: Rect2,
    pub(crate) bottom: Rect2,
}

impl PillarboxMargins {
    /// Partitions `viewport \ playfield` into `(left, right, top, bottom)`
    /// rectangles without ever overlapping the active playfield.
    pub(crate) fn compute(viewport: Vector2, playfield_size: Vector2) -> Self {
        let vw = viewport.x.max(1.0);
        let vh = viewport.y.max(1.0);
        let pw = playfield_size.x.clamp(0.0, vw);
        let ph = playfield_size.y.clamp(0.0, vh);
        let px = ((vw - pw) * 0.5).floor().max(0.0);
        let py = ((vh - ph) * 0.5).floor().max(0.0);
        let pr = (px + pw).min(vw);
        let pb = (py + ph).min(vh);

        Self {
            playfield: Rect2::new(Vector2::new(px, py), Vector2::new(pw, ph)),
            left: Rect2::new(Vector2::ZERO, Vector2::new(px, vh)),
            right: Rect2::new(Vector2::new(pr, 0.0), Vector2::new((vw - pr).max(0.0), vh)),
            top: Rect2::new(Vector2::new(px, 0.0), Vector2::new(pw, py)),
            bottom: Rect2::new(Vector2::new(px, pb), Vector2::new(pw, (vh - pb).max(0.0))),
        }
    }

    pub(crate) fn as_array(self) -> [Rect2; 4] {
        [self.left, self.right, self.top, self.bottom]
    }

    pub(crate) fn has_margins(self) -> bool {
        self.as_array()
            .into_iter()
            .any(|r| r.size.x >= 1.0 && r.size.y >= 1.0)
    }
}

#[derive(GodotClass)]
#[class(base=CanvasLayer, no_init)]
pub(crate) struct PillarboxLayer {
    base: Base<CanvasLayer>,
    star_texture: Option<Gd<ImageTexture>>,
    star_rects: Vec<Gd<TextureRect>>,
    hairlines: Vec<Gd<ColorRect>>,
    glow_copy: Option<Gd<BackBufferCopy>>,
    glow_rects: Vec<Gd<ColorRect>>,
}

impl PillarboxLayer {
    pub(crate) fn create() -> Gd<Self> {
        Gd::from_init_fn(|base| Self {
            base,
            star_texture: None,
            star_rects: Vec::new(),
            hairlines: Vec::new(),
            glow_copy: None,
            glow_rects: Vec::new(),
        })
    }

    fn ensure_star_nodes(&mut self) {
        if !self.star_rects.is_empty() {
            return;
        }
        let tex = self
            .star_texture
            .get_or_insert_with(|| build_algo_starfield_texture().expect("algo starfield texture"))
            .clone()
            .upcast::<Texture2D>();
        for _ in 0..4 {
            let mut tr = TextureRect::new_alloc();
            tr.set_mouse_filter(MouseFilter::IGNORE);
            tr.set_texture_filter(TextureFilter::NEAREST);
            tr.set_expand_mode(ExpandMode::IGNORE_SIZE);
            tr.set_stretch_mode(StretchMode::KEEP_ASPECT_COVERED);
            tr.set_clip_contents(true);
            tr.set_texture(&tex);
            tr.set_visible(false);
            self.base_mut().add_child(&tr);
            self.star_rects.push(tr);
        }
        for _ in 0..4 {
            let mut line = ColorRect::new_alloc();
            line.set_mouse_filter(MouseFilter::IGNORE);
            line.set_color(BORDER_GLASS);
            line.set_visible(false);
            self.base_mut().add_child(&line);
            self.hairlines.push(line);
        }
    }

    fn ensure_glow_nodes(&mut self) {
        if self.glow_copy.is_some() {
            return;
        }
        let mut copy = BackBufferCopy::new_alloc();
        copy.set_copy_mode(CopyMode::DISABLED);
        copy.set_visible(false);
        self.base_mut().add_child(&copy);

        let mut shader = Shader::new_gd();
        shader.set_code(SHADER_AMBIENT_GLOW);
        let mut mat = ShaderMaterial::new_gd();
        mat.set_shader(&shader);

        for _ in 0..4 {
            let mut rect = ColorRect::new_alloc();
            rect.set_mouse_filter(MouseFilter::IGNORE);
            rect.set_color(Color::from_rgba(1.0, 1.0, 1.0, 1.0));
            rect.set_material(&mat);
            rect.set_visible(false);
            self.base_mut().add_child(&rect);
            self.glow_rects.push(rect);
        }
        self.glow_copy = Some(copy);
    }

    fn hide_star(&mut self) {
        for tr in &mut self.star_rects {
            tr.set_visible(false);
        }
        for line in &mut self.hairlines {
            line.set_visible(false);
        }
    }

    fn hide_glow(&mut self) {
        if let Some(copy) = self.glow_copy.as_mut() {
            copy.set_copy_mode(CopyMode::DISABLED);
            copy.set_visible(false);
        }
        for rect in &mut self.glow_rects {
            rect.set_visible(false);
        }
    }

    fn update_hairlines(&mut self, margins: PillarboxMargins) {
        let pf = margins.playfield;
        let candidates = [
            (
                margins.left.size.x >= 1.0,
                Rect2::new(
                    Vector2::new((pf.position.x - 1.0).max(0.0), pf.position.y),
                    Vector2::new(1.0, pf.size.y),
                ),
            ),
            (
                margins.right.size.x >= 1.0,
                Rect2::new(
                    Vector2::new(pf.position.x + pf.size.x, pf.position.y),
                    Vector2::new(1.0, pf.size.y),
                ),
            ),
            (
                margins.top.size.y >= 1.0,
                Rect2::new(
                    Vector2::new(pf.position.x, (pf.position.y - 1.0).max(0.0)),
                    Vector2::new(pf.size.x, 1.0),
                ),
            ),
            (
                margins.bottom.size.y >= 1.0,
                Rect2::new(
                    Vector2::new(pf.position.x, pf.position.y + pf.size.y),
                    Vector2::new(pf.size.x, 1.0),
                ),
            ),
        ];
        for (line, (show, rect)) in self.hairlines.iter_mut().zip(candidates) {
            line.set_visible(show);
            if show {
                line.set_position(rect.position);
                line.set_size(rect.size);
            }
        }
    }

    pub(crate) fn sync(
        &mut self,
        style: PillarboxStyle,
        viewport: Vector2,
        playfield_size: Vector2,
        neutral: bool,
    ) {
        let margins = PillarboxMargins::compute(viewport, playfield_size);
        if neutral || style == PillarboxStyle::Black || !margins.has_margins() {
            self.hide_star();
            self.hide_glow();
            return;
        }
        match style {
            PillarboxStyle::Black => {}
            PillarboxStyle::AlgoStarfield => {
                self.hide_glow();
                self.ensure_star_nodes();
                for (tr, rect) in self.star_rects.iter_mut().zip(margins.as_array()) {
                    let show = rect.size.x >= 1.0 && rect.size.y >= 1.0;
                    tr.set_visible(show);
                    if show {
                        tr.set_position(rect.position);
                        tr.set_size(rect.size);
                    }
                }
                self.update_hairlines(margins);
            }
            PillarboxStyle::AmbientGlow => {
                self.hide_star();
                self.ensure_glow_nodes();
                if let Some(copy) = self.glow_copy.as_mut() {
                    copy.set_copy_mode(CopyMode::VIEWPORT);
                    copy.set_visible(true);
                }
                let vw = viewport.x.max(1.0);
                let vh = viewport.y.max(1.0);
                let pf = margins.playfield;
                let inset_u = (4.0 / vw).min((pf.size.x / vw) * 0.2);
                let inset_v = (4.0 / vh).min((pf.size.y / vh) * 0.2);
                let uv_min = Vector2::new(
                    (pf.position.x / vw + inset_u).clamp(0.001, 0.99),
                    (pf.position.y / vh + inset_v).clamp(0.001, 0.99),
                );
                let uv_max = Vector2::new(
                    ((pf.position.x + pf.size.x) / vw - inset_u).clamp(uv_min.x + 0.002, 0.999),
                    ((pf.position.y + pf.size.y) / vh - inset_v).clamp(uv_min.y + 0.002, 0.999),
                );
                for (rect_node, bounds) in self.glow_rects.iter_mut().zip(margins.as_array()) {
                    let show = bounds.size.x >= 1.0 && bounds.size.y >= 1.0;
                    rect_node.set_visible(show);
                    if show {
                        rect_node.set_position(bounds.position);
                        rect_node.set_size(bounds.size);
                        if let Some(mat) = rect_node.get_material()
                            && let Ok(mut smat) = mat.try_cast::<ShaderMaterial>()
                        {
                            smat.set_shader_parameter("uv_min", &uv_min.to_variant());
                            smat.set_shader_parameter("uv_max", &uv_max.to_variant());
                        }
                    }
                }
            }
        }
    }

    pub(crate) fn shutdown(&mut self) {
        self.hide_star();
        self.hide_glow();
        for rect in &mut self.glow_rects {
            rect.set_material(Gd::<Material>::null_arg());
        }
        for tr in &mut self.star_rects {
            tr.set_texture(Gd::<Texture2D>::null_arg());
        }
        self.star_texture = None;
    }
}

#[godot_api]
impl ICanvasLayer for PillarboxLayer {
    fn ready(&mut self) {
        self.base_mut().set_layer(LAYER_PILLARBOX);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pillarbox_margins_compute_exact_4x3_fullbleed_and_tiny_viewports() {
        // 4:3 (~1067x800) inside 1280x800 leaves equal left/right sidebars and zero top/bottom.
        let m_1280 =
            PillarboxMargins::compute(Vector2::new(1280.0, 800.0), Vector2::new(1066.6, 800.0));
        assert!(m_1280.has_margins());
        assert_eq!(m_1280.top.size.y, 0.0);
        assert_eq!(m_1280.bottom.size.y, 0.0);
        assert!(m_1280.left.size.x >= 106.0 && m_1280.right.size.x >= 106.0);
        assert_eq!(
            (m_1280.left.size.x + m_1280.playfield.size.x + m_1280.right.size.x).round(),
            1280.0
        );

        // 4:3 (1440x1080) inside 1920x1080 leaves exact 240 px sidebars.
        let m_1080 =
            PillarboxMargins::compute(Vector2::new(1920.0, 1080.0), Vector2::new(1440.0, 1080.0));
        assert_eq!(
            m_1080.left,
            Rect2::new(Vector2::ZERO, Vector2::new(240.0, 1080.0))
        );
        assert_eq!(
            m_1080.right,
            Rect2::new(Vector2::new(1680.0, 0.0), Vector2::new(240.0, 1080.0))
        );

        // Full-bleed 16:9 has no margins.
        let full =
            PillarboxMargins::compute(Vector2::new(1920.0, 1080.0), Vector2::new(1920.0, 1080.0));
        assert!(!full.has_margins());

        // Centered small box has margins on all four sides cleanly without negative dims.
        let tiny =
            PillarboxMargins::compute(Vector2::new(1280.0, 800.0), Vector2::new(640.0, 448.0));
        assert!(tiny.left.size.x > 0.0 && tiny.right.size.x > 0.0);
        assert!(tiny.top.size.y > 0.0 && tiny.bottom.size.y > 0.0);
    }
}
