//! Engine tests through the public API, against a small test spec: one
//! game-neutral pack with a keyed table, a dense table, a cell grid and
//! derived counts, and a manifest with one extra field. A second game plugs
//! in exactly this way.

mod inventory;
mod overlay;
mod patch;

use kit_pack::{
    CellGridSpec, CellValueKind, CountRule, DerivedCountSpec, FilePattern, KeyedArraySpec,
    ManifestFormat, ModEngine, NoHooks, PackSpec, Product, VersionCompatibilityPolicy,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Keyed tables of the test pack.
const KEYED: &[KeyedArraySpec] = &[
    KeyedArraySpec::additive(FilePattern::Exact("items.json"), &["items"], "id"),
    KeyedArraySpec::additive_dense(FilePattern::Exact("lines.json"), &["lines"], "id"),
    KeyedArraySpec::edit_only(
        FilePattern::Prefix {
            prefix: "rooms/",
            suffix: ".json",
        },
        &["doors"],
        "id",
    ),
];

/// A 4-bit grid in numeric rows.
const NIBBLE: CellValueKind = CellValueKind {
    max: 0xF,
    label: "4-bit cell (0..=15)",
    hex_rows: false,
};

const GRIDS: &[CellGridSpec] = &[CellGridSpec {
    file: FilePattern::Prefix {
        prefix: "rooms/",
        suffix: ".json",
    },
    path: &["floor"],
    kind: NIBBLE,
}];

const COUNTS: &[DerivedCountSpec] = &[DerivedCountSpec {
    file: FilePattern::Exact("items.json"),
    path: &[],
    rules: &[CountRule::Length {
        table: "items",
        count: "item_count",
    }],
}];

/// The test game's pack description.
pub(crate) static TEST_SPEC: PackSpec = PackSpec {
    keyed_arrays: KEYED,
    cell_grids: GRIDS,
    dynamic_maps: &[],
    derived_counts: COUNTS,
    pack_manifest: "index.json",
};

/// The engine over [`TEST_SPEC`] with no game hooks.
pub(crate) fn engine() -> ModEngine<'static> {
    ModEngine::new(&TEST_SPEC, &NoHooks)
}

kit_pack::mod_manifest! {
    /// The test game's `mod.json`.
    pub struct TestManifest {
        /// Optional starting room.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub entry_room: Option<u16>,
    }
}

impl ManifestFormat for TestManifest {
    const MOD_FORMAT_COMPATIBILITY: VersionCompatibilityPolicy = VersionCompatibilityPolicy {
        min: 1,
        current: 1,
        max: 1,
    };
    const PACK_FORMAT_COMPATIBILITY: VersionCompatibilityPolicy = VersionCompatibilityPolicy {
        min: 2,
        current: 3,
        max: 3,
    };
    const PRODUCT: Product = Product {
        name: "TestGame",
        check_command: "testgame mod check",
    };

    fn validate_extensions(&self) -> Result<(), String> {
        match self.entry_room {
            Some(0) => Err("`entry_room` 0 is the title room".to_owned()),
            _ => Ok(()),
        }
    }

    fn inherit_extensions(&mut self, existing: &Self) {
        if self.entry_room.is_none() {
            self.entry_room = existing.entry_room;
        }
    }
}

/// A fresh scratch directory under Cargo's per-target test scratch root
/// (`CARGO_TARGET_TMPDIR`), removed when the guard drops. The name holds the
/// label, the process id and a counter, and is created exclusively, so
/// parallel tests and concurrent `cargo test` runs never share one.
pub(crate) struct Scratch(PathBuf);

impl Scratch {
    pub(crate) fn new(label: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = Path::new(env!("CARGO_TARGET_TMPDIR"));
        std::fs::create_dir_all(root).expect("create the scratch root");
        let pid = std::process::id();
        loop {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = root.join(format!("kit-pack-{label}-{pid}-{n}"));
            match std::fs::create_dir(&dir) {
                Ok(()) => return Self(dir),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => panic!("cannot create {}: {error}", dir.display()),
            }
        }
    }
}

impl std::ops::Deref for Scratch {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Writes `text` to `root/rel`, creating parent directories.
pub(crate) fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().expect("file has a parent")).expect("mkdir");
    std::fs::write(path, text).expect("write file");
}
