//! `mod.json`: the pack descriptor every pack kind shares.
//!
//! [`PackManifest<Ext>`] holds the kit-owned fields plus one namespaced game
//! extension block, `"game": { "<namespace>": { ... } }`. The core is decoded
//! with `deny_unknown_fields`; the extension is decoded by the same strict
//! deserializer, so an unknown field anywhere fails with its pointer. No
//! macro and no god-trait: a game supplies one [`GameExt`] type.

use crate::error::{ErrorKind, KitError, Location};
use crate::json::{self, FileId, JsonPointer, Node, NodeKind};
use semver::{Version, VersionReq};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::ops::RangeInclusive;

/// The descriptor file every pack carries.
pub const MANIFEST_FILE: &str = "mod.json";

/// Descriptor names older tools used; finding one is an actionable error.
pub const LEGACY_MANIFEST_FILES: &[&str] = &["pack.json"];

/// `mod.json` schema versions this build reads.
pub const SUPPORTED_SCHEMA_VERSIONS: RangeInclusive<u32> = 1..=1;

/// A pack id: 1..=64 of `[a-z0-9._-]`, starting with a letter or digit, and
/// not a reserved Windows device name. `+` and `~` are excluded so save
/// profile slugs built from ids cannot collide.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(try_from = "String")]
pub struct PackId(String);

const WINDOWS_RESERVED: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// Why a string is not a [`PackId`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PackIdError {
    /// Empty or longer than 64 bytes.
    Length,
    /// A character outside `[a-z0-9._-]`, or a non-alphanumeric first character.
    Character,
    /// A reserved Windows device name (`con`, `lpt1`, ...).
    Reserved,
}

impl fmt::Display for PackIdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Length => "pack id must be 1..=64 bytes",
            Self::Character => "pack id must be [a-z0-9._-] and start with a letter or digit",
            Self::Reserved => "pack id is a reserved Windows device name",
        })
    }
}

impl std::error::Error for PackIdError {}

impl PackId {
    /// Validates `raw`.
    pub fn new(raw: &str) -> Result<Self, PackIdError> {
        if raw.is_empty() || raw.len() > 64 {
            return Err(PackIdError::Length);
        }
        let ok_char = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b);
        let first_ok = raw.as_bytes()[0].is_ascii_alphanumeric();
        if !first_ok || !raw.bytes().all(ok_char) {
            return Err(PackIdError::Character);
        }
        let stem = raw.split('.').next().unwrap_or(raw);
        if WINDOWS_RESERVED.contains(&stem) {
            return Err(PackIdError::Reserved);
        }
        Ok(Self(raw.to_owned()))
    }

    /// The id text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for PackId {
    type Error = PackIdError;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(&value)
    }
}

impl fmt::Display for PackId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl serde::Serialize for PackId {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.0)
    }
}

/// What role a pack plays. Replaces `replaces_base: bool` and the separate
/// total-conversion code path: every *root* kind supplies complete tables at
/// their pack paths, every overlay supplies `patches/` and `assets/`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, serde::Serialize,
)]
#[serde(rename_all = "snake_case")]
pub enum PackKind {
    /// The game's own data, usually built locally from the original release.
    /// Never shareable; its saves stay in the vanilla `saves/` folder.
    Base,
    /// A zero-original-data starter root that ships with the app.
    Sandbox,
    /// A third-party root that replaces the base entirely.
    TotalConversion,
    /// A mod layered over the active root.
    Overlay,
}

impl PackKind {
    /// Whether this kind is a root (supplies complete tables).
    #[must_use]
    pub const fn is_root(self) -> bool {
        !matches!(self, Self::Overlay)
    }

    /// Whether a pack of this kind may be shared (exported for others).
    #[must_use]
    pub const fn is_shareable(self) -> bool {
        !matches!(self, Self::Base)
    }
}

/// The four manifest relations the resolver understands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RelationKind {
    /// Hard dependency with a semver range; loads earlier.
    Requires,
    /// Soft: load after this pack when it is active.
    LoadAfter,
    /// Soft: load before this pack when it is active.
    LoadBefore,
    /// Must not be active together (semver range).
    Conflicts,
}

/// Why a relation entry is invalid on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RelationProblem {
    /// The pack names itself.
    SelfReference,
    /// The same id in both `load_after` and `load_before`.
    Contradictory,
    /// The same id in both `requires` and `conflicts`.
    RequiresAndConflicts,
    /// A root pack declared ordering relations (roots always load first).
    RootCannotOrder,
}

/// Validated relations of one pack.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Relations {
    /// Hard dependencies: id -> accepted versions.
    pub requires: BTreeMap<PackId, VersionReq>,
    /// Load after these packs when they are active.
    pub load_after: BTreeSet<PackId>,
    /// Load before these packs when they are active.
    pub load_before: BTreeSet<PackId>,
    /// Packs (and versions) that must not be active alongside.
    pub conflicts: BTreeMap<PackId, VersionReq>,
}

/// A game's namespaced manifest extension, decoded from
/// `"game": { "<NAMESPACE>": { ... } }`.
pub trait GameExt: DeserializeOwned + Default {
    /// The key naming this game inside the `game` block.
    const NAMESPACE: &'static str;

    /// Whether this extension changes what a save means (for example a new
    /// game entry point), which isolates saves even for art-only packs.
    fn affects_saves(&self) -> bool {
        false
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CoreManifest {
    schema_version: u32,
    id: PackId,
    name: String,
    version: Version,
    kind: PackKind,
    #[serde(default)]
    authors: Vec<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    requires: BTreeMap<PackId, VersionReq>,
    #[serde(default)]
    load_after: BTreeSet<PackId>,
    #[serde(default)]
    load_before: BTreeSet<PackId>,
    #[serde(default)]
    conflicts: BTreeMap<PackId, VersionReq>,
}

/// A decoded, validated `mod.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackManifest<Ext> {
    /// `mod.json` schema version.
    pub schema_version: u32,
    /// Stable id.
    pub id: PackId,
    /// Display name.
    pub name: String,
    /// Pack version.
    pub version: Version,
    /// Role of the pack.
    pub kind: PackKind,
    /// Author credits.
    pub authors: Vec<String>,
    /// Short description.
    pub description: Option<String>,
    /// Ordering and compatibility relations.
    pub relations: Relations,
    /// The game's extension block (default when absent).
    pub game: Ext,
}

impl<Ext: GameExt> PackManifest<Ext> {
    /// Decodes a parsed `mod.json` (`file` is its id in the source map).
    pub fn from_node(file: FileId, root: &Node) -> Result<Self, KitError> {
        let at = |pointer: JsonPointer, node: &Node| Location {
            file,
            span: node.origin.span,
            pointer,
        };
        let Some(members) = root.as_object() else {
            return Err(KitError::new(
                ErrorKind::ManifestNotObject,
                Some(at(JsonPointer::root(), root)),
            ));
        };
        // Probe the schema version first, so a newer manifest reports its
        // version instead of the fields this build does not know.
        if let Some(member) = root.member("schema_version") {
            let found = match &member.value.kind {
                NodeKind::Number(n) => n.as_u64(),
                _ => None,
            };
            let supported = found.is_some_and(|v| {
                u32::try_from(v).is_ok_and(|v| SUPPORTED_SCHEMA_VERSIONS.contains(&v))
            });
            if !supported {
                return Err(KitError::new(
                    ErrorKind::UnsupportedSchemaVersion {
                        found,
                        supported: SUPPORTED_SCHEMA_VERSIONS,
                    },
                    Some(at(
                        JsonPointer::root().child("schema_version"),
                        &member.value,
                    )),
                ));
            }
        }
        let game_member = members.iter().find(|m| m.key == "game");
        let core_node = Node::new(
            root.origin,
            NodeKind::Object(
                members
                    .iter()
                    .filter(|m| m.key != "game")
                    .cloned()
                    .collect(),
            ),
        );
        let core: CoreManifest = json::decode(&core_node).map_err(|e| KitError::decode(file, e))?;
        let game = match game_member {
            None => Ext::default(),
            Some(member) => decode_game_block::<Ext>(file, &member.value)?,
        };
        let manifest = Self {
            schema_version: core.schema_version,
            id: core.id,
            name: core.name,
            version: core.version,
            kind: core.kind,
            authors: core.authors,
            description: core.description,
            relations: Relations {
                requires: core.requires,
                load_after: core.load_after,
                load_before: core.load_before,
                conflicts: core.conflicts,
            },
            game,
        };
        manifest.check_relations(file, root)?;
        Ok(manifest)
    }

    fn check_relations(&self, file: FileId, root: &Node) -> Result<(), KitError> {
        let r = &self.relations;
        let fail =
            |relation: RelationKind, key: &str, target: &PackId, problem: RelationProblem| {
                let pointer = JsonPointer::root().child(key);
                let span = root
                    .pointer(&pointer)
                    .map_or(root.origin.span, |n| n.origin.span);
                KitError::new(
                    ErrorKind::Relation {
                        relation,
                        target: target.clone(),
                        problem,
                    },
                    Some(Location {
                        file,
                        span,
                        pointer,
                    }),
                )
            };
        let lists: [(RelationKind, &str, Vec<&PackId>); 4] = [
            (
                RelationKind::Requires,
                "requires",
                r.requires.keys().collect(),
            ),
            (
                RelationKind::LoadAfter,
                "load_after",
                r.load_after.iter().collect(),
            ),
            (
                RelationKind::LoadBefore,
                "load_before",
                r.load_before.iter().collect(),
            ),
            (
                RelationKind::Conflicts,
                "conflicts",
                r.conflicts.keys().collect(),
            ),
        ];
        for (relation, key, ids) in &lists {
            for id in ids {
                if **id == self.id {
                    return Err(fail(*relation, key, id, RelationProblem::SelfReference));
                }
                if self.kind.is_root()
                    && matches!(relation, RelationKind::LoadAfter | RelationKind::LoadBefore)
                {
                    return Err(fail(*relation, key, id, RelationProblem::RootCannotOrder));
                }
            }
        }
        if let Some(id) = r.load_after.intersection(&r.load_before).next() {
            return Err(fail(
                RelationKind::LoadBefore,
                "load_before",
                id,
                RelationProblem::Contradictory,
            ));
        }
        if let Some(id) = r.requires.keys().find(|id| r.conflicts.contains_key(*id)) {
            return Err(fail(
                RelationKind::Conflicts,
                "conflicts",
                id,
                RelationProblem::RequiresAndConflicts,
            ));
        }
        Ok(())
    }
}

fn decode_game_block<Ext: GameExt>(file: FileId, node: &Node) -> Result<Ext, KitError> {
    let game_ptr = JsonPointer::root().child("game");
    let Some(members) = node.as_object() else {
        return Err(KitError::new(
            ErrorKind::GameBlockNotObject,
            Some(Location {
                file,
                span: node.origin.span,
                pointer: game_ptr,
            }),
        ));
    };
    if let Some(foreign) = members.iter().find(|m| m.key != Ext::NAMESPACE) {
        return Err(KitError::new(
            ErrorKind::WrongGame {
                expected: Ext::NAMESPACE,
                found: foreign.key.clone(),
            },
            Some(Location {
                file,
                span: foreign.key_origin.span,
                pointer: game_ptr.child(foreign.key.clone()),
            }),
        ));
    }
    match members.first() {
        None => Ok(Ext::default()),
        Some(member) => json::decode::<Ext>(&member.value).map_err(|mut e| {
            e.pointer = game_ptr.child(Ext::NAMESPACE).join(&e.pointer);
            KitError::decode(file, e)
        }),
    }
}
