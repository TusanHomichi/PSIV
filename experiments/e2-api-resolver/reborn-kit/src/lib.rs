//! Design spike for the future `reborn-kit`: the generic modding seams a
//! game shares with every other game built on the kit.
//!
//! - [`manifest`]: `mod.json` as [`PackManifest<Ext>`] with a namespaced
//!   game block, [`PackKind`] and resolver relations.
//! - [`source`]: [`PackSource`] (directory, memory, consumer containers).
//! - [`spec`] / [`schema`] / [`codec`]: declarative [`TableSpec`]s, typed
//!   [`TableValidator`]s and round-trippable [`ShorthandCodec`]s.
//! - [`loader`]: the single loader ([`load`] / [`check`]).
//! - [`resolver`]: pure load-order resolution into a UI-ready plan.
//! - [`saves`]: save isolation from what packs actually touched.
//! - [`share`]: the shareability guard.
//! - [`settings`]: unified `settings.json` with typed migration and
//!   fail-closed persistence.
//!
//! See `DESIGN.md` next to this crate for the decisions and evidence.

#![allow(
    clippy::result_large_err,
    reason = "errors are cold and collected into reports; boxing them would only obscure matching"
)]

pub mod codec;
pub mod discovery;
pub mod error;
pub mod json;
pub mod loader;
pub mod manifest;
pub mod resolver;
pub mod saves;
pub mod schema;
pub mod settings;
pub mod share;
pub mod source;
pub mod spec;

pub use codec::{CodecCx, CodecError, RoundTrip, ShorthandCodec, round_trip};
pub use discovery::{DiscoveryEntry, IgnoredReason, Pack, discover_mods, open_pack};
pub use error::{BudgetContributor, ErrorKind, KitError, Location, Report};
pub use loader::{
    ASSETS_DIR, AssetSource, Content, FileRole, PATCHES_DIR, PackFile, PackFiles, check, load,
};
pub use manifest::{
    GameExt, LEGACY_MANIFEST_FILES, MANIFEST_FILE, PackId, PackIdError, PackKind, PackManifest,
    RelationKind, RelationProblem, Relations,
};
pub use resolver::{
    Adjustment, Candidate, Conflict, Displacement, Edge, EdgeKind, MissingDependency,
    MissingProblem, ModEntry, ModInfo, PlanError, PlanRow, PlanStatus, ResolveInput, ResolvedPlan,
    RowState, Strategy, Suggestion, move_entry, resolve, set_enabled,
};
pub use saves::{
    AssetPattern, PresentationPolicy, SaveCause, SavePlan, SaveScope, profile_slug, save_dir,
    save_plan,
};
pub use schema::{ContentSchema, SchemaError, Table, TableHandle, TableValidator, Typed};
pub use settings::{
    Chain, GameSettings, KnownPack, Loaded, LockReason, MigrationContext, MigrationError,
    ModSettings, Notice, Persistence, SETTINGS_FILE, SaveError, Settings, SettingsFile,
};
pub use share::{ShareError, ShareNotice, audit_shareability, ensure_shareable};
pub use source::{
    ContainerFormat, DirSource, MemorySource, PackSource, RelPath, SourceError, SourceErrorKind,
    SourceMap,
};
pub use spec::{
    Budget, CrossRef, FileSet, KeyField, KeyKind, KeyPart, KeyProblem, ReadOnlyField, RecordKey,
    TableLayout, TableSpec,
};
