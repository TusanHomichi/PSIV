//! Gate tooling and process-tree measurement (`psiv-gate`).
//!
//! Hosts reusable `/proc` sampling helpers ([`procfs`]), advisory `flock(2)`
//! ownership and ancestor probes ([`flock`]), and the `tree-rss` measurement
//! command ([`tree_rss`]).

#![forbid(unsafe_code)]

#[cfg(target_os = "linux")]
pub mod admission;
pub mod flock;
#[cfg(target_os = "linux")]
pub mod handoff;
#[cfg(target_os = "linux")]
pub mod locations;
#[cfg(target_os = "linux")]
pub mod lock_reporting;
pub mod procfs;
pub mod tree_rss;
