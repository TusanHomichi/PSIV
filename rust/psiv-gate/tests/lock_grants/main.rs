//! Black-box Linux integration tests for `psiv-gate lock gate-lock` and
//! `psiv-gate lock acquire` over `AF_UNIX` `SOCK_SEQPACKET` + `SCM_RIGHTS`.
//!
//! Covers gate-lock non-waiting refusal and `--wait` grant, channel, and
//! `PROJ_WAIT_DIR` behavior, `lock acquire` descriptor counts, classes, and
//! nesting, `--gate` and fast ranking, `ResourcesBusy` head displacement,
//! active raw self-held descriptors, linked worktrees, and cancellation or
//! closed-client-socket handling.

#![cfg(target_os = "linux")]
#![forbid(unsafe_code)]

#[expect(
    dead_code,
    reason = "shared lock_cli harness has helpers used by other test suites"
)]
#[path = "../lock_cli/harness.rs"]
mod harness;
#[expect(
    dead_code,
    reason = "shared lock_cli helper has subprocess modes used by other test suites"
)]
#[path = "../lock_cli/helper.rs"]
mod helper;
#[expect(
    dead_code,
    reason = "shared lock_cli probes has helpers used by other test suites"
)]
#[path = "../lock_cli/probes.rs"]
mod probes;

mod acquire_grants;
mod cancellation;
mod gate_lock;
mod ranking_and_displacement;
mod support;

/// Self-spawned helper entrypoint required by the shared `lock_cli` harness.
/// Does nothing when invoked directly by `cargo test`.
#[test]
fn helper_process() {
    helper::run_helper_if_requested();
}

/// Self-spawned helper entrypoint for `lock_grants`-specific raw self-held
/// exec and client-death (`PR_SET_PDEATHSIG`) scenarios.
#[test]
fn grant_helper_process() {
    support::run_grant_helper_if_requested();
}
