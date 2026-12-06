//! Verifies that the committed MIT `packs/sandbox/` matches a fresh run of
//! `psiv_pack::sandbox::build_sandbox_pack` byte-for-byte (zero-ROM check).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

fn collect_files(root: &Path, prefix: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
    let mut entries: Vec<_> = fs::read_dir(root)
        .unwrap_or_else(|e| panic!("read_dir {}: {e}", root.display()))
        .map(|entry| entry.expect("dir entry"))
        .collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name();
        let rel = prefix.join(&name);
        let path = entry.path();
        let ty = entry.file_type().expect("file_type");
        assert!(
            !ty.is_symlink(),
            "unexpected symlink in sandbox: {}",
            rel.display()
        );
        if ty.is_dir() {
            collect_files(&path, &rel, out);
        } else {
            let bytes = fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
            out.insert(rel, bytes);
        }
    }
}

#[test]
fn committed_sandbox_pack_matches_fresh_generation() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let committed_root = repo.join("packs/sandbox");
    assert!(
        committed_root.join("manifest.json").is_file(),
        "missing packs/sandbox/manifest.json"
    );

    let fresh_root = psiv_testkit::scratch_dir("sandbox-fresh");
    psiv_pack::sandbox::build_sandbox_pack(&fresh_root).expect("build_sandbox_pack");

    let mut committed = BTreeMap::new();
    let mut fresh = BTreeMap::new();
    collect_files(&committed_root, Path::new(""), &mut committed);
    collect_files(&fresh_root, Path::new(""), &mut fresh);

    let committed_keys: Vec<_> = committed.keys().cloned().collect();
    let fresh_keys: Vec<_> = fresh.keys().cloned().collect();
    assert_eq!(committed_keys, fresh_keys, "sandbox file list mismatch");

    for (rel, expected_bytes) in &fresh {
        let actual_bytes = &committed[rel];
        assert_eq!(
            actual_bytes,
            expected_bytes,
            "packs/sandbox/{} is stale; regenerate via `cargo run --manifest-path rust/Cargo.toml -p psiv-pack -- sandbox packs/sandbox`",
            rel.display()
        );
    }

    let _ = fs::remove_dir_all(&fresh_root);
}
