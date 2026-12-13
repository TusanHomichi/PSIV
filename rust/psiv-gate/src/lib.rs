//! Gate tooling and process-tree measurement (`psiv-gate`).
//!
//! Hosts reusable `/proc` sampling helpers ([`procfs`]) and the `tree-rss`
//! measurement command ([`tree_rss`]).

#![forbid(unsafe_code)]

pub mod procfs;
pub mod tree_rss;
