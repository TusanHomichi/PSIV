//! Sketch of `kit-oracle`'s backend seam (PSIV#885, "Oracle split").
//!
//! One required trait, [`EmulatorBackend`], covers what every lockstep run
//! needs: power on from [`BootMedia`], advance one video frame under a pad
//! state, and read or write the main CPU's work RAM. Everything an emulator
//! may or may not offer is an optional capability trait a runner asks for by
//! bound: [`VideoInspect`] (console video internals), [`EventTrace`] (bus and
//! CPU events with the PC that caused them) and [`SaveStates`].
//!
//! The crate is MIT and has no dependencies, so a GPL backend (jgenesis) and a
//! dlopened libretro core (Genesis Plus GX) implement the same seam without
//! the seam inheriting either licence. This is a design probe, not the final
//! API; `oracle/jgenesis-spike/README.md` lists what it leaves open,
//! including a DOS backend.

pub mod genesis;
pub mod nes;
pub mod snes;

use core::fmt;

/// What a backend powers on with. Save RAM is a power-on input, not a poke:
/// both cores read it while the cartridge is mapped, before the first frame.
#[derive(Debug, Clone)]
pub struct BootMedia {
    pub rom: Vec<u8>,
    pub save_ram: Option<Vec<u8>>,
}

/// One rendered frame, 8-bit RGB, row-major. Backends convert from their own
/// pixel format so frames compare across backends; the conversion is the
/// backend's DAC, which [`genesis::DacLadder`] makes explicit for Genesis.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<[u8; 3]>,
}

#[derive(Debug)]
pub enum BackendError {
    /// The backend cannot do this at all (a missing capability, not a failure).
    Unsupported(&'static str),
    /// The core refused the media or failed while running.
    Core(String),
    /// A trace buffer overflowed: the capture is incomplete and must not be used.
    TraceDropped { dropped: u64 },
    /// A work-RAM access fell outside the console's work RAM.
    OutOfRange {
        offset: usize,
        len: usize,
        size: usize,
    },
}

impl fmt::Display for BackendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(what) => write!(f, "backend does not support {what}"),
            Self::Core(message) => write!(f, "core error: {message}"),
            Self::TraceDropped { dropped } => write!(f, "trace dropped {dropped} records"),
            Self::OutOfRange { offset, len, size } => {
                write!(
                    f,
                    "work-RAM access {offset:#x}+{len} is outside {size:#x} bytes"
                )
            }
        }
    }
}

impl std::error::Error for BackendError {}

/// The required seam: deterministic frame stepping plus work RAM.
///
/// Frame `n` (1-based, as the oracle tapes count it) is the `n`-th call to
/// [`run_frame`](Self::run_frame) after power-on; where a backend ends a frame
/// relative to V-blank is its own definition, which a lockstep runner must
/// measure rather than assume (`oracle/jgenesis-spike/README.md`, "Frame alignment").
pub trait EmulatorBackend {
    /// The console's controller state for one frame.
    type Pad: Copy + Default;

    /// Core name and revision, recorded in every receipt.
    fn identity(&self) -> String;

    /// Runs until the next frame is complete, with `pad` held throughout.
    fn run_frame(&mut self, pad: Self::Pad) -> Result<(), BackendError>;

    /// Frames run since power-on.
    fn frames_run(&self) -> u64;

    /// Copies work RAM into `out` in CPU address order (byte 0 is the lowest
    /// address, multi-byte values in the CPU's own byte order).
    fn work_ram(&mut self, out: &mut Vec<u8>) -> Result<(), BackendError>;

    /// Writes `bytes` into work RAM at `offset` between frames (the oracle's
    /// `--ram-patch`).
    fn poke_work_ram(&mut self, offset: usize, bytes: &[u8]) -> Result<(), BackendError>;

    /// Battery-backed cartridge RAM now, in the console's canonical form
    /// (Genesis: packed per [`genesis::SramLayout`]), so saves move between
    /// backends. [`BootMedia::save_ram`] takes the same form.
    fn save_ram(&mut self) -> Result<Vec<u8>, BackendError>;

    /// The last completed frame.
    fn frame(&self) -> &Frame;
}

/// Console video internals, typed per console (for Genesis,
/// [`genesis::VdpState`]).
pub trait VideoInspect {
    type State;

    fn video_state(&mut self) -> Result<Self::State, BackendError>;
}

/// Which events a trace records.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TraceSet {
    /// Every read of the video beam counter (Genesis: the VDP HV counter).
    pub beam_counter_reads: bool,
    /// Instruction fetches at these addresses, with the core's cycle counter.
    pub pc_watch: Vec<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TraceEvent {
    /// A beam-counter read: the main CPU's PC and the value the read returned.
    BeamCounterRead { pc: u32, value: u16 },
    /// A watched instruction about to execute, with the core's own cycle
    /// counter (its unit and epoch are backend-defined; compare deltas).
    PcHit { pc: u32, cycle: u64 },
}

/// Observing a run without changing it. Turning a trace on must not change
/// emulation; a backend that cannot promise that must not implement this.
pub trait EventTrace {
    fn set_trace(&mut self, set: &TraceSet) -> Result<(), BackendError>;

    /// Appends the events recorded since the last drain, in emulated order.
    fn drain_trace(&mut self, out: &mut Vec<TraceEvent>) -> Result<(), BackendError>;
}

/// Opaque, backend-specific snapshots. Not portable across backends or
/// backend revisions; a receipt records the backend identity beside one.
pub trait SaveStates {
    fn save_state(&mut self) -> Result<Vec<u8>, BackendError>;

    fn load_state(&mut self, state: &[u8]) -> Result<(), BackendError>;
}
