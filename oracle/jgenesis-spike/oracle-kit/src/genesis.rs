//! Genesis (Mega Drive) types shared by every Genesis backend.

use core::fmt;

/// Three-button pad state. Bit order is the oracle tape's letter order
/// `UDLRABCS` (`psiv_core::replay::Buttons::bits`), so a tape frame converts
/// without re-spelling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Pad(pub u8);

impl Pad {
    pub const UP: u8 = 1 << 0;
    pub const DOWN: u8 = 1 << 1;
    pub const LEFT: u8 = 1 << 2;
    pub const RIGHT: u8 = 1 << 3;
    pub const A: u8 = 1 << 4;
    pub const B: u8 = 1 << 5;
    pub const C: u8 = 1 << 6;
    pub const START: u8 = 1 << 7;

    #[must_use]
    pub const fn held(self, bit: u8) -> bool {
        self.0 & bit != 0
    }
}

pub const WORK_RAM_LEN: usize = 0x1_0000;
pub const VRAM_LEN: usize = 0x1_0000;
pub const CRAM_LEN: usize = 64;
/// Entries the VDP uses; both cores allocate more.
pub const VSRAM_LEN: usize = 40;
pub const REGISTER_COUNT: usize = 24;

/// VDP memories in one canonical form, whatever the core stores.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VdpState {
    /// Raw register bytes `$00..=$17`, when the backend exposes them.
    pub registers: Option<[u8; REGISTER_COUNT]>,
    /// VRAM in VDP address order (big-endian words).
    pub vram: Box<[u8; VRAM_LEN]>,
    /// CRAM as 9-bit `BBBGGGRRR` (the hardware stores only these bits).
    pub cram: [u16; CRAM_LEN],
    /// VSRAM as 11-bit values.
    pub vsram: [u16; VSRAM_LEN],
}

/// Packs a CRAM word in bus form (`0000BBB0GGG0RRR0`) into `BBBGGGRRR`.
#[must_use]
pub const fn pack_cram_word(word: u16) -> u16 {
    ((word >> 1) & 0x7) | ((word >> 2) & 0x38) | ((word >> 3) & 0x1C0)
}

/// Levels on the VDP's colour ladder: normal colour `k` is level `2k`, shadow
/// `k` is level `k` and highlight `k` is level `k + 7`, so every colour the
/// VDP can output in mode 5 is one of these 15 per channel.
pub const LADDER_LEVELS: usize = 15;

/// One backend's DAC: the 8-bit value it outputs for each ladder level, per
/// channel. Two backends whose ladders differ draw the same VDP output in
/// different RGB; comparing frames as ladder levels removes that difference
/// so it cannot be mistaken for a logic divergence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DacLadder {
    pub r: [u8; LADDER_LEVELS],
    pub g: [u8; LADDER_LEVELS],
    pub b: [u8; LADDER_LEVELS],
}

/// A table set that puts two different values on one ladder level, so it is
/// not a single ladder and pixel levels cannot be recovered from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LadderConflict {
    pub level: usize,
    pub first: u8,
    pub second: u8,
}

impl fmt::Display for LadderConflict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "ladder level {} is both {} and {}",
            self.level, self.first, self.second
        )
    }
}

impl std::error::Error for LadderConflict {}

/// Builds one channel's ladder from a core's three 8-entry tables, refusing
/// tables that disagree where shadow, normal and highlight overlap.
///
/// # Errors
///
/// [`LadderConflict`] when two tables give one level different values.
pub fn ladder_from_tables(
    shadow: [u8; 8],
    normal: [u8; 8],
    highlight: [u8; 8],
) -> Result<[u8; LADDER_LEVELS], LadderConflict> {
    let mut ladder: [Option<u8>; LADDER_LEVELS] = [None; LADDER_LEVELS];
    let entries = (0..8)
        .map(|k| (k, shadow[k]))
        .chain((0..8).map(|k| (2 * k, normal[k])))
        .chain((0..8).map(|k| (k + 7, highlight[k])));
    for (level, value) in entries {
        match ladder[level] {
            Some(first) if first != value => {
                return Err(LadderConflict {
                    level,
                    first,
                    second: value,
                });
            }
            _ => ladder[level] = Some(value),
        }
    }
    // Shadow covers 0..=7, highlight 7..=14: every level is set.
    Ok(ladder.map(|level| level.unwrap_or_default()))
}

impl DacLadder {
    /// The ladder level of one channel value, or `None` for a value the DAC
    /// never outputs (itself a finding: the frame holds a colour the VDP
    /// model cannot produce).
    #[must_use]
    pub fn level(ladder: &[u8; LADDER_LEVELS], value: u8) -> Option<u8> {
        ladder
            .iter()
            .position(|&v| v == value)
            .map(|level| level as u8)
    }

    /// The pixel as three ladder levels.
    #[must_use]
    pub fn levels(&self, [r, g, b]: [u8; 3]) -> Option<[u8; 3]> {
        Some([
            Self::level(&self.r, r)?,
            Self::level(&self.g, g)?,
            Self::level(&self.b, b)?,
        ])
    }
}

/// Which byte lanes of the 16-bit bus the cartridge RAM answers on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SramLanes {
    Both,
    Even,
    Odd,
}

/// Cartridge RAM as the ROM header declares it (`$1B0`: `"RA"`, a type byte,
/// `$20`, then start and end bus addresses). The kit's canonical save-RAM
/// form is *packed*: one byte per byte the RAM holds, in address order, so a
/// save written by one backend loads in another. Cores differ here: Genesis
/// Plus GX exposes the whole address span with the unused lane filled, while
/// jgenesis stores the packed bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SramLayout {
    pub start: u32,
    pub end: u32,
    pub lanes: SramLanes,
}

impl SramLayout {
    /// The layout the header declares, or `None` for a cartridge without RAM
    /// (or with a type byte outside the Sega header's six).
    #[must_use]
    pub fn from_header(rom: &[u8]) -> Option<Self> {
        let header: &[u8; 12] = rom.get(0x1B0..0x1BC)?.try_into().ok()?;
        let [b'R', b'A', kind, 0x20, ..] = *header else {
            return None;
        };
        let lanes = match kind {
            0xA0 | 0xE0 => SramLanes::Both,
            0xB0 | 0xF0 => SramLanes::Even,
            0xB8 | 0xF8 => SramLanes::Odd,
            _ => return None,
        };
        let word =
            |i: usize| u32::from_be_bytes([header[i], header[i + 1], header[i + 2], header[i + 3]]);
        let (start, end) = (word(4), word(8));
        (start <= end).then_some(Self { start, end, lanes })
    }

    /// First bus address of the word-aligned span (`start` rounded down).
    #[must_use]
    pub const fn span_start(&self) -> u32 {
        self.start & !1
    }

    /// Bytes in the word-aligned bus span covering `start..=end`, the image
    /// a core that maps both lanes exposes.
    #[must_use]
    pub const fn span_len(&self) -> usize {
        ((self.end | 1) - self.span_start() + 1) as usize
    }

    /// Bytes the RAM holds: the packed, canonical length.
    #[must_use]
    pub const fn packed_len(&self) -> usize {
        match self.lanes {
            SramLanes::Both => self.span_len(),
            SramLanes::Even | SramLanes::Odd => (self.end - self.start) as usize / 2 + 1,
        }
    }

    /// Whether the byte at span index `i` (bus address `span_start + i`) is RAM.
    const fn holds(&self, i: usize) -> bool {
        let address = self.span_start() as usize + i;
        if address < self.start as usize || address > self.end as usize {
            return false;
        }
        let odd = address % 2 == 1;
        match self.lanes {
            SramLanes::Both => true,
            SramLanes::Even => !odd,
            SramLanes::Odd => odd,
        }
    }

    /// The packed form of a whole-span image.
    ///
    /// # Errors
    ///
    /// `span` is not [`Self::span_len`] bytes.
    pub fn pack(&self, span: &[u8]) -> Result<Vec<u8>, crate::BackendError> {
        self.check(span.len(), self.span_len())?;
        Ok(span
            .iter()
            .enumerate()
            .filter(|&(i, _)| self.holds(i))
            .map(|(_, &b)| b)
            .collect())
    }

    /// Writes packed bytes into the RAM lanes of a whole-span image, leaving
    /// the other lane as the core keeps it.
    ///
    /// # Errors
    ///
    /// A length that is not [`Self::packed_len`] or [`Self::span_len`].
    pub fn unpack_into(&self, packed: &[u8], span: &mut [u8]) -> Result<(), crate::BackendError> {
        self.check(packed.len(), self.packed_len())?;
        self.check(span.len(), self.span_len())?;
        let lanes = (0..span.len()).filter(|&i| self.holds(i));
        for (i, &b) in lanes.zip(packed) {
            span[i] = b;
        }
        Ok(())
    }

    /// # Errors
    ///
    /// `len` differs from `want`.
    pub fn check(&self, len: usize, want: usize) -> Result<(), crate::BackendError> {
        if len == want {
            Ok(())
        } else {
            Err(crate::BackendError::Core(format!(
                "save RAM is {len} bytes; the header's ${:06X}-${:06X} ({:?} lanes) wants {want}",
                self.start, self.end, self.lanes
            )))
        }
    }
}

/// The Genesis video capability: VDP memories plus the backend's DAC.
pub trait GenesisVideo: crate::VideoInspect<State = VdpState> {
    fn dac(&self) -> DacLadder;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(kind: u8, start: u32, end: u32) -> Vec<u8> {
        let mut rom = vec![0; 0x200];
        rom[0x1B0..0x1B4].copy_from_slice(&[b'R', b'A', kind, 0x20]);
        rom[0x1B4..0x1B8].copy_from_slice(&start.to_be_bytes());
        rom[0x1B8..0x1BC].copy_from_slice(&end.to_be_bytes());
        rom
    }

    #[test]
    fn odd_lane_sram_packs_to_half_the_span() {
        let layout = SramLayout::from_header(&header(0xF8, 0x20_0001, 0x20_3FFF)).unwrap();
        assert_eq!(layout.lanes, SramLanes::Odd);
        assert_eq!((layout.span_len(), layout.packed_len()), (0x4000, 0x2000));
        // The span starts at $200000, so the odd lane is span index 1, 3, ...
        let span: Vec<u8> = (0..0x4000)
            .map(|i| if i % 2 == 1 { (i / 2) as u8 } else { 0xFF })
            .collect();
        let packed = layout.pack(&span).unwrap();
        assert_eq!(packed.len(), 0x2000);
        assert_eq!(&packed[..3], &[0, 1, 2]);
        let mut back = vec![0xFF; 0x4000];
        layout.unpack_into(&packed, &mut back).unwrap();
        assert_eq!(back, span);
    }

    #[test]
    fn sram_lengths_are_checked_not_truncated() {
        let layout = SramLayout::from_header(&header(0xF8, 0x20_0001, 0x20_3FFF)).unwrap();
        assert!(layout.pack(&[0; 0x2000]).is_err());
        assert!(layout.unpack_into(&[0; 0x4000], &mut [0; 0x4000]).is_err());
    }

    #[test]
    fn no_ram_header_means_no_layout() {
        assert_eq!(SramLayout::from_header(&vec![0; 0x200]), None);
        assert_eq!(
            SramLayout::from_header(&header(0x12, 0x20_0001, 0x20_3FFF)),
            None
        );
        assert_eq!(
            SramLayout::from_header(&header(0xE0, 0x20_0000, 0x20_FFFF)).map(|l| l.packed_len()),
            Some(0x1_0000)
        );
    }

    #[test]
    fn packs_bus_cram_words() {
        assert_eq!(pack_cram_word(0x0EEE), 0x1FF);
        assert_eq!(pack_cram_word(0x000E), 0x007);
        assert_eq!(pack_cram_word(0x00E0), 0x038);
        assert_eq!(pack_cram_word(0x0E00), 0x1C0);
    }

    #[test]
    fn refuses_tables_that_disagree() {
        let normal = [0, 36, 73, 109, 146, 182, 219, 255];
        let shadow = [0, 18, 36, 55, 73, 91, 109, 128];
        let mut highlight = [128, 146, 164, 182, 200, 219, 237, 255];
        assert!(ladder_from_tables(shadow, normal, highlight).is_ok());
        highlight[1] = 147;
        assert_eq!(
            ladder_from_tables(shadow, normal, highlight),
            Err(LadderConflict {
                level: 8,
                first: 146,
                second: 147
            })
        );
    }
}
