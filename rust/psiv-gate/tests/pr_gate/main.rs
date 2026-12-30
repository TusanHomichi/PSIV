//! Integration tests for `psiv-gate pr-gate` covering verdict logic,
//! kept-worktree isolation, ODB pinned-main bootstrap, user systemd scopes,
//! worktree locking, and signal supervision.
#![cfg(target_os = "linux")]

mod helpers;
mod scope;
mod steps;
mod support;
mod verdict;
mod worktree;

#[test]
fn helper() {
    helpers::maybe_run_helper();
}
