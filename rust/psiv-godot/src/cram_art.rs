//! Sprite sheets, scene temporary objects, scene panels and the native
//! windows drawn from the runtime's live CRAM.
//!
//! The pack's sprite and panel PNGs are indexed. [`IndexedArt`] keeps each
//! pixel's palette index ([`psiv_data::color::index_png`]) and recolours its
//! texture from the shared [`CramState`] on the frame the art is drawn, when
//! the words changed since it was last drawn
//! ([`psiv_data::color::recolor`]). So a tone, a flash, a held line or a
//! cycle reaches every sprite and panel on the line it touches, and nothing
//! else. The field map draws its index textures through its own shader
//! (`field_map.rs`); both read `Runtime::cram`, which `Field::sync_map_palette`
//! copies into [`CramState`] at the top of every drawn frame.
//!
//! While no live palette is known (a pack whose map records carry no 64-word
//! shadow), [`IndexedArt::texture`] answers `None` and the caller draws the
//! colours baked into the file.

use std::cell::RefCell;
use std::rc::Rc;

use godot::classes::image::Format;
use godot::classes::{Image, ImageTexture};
use godot::prelude::*;

use psiv_data::color::{IndexLayout, cram_rgb, index_png, is_baked_png};

use crate::pack_assets::PackAssets;

/// The palette the field draws with this frame.
///
/// Its one writer is [`CramState::update`], which bumps
/// [`CramState::generation`] whenever anything changed. The generation is the
/// shell's own: it never resets, so it keys every recolour and upload across
/// the runtimes the session builds (a title's START or CONTINUE, a defeat's
/// title), whose `CramView::revision` starts over and can repeat a number
/// the shell has already drawn with other words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CramState {
    /// `Palette_Table_Buffer`, as `Runtime::cram` holds it.
    words: [u16; 64],
    /// `CramView::revision`: changes whenever any word does, within one
    /// runtime.
    revision: u64,
    /// Whether the words are the cartridge's: false until a map with a
    /// 64-word shadow loads.
    live: bool,
    /// Strictly increases with every change this state takes.
    generation: u64,
    /// Strictly increases for line `i` (`0..4`) whenever `live` or any word
    /// on CRAM line `i` (`words[i * 16..i * 16 + 16]`) changes.
    line_generations: [u64; 4],
}

impl Default for CramState {
    fn default() -> Self {
        Self {
            words: [0; 64],
            revision: 0,
            live: false,
            generation: 0,
            line_generations: [0; 4],
        }
    }
}

impl CramState {
    /// `Palette_Table_Buffer`, as `Runtime::cram` holds it.
    pub(crate) fn words(&self) -> &[u16; 64] {
        &self.words
    }

    /// The runtime's own revision of the words (`CramView::revision`).
    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }

    /// Whether the words are the cartridge's.
    pub(crate) fn live(&self) -> bool {
        self.live
    }

    /// The shell's count of changes: what a drawn surface remembers.
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    /// The shell's count of changes affecting CRAM `line` (`0..4`), or `live`.
    /// Modifying line 0 (e.g. water/lava cycling) leaves lines 2 and 3
    /// unchanged so sprites on those lines skip recolouring and upload.
    pub(crate) fn line_generation(&self, line: usize) -> u64 {
        self.line_generations[line & 3]
    }

    /// Takes the runtime's palette. True, with a new generation, when the
    /// words, the revision or the live bit differ from what this state held.
    pub(crate) fn update(&mut self, live: bool, words: &[u16; 64], revision: u64) -> bool {
        if self.live == live && self.revision == revision && self.words == *words {
            return false;
        }
        let live_changed = self.live != live;
        for (line, line_gen) in self.line_generations.iter_mut().enumerate() {
            let start = line * 16;
            if live_changed || self.words[start..start + 16] != words[start..start + 16] {
                *line_gen += 1;
            }
        }
        self.live = live;
        self.words = *words;
        self.revision = revision;
        self.generation += 1;
        true
    }
}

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

/// The CRAM generation slice an [`IndexedPixels`] depends on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DrawnKey {
    Line(u64),
    Panel(u64, u64),
    Plane(u64),
}

impl DrawnKey {
    fn for_layout(layout: IndexLayout, cram: &CramState) -> Self {
        match layout {
            IndexLayout::Line(line) => Self::Line(cram.line_generation(usize::from(line & 3))),
            IndexLayout::Panel { a, b } => Self::Panel(
                cram.line_generation(usize::from(a & 3)),
                cram.line_generation(usize::from(b & 3)),
            ),
            IndexLayout::Plane => Self::Plane(cram.generation()),
        }
    }
}

/// An indexed image's palette indices, transparency and layout, and the
/// CRAM generation it was last recoloured for. Pure data, so the recolour rule
/// is testable without Godot; [`IndexedArt`] holds one with its texture.
#[derive(Debug, Clone)]
pub(crate) struct IndexedPixels {
    layout: IndexLayout,
    /// Shared by every layout the same file is drawn through.
    planes: Rc<IndexPlanes>,
    /// The generation key the last [`IndexedPixels::recolor_into`] drew, if any.
    drawn: Option<DrawnKey>,
}

/// One index and one alpha byte per pixel.
#[derive(Debug)]
struct IndexPlanes {
    indices: Vec<u8>,
    alpha: Vec<u8>,
}

impl IndexedPixels {
    /// One index and one alpha byte per pixel, read through `layout`.
    pub(crate) fn new(layout: IndexLayout, indices: Vec<u8>, alpha: Vec<u8>) -> Self {
        Self {
            layout,
            planes: Rc::new(IndexPlanes { indices, alpha }),
            drawn: None,
        }
    }

    /// The same pixels read through `layout`, not yet drawn.
    fn with_layout(&self, layout: IndexLayout) -> Self {
        Self {
            layout,
            planes: Rc::clone(&self.planes),
            drawn: None,
        }
    }

    /// Number of RGBA8 bytes required to hold the recoloured pixels.
    fn byte_len(&self) -> usize {
        self.planes.indices.len().min(self.planes.alpha.len()) * 4
    }

    /// Writes the pixels in `cram`'s colours into `out` when `cram` is live
    /// and the CRAM line(s) this layout reads changed since the last draw.
    /// Returns `true` when `out` was updated, `false` otherwise (not live:
    /// draw the baked file; unchanged: the texture already holds these
    /// colours).
    pub(crate) fn recolor_into(&mut self, cram: &CramState, out: &mut [u8]) -> bool {
        if !cram.live {
            return false;
        }
        let key = DrawnKey::for_layout(self.layout, cram);
        if self.drawn == Some(key) {
            return false;
        }
        let layout = self.layout;
        let lut: [Option<[u8; 3]>; 64] = std::array::from_fn(|index| {
            layout
                .slot(index as u8)
                .and_then(|slot| cram.words.get(slot).copied())
                .map(cram_rgb)
        });
        let (dst_pixels, _) = out.as_chunks_mut::<4>();
        for ((&index, &alpha), dst) in self
            .planes
            .indices
            .iter()
            .zip(&self.planes.alpha)
            .zip(dst_pixels)
        {
            if alpha != 0
                && let Some(Some([r, g, b])) = lut.get(usize::from(index))
            {
                *dst = [*r, *g, *b, alpha];
            } else {
                *dst = [0, 0, 0, 0];
            }
        }
        self.drawn = Some(key);
        true
    }

    /// The pixels in `cram`'s colours when `cram` is live and its tracked
    /// generation is not the one last drawn; `None` otherwise.
    #[cfg(test)]
    pub(crate) fn recolor(&mut self, cram: &CramState) -> Option<Vec<u8>> {
        let mut out = vec![0u8; self.byte_len()];
        self.recolor_into(cram, &mut out).then_some(out)
    }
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
    /// Reads `rel_path` through `assets`, an indexed PNG, as palette indices
    /// laid out by `layout`. `None` (reported) for a file that is missing or
    /// not indexed.
    pub(crate) fn load(assets: &PackAssets, rel_path: &str, layout: IndexLayout) -> Option<Self> {
        Self::load_layouts(assets, rel_path, &[layout])?.pop()
    }

    /// As [`IndexedArt::load`], once per layout in `layouts`, decoding the
    /// file once: the drawings share its indices, each with its own texture.
    pub(crate) fn load_layouts(
        assets: &PackAssets,
        rel_path: &str,
        layouts: &[IndexLayout],
    ) -> Option<Vec<Self>> {
        let mut image = load_index_image(assets, rel_path)?;
        image.convert(Format::RGBA8);
        let data = image.get_data();
        let (rgba, _) = data.as_slice().as_chunks::<4>();
        let indices = rgba.iter().map(|pixel| pixel[0]).collect();
        let alpha = rgba.iter().map(|pixel| pixel[3]).collect();
        let first = layouts.first()?;
        let pixels = IndexedPixels::new(*first, indices, alpha);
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
        if !cram.live {
            return None;
        }
        if self.pixels.recolor_into(cram, self.rgba.as_mut_slice()) {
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

#[cfg(test)]
mod tests;
