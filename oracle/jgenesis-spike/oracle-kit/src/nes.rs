//! NES types shared by every NES backend.

/// Standard pad state, bit order `A B Select Start Up Down Left Right` (the
/// hardware's serial order, first bit lowest).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Pad(pub u8);

pub const WORK_RAM_LEN: usize = 0x800;
