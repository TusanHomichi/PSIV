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
pub mod cargo_artifacts;
mod cleanup;
pub mod flock;
#[cfg(target_os = "linux")]
pub mod handoff;
#[cfg(target_os = "linux")]
pub mod helpers;
#[cfg(target_os = "linux")]
pub mod local_inputs;
#[cfg(target_os = "linux")]
pub mod locations;
#[cfg(all(test, target_os = "linux"))]
#[path = "../tests/support/lock_probe.rs"]
mod lock_probe;
#[cfg(target_os = "linux")]
pub mod lock_reporting;
pub mod output;
pub mod procfs;
#[cfg(target_os = "linux")]
pub mod reservation;
#[cfg(target_os = "linux")]
pub mod supervise;
pub mod tree_rss;
pub mod worktree;

// A fork in another test thread inherits live flock descriptions until
// exec closes CLOEXEC descriptors. Tests that require an immediate final
// close take a read guard. Child launches in this test binary take a writer.
#[cfg(all(test, target_os = "linux"))]
static TEST_FORK_BARRIER: std::sync::RwLock<()> = std::sync::RwLock::new(());
