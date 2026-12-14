//! Scene panels, pictures, opening art and native windows drawn from the
//! runtime's live CRAM.
//!
//! The pack's panel, picture and opening PNGs are indexed. [`IndexedArt`] keeps
//! each pixel's palette index ([`psiv_data::color::index_png`]) and recolours
//! its texture from the shared [`CramState`] on the frame the art is drawn,
//! when the words changed since it was last drawn
//! ([`psiv_data::color::recolor`]). Field maps and field sprites read
//! `Runtime::cram` directly inside `psiv_frame::field::FieldCanvas`, while
//! `Field::sync_cram` copies `Runtime::cram` into [`CramState`] at the top of
//! every drawn frame for cutscene surfaces and window materials.
//!
//! While no live palette is known (a pack whose map records carry no 64-word
//! shadow), [`IndexedArt::texture`] answers `None` and the caller draws the
//! colours baked into the file.

use std::cell::RefCell;
use std::rc::Rc;

use godot::classes::image::Format;
use godot::classes::{Image, ImageTexture};
use godot::prelude::*;

use psiv_data::color::{IndexLayout, index_png, is_baked_png};

use crate::pack_assets::PackAssets;
use psiv_frame::palette::{CramState, IndexedPixels};

/// One [`CramState`] the field and the scene layer read.
pub(crate) type SharedCram = Rc<RefCell<CramState>>;

/// `rel_path`, an indexed PNG resolved through `assets`, decoded with each
/// pixel's palette index in red and its transparency in alpha ([`index_png`]).
/// Returns `None` quietly for valid non-indexed (RGB/RGBA/grayscale) PNGs so
/// mod art falls back cleanly to baked colours, and logs an error for missing,
/// truncated, or unreadable files.
pub(crate) fn load_index_image(assets: &PackAssets, rel_path: &str) -> Option<Gd<Image>> {
    let bytes = match assets.read_bytes(rel_path) {
        Ok(bytes) if !bytes.is_empty() => bytes,
        _ => {
            godot_error!("indexed art {rel_path} could not be read");
            return None;
        }
    };
    if is_baked_png(bytes.as_slice()) {
        return None;
    }
    let indexed = match index_png(bytes.as_slice()) {
        Ok(indexed) => indexed,
        Err(error) => {
            godot_error!("indexed art {rel_path}: {error}");
            return None;
        }
    };
    let mut image = Image::new_gd();
    if image.load_png_from_buffer(&PackedByteArray::from(indexed.as_slice()))
        != godot::global::Error::OK
    {
        godot_error!("indexed art {rel_path} does not decode");
        return None;
    }
    Some(image)
}

/// An indexed pack PNG and the texture it is drawn through.
pub(crate) struct IndexedArt {
    pixels: IndexedPixels,
    width: i32,
    height: i32,
    /// Staging RGBA8 buffer reused across recolours (zero per-recolour heap
    /// allocations).
    rgba: PackedByteArray,
    /// The image a recolour uploads through, reused across recolours.
    image: Gd<Image>,
    texture: Gd<ImageTexture>,
}

impl IndexedArt {
    /// Reads `rel_path` through `assets`, an indexed PNG, once per layout in
    /// `layouts`, decoding the file once: the drawings share its indices, each
    /// with its own texture. `None` (reported) for a file that is missing or
    /// not indexed.
    pub(crate) fn load_layouts(
        assets: &PackAssets,
        rel_path: &str,
        layouts: &[IndexLayout],
    ) -> Option<Vec<Self>> {
        let mut image = load_index_image(assets, rel_path)?;
        image.convert(Format::RGBA8);
        let data = image.get_data();
        let (rgba, _) = data.as_slice().as_chunks::<4>();
        let pixels = IndexedPixels::new(
            *layouts.first()?,
            rgba.iter().map(|pixel| [pixel[0], pixel[3]]),
        );
        let (width, height) = (image.get_width(), image.get_height());
        let byte_len = pixels.byte_len();
        layouts
            .iter()
            .map(|&layout| {
                let texture = ImageTexture::create_from_image(&image)?;
                let mut staging = PackedByteArray::new();
                staging.resize(byte_len);
                Some(Self {
                    pixels: pixels.with_layout(layout),
                    width,
                    height,
                    rgba: staging,
                    image: Image::new_gd(),
                    texture,
                })
            })
            .collect()
    }

    /// The texture in `cram`'s colours, recoloured first when the tracked CRAM
    /// line(s) changed since it was last drawn; `None` while `cram` is not live.
    pub(crate) fn texture(&mut self, cram: &CramState) -> Option<Gd<ImageTexture>> {
        if !cram.live() {
            return None;
        }
        let changed = match self.pixels.recolor_into(cram, self.rgba.as_mut_slice()) {
            Ok(changed) => changed,
            Err(error) => {
                godot_error!("indexed art: {error}");
                return None;
            }
        };
        if changed {
            self.image
                .set_data(self.width, self.height, false, Format::RGBA8, &self.rgba);
            self.texture.update(&self.image);
        }
        Some(self.texture.clone())
    }
}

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
