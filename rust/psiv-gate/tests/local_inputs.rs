//! Integration tests for `psiv_gate::local_inputs` and `psiv-gate local-inputs` (PSIV #887).
//!
//! Covers shared cache reuse, refusal and trust boundaries, concurrency and
//! pruning, snapshot isolation, synthetic Cargo target isolation, embed audits,
//! real CLI binary behavior, `.gitignore` symlink/pack-staging contracts, and
//! trusted in-process heavy-lock admission using throwaway scratch repositories
//! and fake/synthetic builders (the thin `tools/local_inputs.py` forwarder is
//! covered by `tests/test_gate_local_inputs.py`).
//! Never opens retail ROMs, `runtime-pack/`, `reference/`, or other private data.
#![cfg(target_os = "linux")]
#![forbid(unsafe_code)]

#[path = "local_inputs/support.rs"]
mod support;

#[path = "local_inputs/build_admission.rs"]
mod build_admission;
#[path = "local_inputs/build_and_embed.rs"]
mod build_and_embed;
#[path = "local_inputs/cache_and_links.rs"]
mod cache_and_links;
#[path = "local_inputs/cancellation.rs"]
mod cancellation;
#[path = "local_inputs/cli_binary.rs"]
mod cli_binary;
#[path = "local_inputs/concurrency_and_prune.rs"]
mod concurrency_and_prune;
#[path = "local_inputs/gitignore_inputs.rs"]
mod gitignore_inputs;
#[path = "local_inputs/production_embeds.rs"]
mod production_embeds;
#[path = "local_inputs/safety_and_parity.rs"]
mod safety_and_parity;
