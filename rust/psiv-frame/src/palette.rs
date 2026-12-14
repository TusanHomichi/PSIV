//! Palette history for indexed scene and field art. One generation
//! follows each line across runtime changes. A renderer may also draw
//! snapshots from independent sessions, so a generation is only meaningful
//! alongside the colours on the lines the image actually uses.

use std::sync::Arc;

use psiv_data::color::{IndexLayout, cram_rgb};

use crate::software::ArtError;

/// The palette the field draws with this frame.
///
/// Its one writer is [`CramState::update`], which bumps
/// [`CramState::generation`] whenever anything changed. The generation is the
/// shell's own: it never resets, so it keys every recolour and upload across
/// the runtimes the session builds (a title's START or CONTINUE, a defeat's
/// title), whose `CramView::revision` starts over and can repeat a number
/// the shell has already drawn with other words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CramState {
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
    pub fn words(&self) -> &[u16; 64] {
        &self.words
    }

    /// The runtime's own revision of the words (`CramView::revision`).
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Whether the words are the cartridge's.
    pub fn live(&self) -> bool {
        self.live
    }

    /// The shell's count of changes: what a drawn surface remembers.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The shell's count of changes affecting CRAM `line` (`0..4`), or `live`.
    /// Modifying line 0 (e.g. water/lava cycling) leaves lines 2 and 3
    /// unchanged so sprites on those lines skip recolouring and upload.
    pub fn line_generation(&self, line: usize) -> u64 {
        self.line_generations[line & 3]
    }

    /// Takes the runtime's palette. True, with a new generation, when the
    /// words, the revision or the live bit differ from what this state held.
    pub fn update(&mut self, live: bool, words: &[u16; 64], revision: u64) -> bool {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LineKey {
    generation: u64,
    words: [u16; 16],
}

impl CramState {
    fn line_key(&self, line: u8) -> LineKey {
        let index = usize::from(line & 3);
        LineKey {
            generation: self.line_generation(index),
            words: self.words.as_chunks::<16>().0[index],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DrawnKey {
    Line(LineKey),
    Panel(LineKey, LineKey),
    Plane(u64, [u16; 64]),
}

impl DrawnKey {
    fn for_layout(layout: IndexLayout, cram: &CramState) -> Self {
        match layout {
            IndexLayout::Line(line) => Self::Line(cram.line_key(line)),
            IndexLayout::Panel { a, b } => Self::Panel(cram.line_key(a), cram.line_key(b)),
            IndexLayout::Plane => Self::Plane(cram.generation(), cram.words),
        }
    }
}

/// One drawable layout of a shared index and alpha image. Keep the same
/// output buffer for this instance. Use [`Self::with_layout`] to start
/// another independent drawing, even when it uses the same palette lines.
#[derive(Debug)]
pub struct IndexedPixels {
    layout: IndexLayout,
    pixels: Arc<[[u8; 2]]>,
    drawn: Option<DrawnKey>,
}

impl IndexedPixels {
    /// Each pair is a palette index followed by an alpha byte.
    pub fn new(layout: IndexLayout, pixels: impl IntoIterator<Item = [u8; 2]>) -> Self {
        Self {
            layout,
            pixels: pixels.into_iter().collect(),
            drawn: None,
        }
    }

    /// The same pixels read through another layout, initially undrawn.
    #[must_use]
    pub fn with_layout(&self, layout: IndexLayout) -> Self {
        Self {
            layout,
            pixels: Arc::clone(&self.pixels),
            drawn: None,
        }
    }

    /// Exact size of the reusable RGBA8 output.
    #[must_use]
    pub fn byte_len(&self) -> usize {
        self.pixels.len() * 4
    }

    /// Refresh the output only on a live palette change. Use the baked
    /// image whenever [`CramState::live`] is false. An invalid destination
    /// leaves both the previous bytes and the draw history intact.
    pub fn recolor_into(&mut self, cram: &CramState, out: &mut [u8]) -> Result<bool, ArtError> {
        if out.len() != self.byte_len() {
            return Err(ArtError(format!(
                "indexed picture needs {} bytes, got {}",
                self.byte_len(),
                out.len()
            )));
        }
        if !cram.live {
            return Ok(false);
        }
        let key = DrawnKey::for_layout(self.layout, cram);
        if self.drawn == Some(key) {
            return Ok(false);
        }
        let layout = self.layout;
        let lut: [Option<[u8; 3]>; 64] = std::array::from_fn(|index| {
            layout
                .slot(index as u8)
                .and_then(|slot| cram.words.get(slot).copied())
                .map(cram_rgb)
        });
        let (dst_pixels, _) = out.as_chunks_mut::<4>();
        for (&[index, alpha], dst) in self.pixels.iter().zip(dst_pixels) {
            if alpha != 0
                && let Some(Some([r, g, b])) = lut.get(usize::from(index))
            {
                *dst = [*r, *g, *b, alpha];
            } else {
                *dst = [0, 0, 0, 0];
            }
        }
        self.drawn = Some(key);
        Ok(true)
    }
}

#[cfg(test)]
mod tests;
