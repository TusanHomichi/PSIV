//! SNES types shared by every SNES backend.

/// Standard pad state, bit order `B Y Select Start Up Down Left Right A X L R`
/// (the hardware's serial order, high bit first).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Pad(pub u16);

pub const WORK_RAM_LEN: usize = 0x2_0000;
