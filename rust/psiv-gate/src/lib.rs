//! Gate tooling, process-tree measurement, and kept-worktree preparation (`psiv-gate`).
//!
//! Hosts reusable `/proc` sampling helpers ([`procfs`]), advisory `flock(2)`
//! ownership and ancestor probes ([`flock`]), the `tree-rss` measurement
//! command ([`tree_rss`]), the `worktree` preparation helper ([`worktree`]),
//! and (on Linux) worktree local-input linking and shared pack-cache
//! management ([`local_inputs`]).

#![forbid(unsafe_code)]

#[cfg(target_os = "linux")]
pub mod admission;
mod cleanup;
pub mod flock;
#[cfg(target_os = "linux")]
pub mod handoff;
#[cfg(target_os = "linux")]
pub mod local_inputs;
#[cfg(target_os = "linux")]
pub mod locations;
#[cfg(target_os = "linux")]
pub mod lock_reporting;
pub mod procfs;
#[cfg(target_os = "linux")]
pub mod reservation;
#[cfg(target_os = "linux")]
pub mod supervise;
pub mod tree_rss;
pub mod worktree;
