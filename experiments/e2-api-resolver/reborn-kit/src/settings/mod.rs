//! One `settings.json` layout for every game on the kit (E9), with typed
//! migration from each game's legacy layouts and fail-closed persistence.
//!
//! ```json
//! { "format_version": 3,
//!   "mods": { "root": null, "entries": [ { "id": "a", "enabled": true } ] },
//!   "game": { ...game-owned settings... } }
//! ```
//!
//! Loading never writes. A file this build cannot use is either moved
//! aside intact (damaged) or left untouched with saving locked (newer
//! version, unreadable, older than the oldest migration). Saving is only
//! possible through a [`SettingsFile`], which exists only when the file is
//! writable.

mod file;
pub mod migrate;

pub use file::{SaveError, SettingsFile};
pub use migrate::{Chain, KnownPack, MigrationContext, MigrationError, RunError};

use crate::json::{DecodeError, FileId, JsonPointer, NodeKind, SyntaxError, decode_lenient, parse};
use crate::manifest::PackId;
use crate::resolver::ModEntry;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Settings file name.
pub const SETTINGS_FILE: &str = "settings.json";

/// Version key of the unified layout.
pub const VERSION_KEY: &str = "format_version";

/// The mod list every game shares.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModSettings {
    /// Root override; `None` uses the game's default root.
    #[serde(default)]
    pub root: Option<PackId>,
    /// The player's entries, in load order.
    #[serde(default)]
    pub entries: Vec<ModEntry>,
}

/// A game's own settings block and its migration history.
pub trait GameSettings: Serialize + DeserializeOwned + Default + Clone + 'static {
    /// Key holding the version in legacy files that did not use
    /// [`VERSION_KEY`] (checked only when that key is absent).
    const LEGACY_VERSION_KEY: Option<&'static str> = None;
    /// Version assumed when a file names none (`None`: such a file is damaged).
    const MISSING_VERSION: Option<u32> = None;

    /// Every supported layout, oldest first, ending at the unified one.
    fn migrations() -> Chain<Settings<Self>>;
}

/// The unified file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings<G> {
    format_version: u32,
    /// The mod list.
    #[serde(default)]
    pub mods: ModSettings,
    /// The game's block.
    #[serde(default)]
    pub game: G,
}

impl<G: GameSettings> Settings<G> {
    /// Settings at the current version.
    #[must_use]
    pub fn new(mods: ModSettings, game: G) -> Self {
        Self {
            format_version: G::migrations().current(),
            mods,
            game,
        }
    }

    /// Version this value was decoded at (current unless read from a newer file).
    #[must_use]
    pub const fn format_version(&self) -> u32 {
        self.format_version
    }
}

impl<G: GameSettings> Default for Settings<G> {
    fn default() -> Self {
        Self::new(ModSettings::default(), G::default())
    }
}

/// Why a file was moved aside.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum Damage {
    /// Not UTF-8.
    NotUtf8,
    /// Not JSON.
    Syntax(SyntaxError),
    /// No usable version number.
    Version {
        /// Where the version was expected.
        pointer: JsonPointer,
    },
    /// Does not match its version's layout.
    Layout(DecodeError),
    /// Matches its layout but cannot be migrated.
    Migration(MigrationError),
}

/// Why saving is locked this session.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum LockReason {
    /// Written by a newer build.
    Newer {
        /// Version found.
        found: u32,
        /// Newest this build writes.
        supported: u32,
    },
    /// Older than the oldest supported migration.
    TooOld {
        /// Version found.
        found: u32,
        /// Oldest this build reads.
        oldest: u32,
    },
    /// The file could not be read.
    Unreadable(io::ErrorKind),
    /// A damaged file could not be moved aside.
    BackupFailed {
        /// Why it was damaged.
        damage: Damage,
        /// The move error.
        error: io::ErrorKind,
    },
}

/// Something the player should be told after loading.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum Notice {
    /// A damaged file was kept as `kept_as`; defaults are in use.
    Damaged {
        /// Why.
        damage: Damage,
        /// Backup path.
        kept_as: PathBuf,
    },
    /// Saving is locked; the file stays as it is.
    Locked(Arc<LockReason>),
    /// A newer file was read as far as this build understands it.
    NewerReadInPart {
        /// Keys this build ignored.
        ignored: Vec<JsonPointer>,
    },
    /// A legacy file was migrated in memory (written on the first save,
    /// after keeping the original as `settings.json.v<from>.bak`).
    Migrated {
        /// Version read.
        from: u32,
        /// Version it will be saved as.
        to: u32,
        /// Keys the legacy layout carried that no longer exist.
        dropped: Vec<JsonPointer>,
    },
}

/// Whether this session may write the file.
#[derive(Debug)]
pub enum Persistence {
    /// Saving works through this handle.
    Writable(SettingsFile),
    /// The file must stay untouched; changes live in memory only.
    Locked(Arc<LockReason>),
}

/// The result of [`load`].
#[derive(Debug)]
pub struct Loaded<G> {
    /// Settings to use.
    pub settings: Settings<G>,
    /// Whether `settings` came from the file (not defaults).
    pub from_file: bool,
    /// Whether and how the session may save.
    pub persistence: Persistence,
    /// What to tell the player.
    pub notices: Vec<Notice>,
}

enum Probe {
    Version(u32),
    Damaged(Damage),
}

fn probe<G: GameSettings>(root: &crate::json::Node) -> Probe {
    let Some(members) = root.as_object() else {
        return Probe::Damaged(Damage::Version {
            pointer: JsonPointer::root(),
        });
    };
    let key = [Some(VERSION_KEY), G::LEGACY_VERSION_KEY]
        .into_iter()
        .flatten()
        .find(|k| members.iter().any(|m| m.key == *k));
    let Some(key) = key else {
        return G::MISSING_VERSION.map_or_else(
            || {
                Probe::Damaged(Damage::Version {
                    pointer: JsonPointer::root().child(VERSION_KEY),
                })
            },
            Probe::Version,
        );
    };
    let node = root.get(key).expect("found above");
    match &node.kind {
        NodeKind::Number(n) => match n.as_u64().and_then(|v| u32::try_from(v).ok()) {
            Some(v) => Probe::Version(v),
            None => Probe::Damaged(Damage::Version {
                pointer: JsonPointer::root().child(key),
            }),
        },
        _ => Probe::Damaged(Damage::Version {
            pointer: JsonPointer::root().child(key),
        }),
    }
}

/// Loads `path`, never discarding or rewriting a file it cannot use.
pub fn load<G: GameSettings>(path: &Path, cx: &MigrationContext) -> Loaded<G> {
    let chain = G::migrations();
    let writable = |backup: Option<u32>| Persistence::Writable(SettingsFile::new(path, backup));
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Loaded {
                settings: Settings::default(),
                from_file: false,
                persistence: writable(None),
                notices: Vec::new(),
            };
        }
        Err(e) => return locked(LockReason::Unreadable(e.kind()), None, Vec::new()),
    };
    let slice = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
    let Ok(text) = std::str::from_utf8(slice) else {
        return damaged(path, Damage::NotUtf8);
    };
    let root = match parse(FileId::SYNTHETIC, text) {
        Ok(root) => root,
        Err(e) => return damaged(path, Damage::Syntax(e)),
    };
    let version = match probe::<G>(&root) {
        Probe::Version(v) => v,
        Probe::Damaged(d) => return damaged(path, d),
    };
    let current = chain.current();
    if version > current {
        let reason = LockReason::Newer {
            found: version,
            supported: current,
        };
        return match decode_lenient::<Settings<G>>(&root) {
            Ok((settings, ignored)) => locked(
                reason,
                Some(settings),
                vec![Notice::NewerReadInPart { ignored }],
            ),
            Err(_) => locked(reason, None, Vec::new()),
        };
    }
    if version < chain.first() {
        return locked(
            LockReason::TooOld {
                found: version,
                oldest: chain.first(),
            },
            None,
            Vec::new(),
        );
    }
    match chain.run(version, &root, cx) {
        Ok((mut settings, dropped)) => {
            let migrated = version < current;
            settings.format_version = current;
            Loaded {
                settings,
                from_file: true,
                persistence: writable(migrated.then_some(version)),
                notices: if migrated {
                    vec![Notice::Migrated {
                        from: version,
                        to: current,
                        dropped,
                    }]
                } else {
                    Vec::new()
                },
            }
        }
        Err(RunError::Decode(e)) => damaged(path, Damage::Layout(e)),
        Err(RunError::Migration(e)) => damaged(path, Damage::Migration(e)),
    }
}

fn locked<G: GameSettings>(
    reason: LockReason,
    settings: Option<Settings<G>>,
    mut notices: Vec<Notice>,
) -> Loaded<G> {
    let reason = Arc::new(reason);
    notices.insert(0, Notice::Locked(reason.clone()));
    Loaded {
        from_file: settings.is_some(),
        settings: settings.unwrap_or_default(),
        persistence: Persistence::Locked(reason),
        notices,
    }
}

fn damaged<G: GameSettings>(path: &Path, damage: Damage) -> Loaded<G> {
    match file::move_to_backup(path) {
        Ok(kept_as) => Loaded {
            settings: Settings::default(),
            from_file: false,
            persistence: Persistence::Writable(SettingsFile::new(path, None)),
            notices: vec![Notice::Damaged { damage, kept_as }],
        },
        Err(error) => locked(
            LockReason::BackupFailed {
                damage,
                error: error.kind(),
            },
            None,
            Vec::new(),
        ),
    }
}

#[cfg(test)]
mod tests;
