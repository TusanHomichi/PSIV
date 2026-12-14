//! Gate tooling, process-tree measurement, and kept-worktree preparation (`psiv-gate`).
//!
//! Hosts reusable `/proc` sampling helpers ([`procfs`]), advisory `flock(2)`
//! ownership and ancestor probes ([`flock`]), the `tree-rss` measurement
//! command ([`tree_rss`]), and the `worktree` preparation helper ([`worktree`]).

#![forbid(unsafe_code)]

#[cfg(target_os = "linux")]
pub mod admission;
mod cleanup;
pub mod flock;
#[cfg(target_os = "linux")]
pub mod handoff;
#[cfg(target_os = "linux")]
pub mod locations;
#[cfg(target_os = "linux")]
pub mod lock_reporting;
pub mod procfs;
pub mod tree_rss;
pub mod worktree;
