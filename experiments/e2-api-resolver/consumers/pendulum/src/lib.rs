//! Pendulum-shaped consumer of `reborn-kit`, written against the kit's
//! public API only: string ids, a merged dialogue directory, cross-table
//! references, and one [`mount`] that replaces both `ContentStack::mount`
//! and `validate_packs` (discovery, resolution and loading are the kit's).
//!
//! Every table, record and value here is invented for the spike.

pub mod settings;

use reborn_kit::{
    Candidate, Content, ContentSchema, CrossRef, DiscoveryEntry, FileSet, GameExt, IgnoredReason,
    KeyField, KeyKind, KitError, ModEntry, ModInfo, Pack, PlanStatus, Report, ResolveInput,
    ResolvedPlan, SourceMap, Strategy, TableHandle, TableLayout, TableSpec, Typed, discover_mods,
    load, resolve,
};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// `mod.json` `"game": { "pendulum": { ... } }`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PendulumExt {
    /// Era the pack is written for (informational).
    #[serde(default)]
    pub era: Option<String>,
}

impl GameExt for PendulumExt {
    const NAMESPACE: &'static str = "pendulum";
}

/// A faction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Faction {
    /// Display name.
    pub name: String,
    /// Hostile on sight.
    #[serde(default)]
    pub hostile: bool,
}

/// A character, one file each.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Npc {
    /// Id (also the record key).
    pub id: String,
    /// Display name.
    pub name: String,
    /// Faction id.
    pub faction: String,
}

/// A dialogue line; the table is merged from every `dialogue/*.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Line {
    /// Speaking character.
    pub speaker: String,
    /// Text.
    pub text: String,
}

/// `factions.json`.
pub static FACTIONS: TableSpec = TableSpec {
    allow_add: true,
    ..TableSpec::new(
        "factions",
        FileSet::File("factions.json"),
        TableLayout::KeyedObject { key: KeyKind::Str },
    )
};

/// `npcs/*.json`, one record per file keyed by its `id`.
pub static NPCS: TableSpec = TableSpec {
    allow_add: true,
    allow_delete: true,
    refs: &[CrossRef {
        fields: &["/faction"],
        target: "factions",
    }],
    ..TableSpec::new(
        "npcs",
        FileSet::Dir {
            dir: "npcs",
            ext: "json",
        },
        TableLayout::FilePerRecord {
            key: KeyField {
                name: "id",
                kind: KeyKind::Str,
            },
        },
    )
};

/// `dialogue/*.json`, every file an object of lines, merged into one table.
pub static DIALOGUE: TableSpec = TableSpec {
    allow_add: true,
    allow_delete: true,
    refs: &[CrossRef {
        fields: &["/speaker"],
        target: "npcs",
    }],
    ..TableSpec::new(
        "dialogue",
        FileSet::Dir {
            dir: "dialogue",
            ext: "json",
        },
        TableLayout::KeyedObject { key: KeyKind::Str },
    )
};

/// Typed handles.
#[derive(Debug, Clone, Copy)]
pub struct Tables {
    /// Factions.
    pub factions: TableHandle<Faction>,
    /// Characters.
    pub npcs: TableHandle<Npc>,
    /// Dialogue.
    pub dialogue: TableHandle<Line>,
}

/// The Pendulum content schema.
#[must_use]
pub fn schema() -> (ContentSchema, Tables) {
    let mut schema = ContentSchema::new();
    let tables = Tables {
        factions: schema.table(&FACTIONS, Typed::<Faction>::new()),
        npcs: schema.table(&NPCS, Typed::<Npc>::new()),
        dialogue: schema.table(&DIALOGUE, Typed::<Line>::new()),
    };
    schema.validate().expect("valid schema");
    (schema, tables)
}

/// Everything the launcher shows and the game loads.
pub struct Mounted {
    /// The resolver's plan (rows, adjustments, problems, suggestion).
    pub plan: ResolvedPlan,
    /// Loaded content when the plan is ready and every pack validated.
    pub content: Option<Content>,
    /// Loader errors when the plan was ready but content failed.
    pub report: Option<Report>,
    /// Folders and files in `mods/` that are not packs, shown, not dropped.
    pub ignored: Vec<(String, IgnoredReason)>,
}

/// Discovers `mods_dir`, resolves it against `entries` over `root`, and
/// loads the result: the only mount path, so mounting and validating
/// cannot drift apart.
#[allow(
    clippy::result_large_err,
    reason = "the kit's errors are cold and matched by kind; see DESIGN.md"
)]
pub fn mount(
    schema: &ContentSchema,
    root: &Pack<PendulumExt>,
    mods_dir: &Path,
    entries: &[ModEntry],
    strategy: Strategy,
    sources: &mut SourceMap,
) -> Result<Mounted, KitError> {
    let mut packs: Vec<Pack<PendulumExt>> = Vec::new();
    let mut candidates = Vec::new();
    let mut ignored = Vec::new();
    for entry in discover_mods::<PendulumExt>(mods_dir, &[], sources)? {
        match entry {
            DiscoveryEntry::Pack(pack) => {
                candidates.push(Candidate::Valid(ModInfo::of(&pack)));
                packs.push(pack);
            }
            DiscoveryEntry::Invalid { label, error } => candidates.push(Candidate::Invalid {
                source: label,
                error,
            }),
            DiscoveryEntry::Ignored { label, reason } => ignored.push((label, reason)),
        }
    }
    let root_info = ModInfo::of(root);
    let plan = resolve(
        &ResolveInput {
            default_root: Some(&root_info),
            candidates: &candidates,
            entries,
        },
        strategy,
    );
    let (mut content, mut report) = (None, None);
    if plan.status == PlanStatus::Ready {
        let ordered: Vec<&Pack<PendulumExt>> = plan
            .load_order
            .iter()
            .map(|id| {
                std::iter::once(root)
                    .chain(&packs)
                    .find(|p| p.manifest.id == *id)
                    .expect("plan names discovered packs")
            })
            .collect();
        match load(schema, &ordered, sources) {
            Ok(c) => content = Some(c),
            Err(r) => report = Some(r),
        }
    }
    Ok(Mounted {
        plan,
        content,
        report,
        ignored,
    })
}
