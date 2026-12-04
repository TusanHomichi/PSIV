//! The cartridge's three decompressors, and the table that decodes each
//! stream once per build.
//!
//! Each decoder is a transcription of its Python counterpart, which owns the
//! retail citations (`psiv_tools/nemesis.py`, `kosinski.py`, `enigma.py`).
//! Frozen synthetic and retail contracts check outputs and consumed lengths.
//!
//! [`Decodes`] is `psiv_tools/decode_cache.py`'s scope: sections share it,
//! so a stream several sections read (an enemy's art and its palette
//! variants) is decoded once. It lives for one build and is keyed by the
//! decoder and its arguments; the input is always the build's one ROM.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

pub mod enigma;
pub mod kosinski;
pub mod nemesis;

/// A stream a decoder refuses; the message names the offset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodeError(pub String);

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for DecodeError {}

impl From<DecodeError> for crate::PackError {
    fn from(error: DecodeError) -> Self {
        crate::PackError(error.0)
    }
}

/// One decoder call, as the census and the table key it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Call {
    Nemesis {
        offset: usize,
    },
    Kosinski {
        offset: usize,
    },
    Enigma {
        offset: usize,
        base_tile: u16,
        max_words: Option<usize>,
    },
}

/// What a call decoded: bytes (Nemesis, Kosinski) or words (Enigma), and
/// the consumed length.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decoded {
    Bytes(Vec<u8>, usize),
    Words(Vec<u16>, usize),
}

impl Decoded {
    /// The output as the 68000 left it in memory (Enigma's words big-endian).
    pub fn bytes(&self) -> std::borrow::Cow<'_, [u8]> {
        match self {
            Decoded::Bytes(bytes, _) => bytes.into(),
            Decoded::Words(words, _) => enigma::words_to_bytes(words).into(),
        }
    }

    pub fn consumed(&self) -> usize {
        match self {
            Decoded::Bytes(_, consumed) | Decoded::Words(_, consumed) => *consumed,
        }
    }
}

/// Run one call against `rom`, uncached.
pub fn run(rom: &[u8], call: Call) -> Result<Decoded, DecodeError> {
    Ok(match call {
        Call::Nemesis { offset } => {
            let (bytes, consumed) = nemesis::decompress(rom, offset)?;
            Decoded::Bytes(bytes, consumed)
        }
        Call::Kosinski { offset } => {
            let (bytes, consumed) = kosinski::decompress(rom, offset)?;
            Decoded::Bytes(bytes, consumed)
        }
        Call::Enigma {
            offset,
            base_tile,
            max_words,
        } => {
            let (words, consumed) = enigma::decompress(rom, offset, base_tile, max_words)?;
            Decoded::Words(words, consumed)
        }
    })
}

type Slot = Arc<OnceLock<Result<Arc<Decoded>, DecodeError>>>;

/// The image a [`Decodes`] reads: borrowed, or shared with the
/// [`crate::Rom`] that keeps the build's one table.
enum Image<'rom> {
    Borrowed(&'rom [u8]),
    Shared(Arc<[u8]>),
}

/// One build's decodes: each call runs once, whichever section asks first,
/// and every other asker (on any thread) waits for and shares its result.
pub struct Decodes<'rom> {
    rom: Image<'rom>,
    slots: Mutex<HashMap<Call, Slot>>,
}

impl<'rom> Decodes<'rom> {
    pub fn new(rom: &'rom [u8]) -> Self {
        Decodes {
            rom: Image::Borrowed(rom),
            slots: Mutex::new(HashMap::new()),
        }
    }

    pub fn get(&self, call: Call) -> Result<Arc<Decoded>, DecodeError> {
        let slot = {
            let mut slots = self.slots.lock().unwrap_or_else(|e| e.into_inner());
            Arc::clone(slots.entry(call).or_default())
        };
        let rom = match &self.rom {
            Image::Borrowed(rom) => rom,
            Image::Shared(rom) => &rom[..],
        };
        slot.get_or_init(|| run(rom, call).map(Arc::new)).clone()
    }

    /// [`nemesis::decompress`] at `offset`, decoded once for the build.
    pub fn nemesis(&self, offset: usize) -> Result<(Vec<u8>, usize), DecodeError> {
        let decoded = self.get(Call::Nemesis { offset })?;
        Ok((decoded.bytes().into_owned(), decoded.consumed()))
    }

    /// [`kosinski::decompress`] at `offset`, decoded once for the build.
    pub fn kosinski(&self, offset: usize) -> Result<(Vec<u8>, usize), DecodeError> {
        let decoded = self.get(Call::Kosinski { offset })?;
        Ok((decoded.bytes().into_owned(), decoded.consumed()))
    }

    /// [`enigma::decompress`] at `offset`, decoded once for the build.
    pub fn enigma(
        &self,
        offset: usize,
        base_tile: u16,
        max_words: Option<usize>,
    ) -> Result<(Vec<u16>, usize), DecodeError> {
        match self
            .get(Call::Enigma {
                offset,
                base_tile,
                max_words,
            })?
            .as_ref()
        {
            Decoded::Words(words, consumed) => Ok((words.clone(), *consumed)),
            Decoded::Bytes(..) => Err(DecodeError(format!(
                "Enigma at 0x{offset:06X} did not decode to words"
            ))),
        }
    }

    /// How many distinct calls have been asked for.
    pub fn len(&self) -> usize {
        self.slots.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Decodes<'static> {
    /// The table for a ROM image held elsewhere too.
    pub(crate) fn shared(rom: Arc<[u8]>) -> Self {
        Decodes {
            rom: Image::Shared(rom),
            slots: Mutex::new(HashMap::new()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_decodes_once_and_is_shared() {
        // A Kosinski stream: two literals, then the terminator.
        let rom = [0x83, 0x00, b'a', b'b', 0xFE, 0x00, 0xF8, 0x00];
        let decodes = Decodes::new(&rom);
        let call = Call::Kosinski { offset: 0 };
        let results: Vec<Arc<Decoded>> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..8)
                .map(|_| scope.spawn(|| decodes.get(call).unwrap()))
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        assert!(results.iter().all(|r| Arc::ptr_eq(r, &results[0])));
        assert_eq!(results[0].bytes().as_ref(), b"abab");
        assert_eq!(decodes.len(), 1);
        // A failing call fails for every asker, the same way.
        let bad = Call::Kosinski { offset: 7 };
        assert_eq!(decodes.get(bad), decodes.get(bad));
        assert!(decodes.get(bad).is_err());
    }
}

#[cfg(test)]
#[path = "../../tests/support/decoder_observed.rs"]
pub(crate) mod observed;

#[cfg(test)]
mod cache_contracts {
    use super::*;

    #[test]
    fn keys_include_rom_decoder_offset_base_tile_and_limit() {
        let first = [0x83, 0, b'a', b'b', 0xFE, 0, 0xF8, 0];
        let mut second = first;
        second[2] = b'z';
        let call = Call::Kosinski { offset: 0 };
        let a = Decodes::new(&first);
        let b = Decodes::new(&second);
        assert_eq!(a.get(call).unwrap().bytes().as_ref(), b"abab");
        assert_eq!(b.get(call).unwrap().bytes().as_ref(), b"zbzb");
        assert!(!Arc::ptr_eq(&a.get(call).unwrap(), &b.get(call).unwrap()));
        assert!(!Arc::ptr_eq(
            &a.get(call).unwrap(),
            &Decodes::new(&first).get(call).unwrap()
        ));
        let stream = [4, 0, 0, 0x10, 0, 0x20, 0x09, 0x1F, 0xE0, 0, 0, 0];
        let rom = [stream, stream].concat();
        let decodes = Decodes::new(&rom);
        let calls = [
            Call::Enigma {
                offset: 0,
                base_tile: 0,
                max_words: None,
            },
            Call::Enigma {
                offset: 0,
                base_tile: 0x6400,
                max_words: None,
            },
            Call::Enigma {
                offset: 0,
                base_tile: 0,
                max_words: Some(4),
            },
            Call::Enigma {
                offset: 12,
                base_tile: 0,
                max_words: None,
            },
            Call::Kosinski { offset: 0 },
            Call::Nemesis { offset: 0 },
        ];
        for call in calls {
            assert_eq!(
                decodes.get(call).map(|value| (*value).clone()),
                run(&rom, call)
            );
        }
        assert_eq!(decodes.len(), calls.len());
        assert_ne!(decodes.get(calls[0]), decodes.get(calls[1]));
        assert!(decodes.get(calls[2]).is_err());
        assert!(!Arc::ptr_eq(
            &decodes.get(calls[0]).unwrap(),
            &decodes.get(calls[3]).unwrap()
        ));
    }
}
