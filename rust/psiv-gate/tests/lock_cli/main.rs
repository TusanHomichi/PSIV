//! Black-box Linux integration tests for the `psiv-gate lock` CLI.
//!
//! Covers CLI contracts, queue ordering, Capture slot caps (`run --slots N`),
//! memory budgets, worktree path resolution, raw-ancestor checks, and
//! `PROJ_WAIT_DIR` wait notices. Unit and injectable tests for admission,
//! reporting, metadata, and holder discovery live in their library modules.

#![cfg(target_os = "linux")]
#![forbid(unsafe_code)]

mod budget;
mod cancellation;
mod cli;
mod harness;
mod helper;
mod path_and_parent;
mod probes;
mod queue;
mod runner_wait;
mod slots;

/// Self-spawned helper entrypoint for child processes in this test binary.
/// Does nothing when invoked directly by `cargo test`.
#[test]
fn helper_process() {
    match std::env::var(helper::HELPER_MODE_ENV).as_deref() {
        Ok(name @ ("stop_child" | "stop_grandchild" | "stop_detach" | "stop_orphan")) => {
            cancellation::helper(name);
        }
        _ => helper::run_helper_if_requested(),
    }
}
