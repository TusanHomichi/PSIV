//! Where saves go, and the `mod_profile.json` sidecar beside modded saves.
//!
//! The scope is the kit's [`save_plan`], decided from the files each
//! active pack actually supplied: the game's own root and overlays that
//! only replace art or audio ([`PRESENTATION`]) keep the vanilla `saves/`;
//! any data patch, scene, new map, `entry_map`, or a root other than the
//! game's own isolates saves into `saves/mods/<profile>/`, keyed by the
//! save-affecting pack ids in load order (never versions, so updating a mod
//! keeps its saves).
//!
//! The sidecar records which packs (and versions) a profile's saves were
//! written with, so the game can say when that changes. A profile folder an
//! older release created for an art-only overlay is reported once
//! ([`LegacyProfile`]).

use super::{ActivePack, ModError, PackOverlay};
use kit_pack::saves::{AssetPattern, PROFILES_DIR, PresentationPolicy, SavePlan, SaveScope};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const ART: &[&str] = &["png"];

/// Assets that cannot change game state: art (and the index images live
/// palettes read), the ship menu's background indices, the sound driver's
/// data, and replacement music.
pub const PRESENTATION: PresentationPolicy = PresentationPolicy {
    patterns: &[
        AssetPattern {
            dir: "battle",
            extensions: ART,
        },
        AssetPattern {
            dir: "dialogue",
            extensions: ART,
        },
        AssetPattern {
            dir: "maps",
            extensions: ART,
        },
        AssetPattern {
            dir: "presentation",
            extensions: ART,
        },
        AssetPattern {
            dir: "shops",
            extensions: ART,
        },
        AssetPattern {
            dir: "sprites",
            extensions: ART,
        },
        AssetPattern {
            dir: "title",
            extensions: ART,
        },
        AssetPattern {
            dir: "travel",
            extensions: ART,
        },
        AssetPattern {
            dir: "ship_menu",
            extensions: &["png", "idx"],
        },
        AssetPattern {
            dir: "sound",
            extensions: &["bin"],
        },
        AssetPattern {
            dir: "audio",
            extensions: &["ogg", "wav"],
        },
        AssetPattern {
            dir: "shaders",
            extensions: &["wgsl"],
        },
        AssetPattern {
            dir: "fonts",
            extensions: &["ttf", "otf"],
        },
    ],
};

/// Where one run's saves go, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavePlacement {
    /// The save folder.
    pub dir: PathBuf,
    /// The kit's decision, with the files that made each pack affect saves.
    pub plan: SavePlan,
    /// The sidecar to keep current, for an isolated profile.
    pub profile: Option<ModProfile>,
}

impl SavePlacement {
    /// Where `overlay`'s saves go under `saves_root`.
    #[must_use]
    pub fn of(overlay: &PackOverlay, saves_root: &Path) -> Self {
        let plan = overlay.save_plan().clone();
        let dir = kit_pack::saves::save_dir(saves_root, &plan.scope);
        let profile = match plan.scope {
            SaveScope::Vanilla => None,
            SaveScope::Profile { .. } => {
                let ids: Vec<&kit_pack::PackId> = plan.affecting.iter().map(|(id, _)| id).collect();
                let packs: Vec<&ActivePack> = overlay
                    .all_packs()
                    .filter(|p| ids.contains(&&p.id))
                    .collect();
                Some(ModProfile::from_packs(&packs))
            }
        };
        Self { dir, plan, profile }
    }
}

/// A profile folder an older release made for the active overlays, which
/// this release no longer uses (their saves now live in [`SavePlacement::dir`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyProfile {
    /// The unused folder.
    pub dir: PathBuf,
    /// Where this release saves for the same mods ([`SavePlacement::dir`]).
    pub now: PathBuf,
}

/// The note left in a legacy folder once the player was told about it: it
/// says where the saves go now, and its presence keeps the notice to once.
pub const LEGACY_NOTE_FILE: &str = "SAVES_MOVED.txt";

impl LegacyProfile {
    /// The folder older releases used for `overlay`'s active overlays, when
    /// it holds saves, differs from where saves go now, and the player has
    /// not been told yet.
    #[must_use]
    pub fn find(
        overlay: &PackOverlay,
        placement: &SavePlacement,
        saves_root: &Path,
    ) -> Option<Self> {
        let ids: Vec<&kit_pack::PackId> = overlay.active_packs().iter().map(|p| &p.id).collect();
        let slug = kit_pack::saves::profile_slug(&ids)?;
        let dir = saves_root.join(PROFILES_DIR).join(slug);
        let has_saves = fs::read_dir(&dir).ok()?.flatten().any(|e| {
            e.path()
                .extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("sram"))
        });
        (has_saves && dir != placement.dir && !dir.join(LEGACY_NOTE_FILE).exists()).then(|| Self {
            dir,
            now: placement.dir.clone(),
        })
    }

    /// Records that the player was told, so the notice shows once, with a
    /// note in the old folder saying where saves go now. The saves there are
    /// never moved or changed.
    ///
    /// # Errors
    ///
    /// The note could not be written.
    pub fn acknowledge(&self) -> Result<(), ModError> {
        let note = format!(
            "PSIV no longer reads the saves in this folder; they are kept as they were.\n\
             Saves for these mods now go to:\n{}\n\
             Copy slot files there to continue them.\n",
            self.now.display()
        );
        fs::write(self.dir.join(LEGACY_NOTE_FILE), note)
            .map_err(|e| ModError::new("save-profile", LEGACY_NOTE_FILE, e.to_string()))
    }
}

/// Filename of the sidecar written alongside modded save slots.
pub const MOD_PROFILE_FILE: &str = "mod_profile.json";

/// Current `mod_profile.json` schema version.
pub const MOD_PROFILE_FORMAT_VERSION: u32 = 1;

/// One active mod recorded in `mod_profile.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModProfileEntry {
    /// Stable mod id.
    pub id: String,
    /// Human-readable mod name at the time the save was written.
    pub name: String,
    /// Mod version string at the time the save was written.
    pub version: String,
}

/// Sidecar metadata stored in `mod_profile.json` beside modded `.sram` files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModProfile {
    /// Profile sidecar format version (`MOD_PROFILE_FORMAT_VERSION`).
    #[schemars(extend("const" = MOD_PROFILE_FORMAT_VERSION))]
    pub format_version: u32,
    /// Active mods in load order when this save directory was written.
    pub mods: Vec<ModProfileEntry>,
}

/// Difference between a save directory's recorded `mod_profile.json` and the
/// currently loaded mod list.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ModProfileDiff {
    /// Mod IDs that are active now but were not recorded in the save profile.
    pub added: Vec<String>,
    /// Mod IDs that were recorded in the save profile but are not active now.
    pub removed: Vec<String>,
    /// `(id, previous_version, current_version)` for mods whose version changed.
    pub version_changes: Vec<(String, String, String)>,
    /// True when the same mod IDs are active in a different load order.
    pub order_changed: bool,
}

impl ModProfileDiff {
    /// Returns `true` when the saved profile matches the active mod set and
    /// versions exactly.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.added.is_empty()
            && self.removed.is_empty()
            && self.version_changes.is_empty()
            && !self.order_changed
    }
}

impl ModProfile {
    /// The profile of `packs` (the save-affecting packs, in load order).
    #[must_use]
    pub fn from_packs(packs: &[&ActivePack]) -> Self {
        Self {
            format_version: MOD_PROFILE_FORMAT_VERSION,
            mods: packs
                .iter()
                .map(|p| ModProfileEntry {
                    id: p.id.as_str().to_owned(),
                    name: p.name.clone(),
                    version: p.version.to_string(),
                })
                .collect(),
        }
    }

    /// Compares `self` (the currently active mods) against `previous` (loaded
    /// from an existing save directory's `mod_profile.json`).
    #[must_use]
    pub fn diff_against(&self, previous: &Self) -> ModProfileDiff {
        let prev_map: BTreeMap<&str, &str> = previous
            .mods
            .iter()
            .map(|m| (m.id.as_str(), m.version.as_str()))
            .collect();
        let curr_map: BTreeMap<&str, &str> = self
            .mods
            .iter()
            .map(|m| (m.id.as_str(), m.version.as_str()))
            .collect();

        let added = self
            .mods
            .iter()
            .filter(|m| !prev_map.contains_key(m.id.as_str()))
            .map(|m| m.id.clone())
            .collect::<Vec<_>>();
        let removed = previous
            .mods
            .iter()
            .filter(|m| !curr_map.contains_key(m.id.as_str()))
            .map(|m| m.id.clone())
            .collect::<Vec<_>>();
        let version_changes = self
            .mods
            .iter()
            .filter_map(|m| {
                let prev = prev_map.get(m.id.as_str())?;
                (*prev != m.version.as_str())
                    .then(|| (m.id.clone(), (*prev).to_owned(), m.version.clone()))
            })
            .collect::<Vec<_>>();

        let order_changed = added.is_empty()
            && removed.is_empty()
            && self
                .mods
                .iter()
                .map(|m| m.id.as_str())
                .ne(previous.mods.iter().map(|m| m.id.as_str()));

        ModProfileDiff {
            added,
            removed,
            version_changes,
            order_changed,
        }
    }

    /// Reads `mod_profile.json` from `dir` if present.
    pub fn read_from_dir(dir: &Path) -> Result<Option<Self>, ModError> {
        let path = dir.join(MOD_PROFILE_FILE);
        if !path.is_file() {
            return Ok(None);
        }
        let text = fs::read_to_string(&path).map_err(|error| {
            ModError::new(
                "save-profile",
                MOD_PROFILE_FILE,
                format!("could not read profile: {error}"),
            )
        })?;
        let profile: Self = serde_json::from_str(&text).map_err(|error| {
            ModError::new(
                "save-profile",
                MOD_PROFILE_FILE,
                format!("invalid JSON: {error}"),
            )
        })?;
        if profile.format_version != MOD_PROFILE_FORMAT_VERSION {
            return Err(ModError::new(
                "save-profile",
                MOD_PROFILE_FILE,
                format!(
                    "format_version {} is not supported; this build reads version \
                     {MOD_PROFILE_FORMAT_VERSION}",
                    profile.format_version
                ),
            ));
        }
        Ok(Some(profile))
    }

    /// Atomically writes `mod_profile.json` into `dir`.
    pub fn write_to_dir(&self, dir: &Path) -> Result<(), ModError> {
        fs::create_dir_all(dir).map_err(|error| {
            ModError::new(
                "save-profile",
                MOD_PROFILE_FILE,
                format!("could not create save dir: {error}"),
            )
        })?;
        atomic_write_json(dir, MOD_PROFILE_FILE, self, "save-profile")
    }
}

/// Writes `value` as pretty JSON, newline-terminated, to `dir/file_name`
/// through a uniquely named sibling temp file that is synced and then renamed
/// over the target, so a reader sees the old file or the new one and never a
/// mix. Failures name `owner` and `file_name`.
fn atomic_write_json<T: Serialize + ?Sized>(
    dir: &Path,
    file_name: &str,
    value: &T,
    owner: &str,
) -> Result<(), ModError> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let fail = |detail: String| ModError::new(owner, file_name, detail);
    let mut json = serde_json::to_string_pretty(value)
        .map_err(|error| fail(format!("encode failed: {error}")))?;
    json.push('\n');
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!("{file_name}.tmp.{}.{seq}", std::process::id()));
    let written = (|| -> std::io::Result<()> {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(json.as_bytes())?;
        file.sync_all()
    })();
    if let Err(error) = written {
        let _ = fs::remove_file(&tmp);
        return Err(fail(format!("write failed: {error}")));
    }
    if let Err(error) = fs::rename(&tmp, dir.join(file_name)) {
        let _ = fs::remove_file(&tmp);
        return Err(fail(format!("rename failed: {error}")));
    }
    Ok(())
}
