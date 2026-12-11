//! Design spike for a game-independent modding kit's patch engine.
//!
//! - **E1 — patch algebra.** One table abstraction with three wire encodings
//!   (keyed arrays in stable or dense order, map objects, merged
//!   directories), tagged-union replacement on tag change, explicit
//!   `$replace`/`$unset`, configurable number policy, primitive sets, sparse
//!   grids, and two-tier deletes.
//! - **E4 — conflict provenance.** A sparse write ledger that classifies
//!   overlapping writes between mods, with a zero-cost "off" mode.
//! - **E8 — schema equivalence.** Draft 2020-12 patch schemas generated from
//!   the same type model the context-free parser uses, plus fuzz entrypoints.
//!
//! Layers: [`codec`] (wire to [`node::Node`]), [`patch`] (context-free parse),
//! [`apply`] (base-dependent), [`diff`], [`compose`] (mods and load order),
//! [`constraints`] (post-merge), [`schema`]. [`workload`] feeds the
//! provenance measurements. See `DESIGN.md`.

pub mod apply;
pub mod codec;
pub mod compose;
pub mod constraints;
pub mod diff;
pub mod error;
pub mod fuzz;
pub mod generate;
pub mod infer;
pub mod key;
pub mod node;
pub mod num;
pub mod patch;
pub mod provenance;
pub mod schema;
pub mod ty;
pub mod workload;
