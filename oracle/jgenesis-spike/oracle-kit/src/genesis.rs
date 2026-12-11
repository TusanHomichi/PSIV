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
        write!(f, "ladder level {} is both {} and {}", self.level, self.first, self.second)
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
                return Err(LadderConflict { level, first, second: value });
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
        ladder.iter().position(|&v| v == value).map(|level| level as u8)
    }

    /// The pixel as three ladder levels.
    #[must_use]
    pub fn levels(&self, [r, g, b]: [u8; 3]) -> Option<[u8; 3]> {
        Some([Self::level(&self.r, r)?, Self::level(&self.g, g)?, Self::level(&self.b, b)?])
    }
}

/// The Genesis video capability: VDP memories plus the backend's DAC.
pub trait GenesisVideo: crate::VideoInspect<State = VdpState> {
    fn dac(&self) -> DacLadder;
}

#[cfg(test)]
mod tests {
    use super::*;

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
            Err(LadderConflict { level: 8, first: 146, second: 147 })
        );
    }
}
