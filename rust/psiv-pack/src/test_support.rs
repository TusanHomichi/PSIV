//! Shared unit-test helpers for `psiv-pack`: cached retail ROM loading,
//! emitted file tree collection, section emission, and strict JSON extractors.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::OnceLock;

use serde_json::{Map, Value};

/// Shared retail ROM handle (verified at most once per test process), sharing
/// lazy decode/map/routine/name caches across read-only tests.
pub(crate) fn shared_retail_rom(what: &str) -> Option<&'static crate::Rom> {
    static RETAIL: OnceLock<Option<crate::Rom>> = OnceLock::new();
    let cached = RETAIL
        .get_or_init(|| {
            let path = psiv_testkit::repo_root().join("Phantasy Star IV (USA).md");
            match std::fs::read(&path) {
                Ok(bytes) => Some(crate::Rom::verify(&path, bytes).unwrap_or_else(|error| {
                    panic!("the local ROM is there but unusable: {error}")
                })),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => panic!("cannot read {}: {error}", path.display()),
            }
        })
        .as_ref();
    if cached.is_none() {
        eprintln!("local retail ROM absent: {what} skipped");
    }
    cached
}

/// The checkout's retail ROM, with fresh decode caches for tests that observe
/// or measure decoding; `None`, with a line saying `what` was skipped, only
/// when no file is there.
pub(crate) fn retail_rom(what: &str) -> Option<crate::Rom> {
    shared_retail_rom(what).map(crate::Rom::fresh_decode_clone)
}

/// Initializes a module-local retail fixture once per test process from the
/// shared retail ROM.
pub(crate) fn cached_retail<T: Send + Sync + 'static>(
    slot: &'static OnceLock<Option<T>>,
    what: &str,
    init: impl FnOnce(&'static crate::Rom) -> T,
) -> Option<&'static T> {
    if let Some(value) = slot.get() {
        if value.is_none() {
            eprintln!("local retail ROM absent: {what} skipped");
        }
        return value.as_ref();
    }
    let rom = shared_retail_rom(what);
    slot.get_or_init(|| rom.map(init)).as_ref()
}

/// [`retail_rom`] for the file at `path`.
pub(crate) fn retail_rom_at(path: &Path, what: &str) -> Option<crate::Rom> {
    retail_rom_from_read(path, what, std::fs::read(path))
}

// Keep the I/O error kind until the skip decision; Rom::read formats it
// into PackError, which cannot distinguish absence from other failures.
pub(crate) fn retail_rom_from_read(
    path: &Path,
    what: &str,
    read: std::io::Result<Vec<u8>>,
) -> Option<crate::Rom> {
    let bytes = match read {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("local retail ROM absent: {what} skipped");
            return None;
        }
        Err(error) => panic!("cannot read {} for {what}: {error}", path.display()),
    };
    match crate::Rom::verify(path, bytes) {
        Ok(rom) => Some(rom),
        Err(error) => panic!("the local ROM is there but unusable for {what}: {error}"),
    }
}

/// Recursively collects every file under `root`, keyed by `/`-separated path
/// relative to `root`. Refuses symlinks.
pub(crate) fn collect_files(root: &Path) -> BTreeMap<String, Vec<u8>> {
    collect_files_under(root, root)
}

/// Recursively collects every file inside `dir`, keyed by `/`-separated path
/// relative to `root`. Refuses symlinks.
pub(crate) fn collect_files_under(root: &Path, dir: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, at: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for entry in std::fs::read_dir(at).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            assert!(!entry.file_type().unwrap().is_symlink());
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                let rel = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .replace('\\', "/");
                out.insert(rel, std::fs::read(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, dir, &mut out);
    out
}

/// Builds a section into a scratch directory and returns its manifest fragment
/// as a `serde_json::Value` plus every emitted file under the scratch root.
pub(crate) fn emit_section<F>(name: &str, build: F) -> (Value, BTreeMap<String, Vec<u8>>)
where
    F: FnOnce(&Path) -> Result<crate::json::Json, crate::PackError>,
{
    let root = psiv_testkit::scratch_dir(name);
    let fragment = Value::try_from(&build(&root).unwrap()).unwrap();
    let files = collect_files(&root);
    (fragment, files)
}

/// Typed assertion extractors on `serde_json::Value`.
pub(crate) trait JsonTestExt {
    fn req_array(&self) -> &[Value];
    fn req_object(&self) -> &Map<String, Value>;
    fn req_usize(&self) -> usize;
    fn req_hex(&self) -> usize;
    fn req_str(&self) -> &str;
}

impl JsonTestExt for Value {
    fn req_array(&self) -> &[Value] {
        self.as_array().unwrap()
    }

    fn req_object(&self) -> &Map<String, Value> {
        self.as_object().unwrap()
    }

    fn req_usize(&self) -> usize {
        self.as_u64().unwrap() as usize
    }

    fn req_hex(&self) -> usize {
        usize::from_str_radix(self.req_str().trim_start_matches("0x"), 16).unwrap()
    }

    fn req_str(&self) -> &str {
        self.as_str().unwrap()
    }
}

pub(crate) fn array(v: &Value) -> &[Value] {
    v.req_array()
}

pub(crate) fn num(v: &Value) -> usize {
    v.req_usize()
}

pub(crate) fn hex(v: &Value) -> usize {
    v.req_hex()
}

/// Text from the cartridge, pinned without quoting it: its length in
/// characters and its SHA-256.
pub(crate) fn text_pin(text: &str) -> (usize, String) {
    use sha2::Digest;
    (
        text.chars().count(),
        crate::png::hex(&sha2::Sha256::digest(text.as_bytes())),
    )
}

#[test]
fn retail_fixture_skips_only_not_found() {
    use std::io::{Error, ErrorKind};
    let path = Path::new("fixture.rom");
    assert!(retail_rom_from_read(path, "missing", Err(ErrorKind::NotFound.into())).is_none());
    for kind in [
        ErrorKind::PermissionDenied,
        ErrorKind::InvalidData,
        ErrorKind::UnexpectedEof,
        ErrorKind::Other,
    ] {
        assert!(
            std::panic::catch_unwind(|| {
                retail_rom_from_read(path, "unreadable", Err(Error::from(kind)))
            })
            .is_err(),
            "{kind:?} must fail"
        );
    }
    for bytes in [Vec::new(), vec![0; 128], vec![0; 3 * 1024 * 1024]] {
        assert!(
            std::panic::catch_unwind(|| {
                retail_rom_from_read(path, "invalid or truncated", Ok(bytes))
            })
            .is_err(),
            "verification errors must fail"
        );
    }
}
