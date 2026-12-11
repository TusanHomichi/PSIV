//! jgenesis behind the `oracle-kit` seam: [`Genesis`], [`Snes`] and [`Nes`].
//!
//! Each wraps one jgenesis core and drives `EmulatorTrait::tick` (one CPU
//! instruction per call) until the core reports a rendered frame. The
//! frontend traits jgenesis asks for are satisfied by [`host`]'s headless
//! sinks: no window, audio device, timer or file system.

mod genesis;
mod host;
mod nes;
mod snes;

pub use genesis::{FrameBoundary, Genesis, TickPath};
pub use nes::Nes;
pub use snes::Snes;

/// The jgenesis revision this crate is built against (`Cargo.toml`).
pub const JGENESIS_REV: &str = "f4558c40f1852fe497c90472011acc60acf64fc5";
