//! Isolated standalone Bevy 0.20.1 development host for PSIV's
//! `psiv-runtime::Session`, shared live planes (`StagePlane`, `WindowPlane`,
//! `FieldCanvas`), bound `PresentationState`, and strict
//! `psiv-frame::software::Renderer::compose_frame`.
//!
//! Boundary split:
//! - `kit-bevy-host`: shared game-agnostic headless Bevy 0.20.1 display target,
//!   app configuration, keyboard-edge feeder, adapter proof, surface upload, and
//!   two-pass synchronous RGB24 readback.
//! - [`bevy_host`] and [`isolation`]: PSIV's 1:1 sprite display setup, RGBA8
//!   upload / covered-rect comparison helpers, and scratch-directory isolation.
//! - [`live_planes`]: separate live Bevy camera-sprite display path over
//!   `psiv_frame`'s shared `StagePlane`, `WindowPlane`, and `FieldCanvas`.
//! - [`keymap`] and [`session_host`]: thin PSIV wiring over `Session`, `Pad`,
//!   `PresentationState`, `HostEffects`, `RenderCaches`, and `compose_frame`.
//! - [`capture`]: reusable scheduled live-planes GPU capture host over shared
//!   `LaunchSelectors`, `boot_session`, `HarnessStepper`, and `PendingCapture`.
//! - [`controls`]: launchable zero-ROM MIT sandbox positive and negative controls.
//! - [`tape`]: scheduled Bevy tape replay host over
//!   `PsivSessionResource`, `step_session_system`, `KeyboardEdgeFeeder`,
//!   `keymap`, `HarnessStepper`, and `TapeSequencer`; CPU-only unless an
//!   observation requests a rendered capture.
//! - [`windowed`]: opt-in Bevy window for the sandbox or a local runtime pack over
//!   the same `PsivSessionResource`, `LivePlanes`, `HostUpdateSet`, and
//!   `step_session_system`.
//! - [`shell`]: desktop UI font, Slate-Indigo Glass widgets, navigation stack,
//!   and Pause / System drawer consuming `psiv_shell`.

mod audio;
pub mod bevy_host;
pub mod capture;
pub mod controls;
pub mod isolation;
pub mod keymap;
pub mod launcher;
pub mod live_planes;
pub mod session_host;
pub mod shell;
pub mod tape;
#[cfg(test)]
mod test_support;
pub mod windowed;
