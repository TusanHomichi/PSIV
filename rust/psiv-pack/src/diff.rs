//! Structural directory, JSON, and PNG comparison for two runtime packs.
//!
//! Replaces the retired Python pack-diff CLI while keeping its JSON leaf
//! diff format, `image_sha256` PNG check (ignoring host zlib compression
//! differences), summary footer, and exit status contract.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::PackError;
use crate::png::image_sha256;
use crate::rom::sha256;

/// Summary of comparing two runtime-pack directories.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackDiffResult {
    pub pack_a: PathBuf,
    pub pack_b: PathBuf,
    pub only_in_a: Vec<String>,
    pub only_in_b: Vec<String>,
    pub identical_files: Vec<String>,
    pub differing_files: Vec<String>,
    pub json_diffs: BTreeMap<String, Vec<String>>,
    pub non_json_diffs: BTreeMap<String, String>,
    pub invalid_json_diffs: BTreeMap<String, String>,
}

impl PackDiffResult {
    pub fn compared_count(&self) -> usize {
        self.identical_files.len() + self.differing_files.len()
    }

    pub fn identical_count(&self) -> usize {
        self.identical_files.len()
    }

    pub fn differing_count(&self) -> usize {
        self.differing_files.len()
    }

    pub fn only_in_a_count(&self) -> usize {
        self.only_in_a.len()
    }

    pub fn only_in_b_count(&self) -> usize {
        self.only_in_b.len()
    }

    pub fn has_differences(&self) -> bool {
        !self.only_in_a.is_empty() || !self.only_in_b.is_empty() || !self.differing_files.is_empty()
    }
}

fn json_repr(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| value.to_string())
}

/// Compute leaf-level structural differences between two JSON values.
pub fn diff_json(a: &Value, b: &Value, path: &str) -> Vec<String> {
    let mut diffs = Vec::new();
    match (a, b) {
        (Value::Object(map_a), Value::Object(map_b)) => {
            let keys: BTreeSet<&str> = map_a
                .keys()
                .chain(map_b.keys())
                .map(String::as_str)
                .collect();
            for key in keys {
                let child = format!("{path}.{key}");
                match (map_a.get(key), map_b.get(key)) {
                    (Some(va), None) => {
                        diffs.push(format!("{child}: {} -> <missing>", json_repr(va)))
                    }
                    (None, Some(vb)) => {
                        diffs.push(format!("{child}: <missing> -> {}", json_repr(vb)))
                    }
                    (Some(va), Some(vb)) => diffs.extend(diff_json(va, vb, &child)),
                    (None, None) => {}
                }
            }
        }
        (Value::Array(arr_a), Value::Array(arr_b)) => {
            if arr_a.len() != arr_b.len() {
                diffs.push(format!("{path}.length: {} -> {}", arr_a.len(), arr_b.len()));
            }
            for (i, (va, vb)) in arr_a.iter().zip(arr_b.iter()).enumerate() {
                let child = format!("{path}[{i}]");
                diffs.extend(diff_json(va, vb, &child));
            }
        }
        _ if a != b => {
            diffs.push(format!("{path}: {} -> {}", json_repr(a), json_repr(b)));
        }
        _ => {}
    }
    diffs
}

fn walk_dir(root: &Path, dir: &Path, out: &mut BTreeMap<String, PathBuf>) -> Result<(), PackError> {
    let entries = fs::read_dir(dir)
        .map_err(|error| PackError(format!("cannot read directory {}: {error}", dir.display())))?;
    for entry in entries {
        let entry = entry.map_err(|error| {
            PackError(format!(
                "cannot inspect entry under {}: {error}",
                dir.display()
            ))
        })?;
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|error| PackError(format!("cannot stat {}: {error}", path.display())))?;
        if file_type.is_dir() {
            walk_dir(root, &path, out)?;
        } else if file_type.is_file() || (file_type.is_symlink() && path.is_file()) {
            let rel = path.strip_prefix(root).map_err(|error| {
                PackError(format!("cannot relativize {}: {error}", path.display()))
            })?;
            let posix = rel
                .iter()
                .map(|part| part.to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            out.insert(posix, path);
        }
    }
    Ok(())
}

fn collect_pack_files(pack_dir: &Path) -> Result<BTreeMap<String, PathBuf>, PackError> {
    let resolved = fs::canonicalize(pack_dir).map_err(|error| {
        PackError(format!(
            "cannot resolve pack directory {}: {error}",
            pack_dir.display()
        ))
    })?;
    let mut files = BTreeMap::new();
    walk_dir(&resolved, &resolved, &mut files)?;
    Ok(files)
}

fn check_pack_dir(path: &Path, label: &str) -> Result<(), PackError> {
    if !path.exists() {
        return Err(PackError(format!(
            "{label} does not exist: {}",
            path.display()
        )));
    }
    if !path.is_dir() {
        return Err(PackError(format!(
            "{label} is not a directory: {}",
            path.display()
        )));
    }
    Ok(())
}

fn has_ext_ascii_ignore_case(rel_path: &str, ext: &str) -> bool {
    rel_path
        .rsplit_once('.')
        .is_some_and(|(_, suffix)| suffix.eq_ignore_ascii_case(ext))
}

/// Compare two runtime-pack directories and return structured diff results.
pub fn compare_packs(pack_a: &Path, pack_b: &Path) -> Result<PackDiffResult, PackError> {
    check_pack_dir(pack_a, "Pack A")?;
    check_pack_dir(pack_b, "Pack B")?;
    let files_a = collect_pack_files(pack_a)?;
    let files_b = collect_pack_files(pack_b)?;

    let mut only_in_a = Vec::new();
    let mut only_in_b = Vec::new();
    let mut identical_files = Vec::new();
    let mut differing_files = Vec::new();
    let mut json_diffs = BTreeMap::new();
    let mut non_json_diffs = BTreeMap::new();
    let mut invalid_json_diffs = BTreeMap::new();

    for rel in files_a.keys() {
        if !files_b.contains_key(rel) {
            only_in_a.push(rel.clone());
        }
    }
    for rel in files_b.keys() {
        if !files_a.contains_key(rel) {
            only_in_b.push(rel.clone());
        }
    }

    for (rel, path_a) in &files_a {
        let Some(path_b) = files_b.get(rel) else {
            continue;
        };
        let bytes_a = fs::read(path_a)
            .map_err(|error| PackError(format!("cannot read {}: {error}", path_a.display())))?;
        let bytes_b = fs::read(path_b)
            .map_err(|error| PackError(format!("cannot read {}: {error}", path_b.display())))?;
        let sha_a = sha256(&bytes_a);
        let sha_b = sha256(&bytes_b);
        if sha_a == sha_b {
            identical_files.push(rel.clone());
            continue;
        }
        differing_files.push(rel.clone());
        if has_ext_ascii_ignore_case(rel, "json") {
            match (
                serde_json::from_slice::<Value>(&bytes_a),
                serde_json::from_slice::<Value>(&bytes_b),
            ) {
                (Ok(obj_a), Ok(obj_b)) => {
                    json_diffs.insert(rel.clone(), diff_json(&obj_a, &obj_b, "$"));
                }
                (Err(err), _) | (_, Err(err)) => {
                    invalid_json_diffs.insert(rel.clone(), err.to_string());
                }
            }
        } else if has_ext_ascii_ignore_case(rel, "png")
            && let (Ok(img_a), Ok(img_b)) = (image_sha256(&bytes_a), image_sha256(&bytes_b))
            && img_a == img_b
        {
            non_json_diffs.insert(
                rel.clone(),
                "encoding differs, same image (image_sha256 equal)".to_owned(),
            );
        } else {
            non_json_diffs.insert(
                rel.clone(),
                format!(
                    "binary/content differs (SHA-256: {}... -> {}...)",
                    &sha_a[..8],
                    &sha_b[..8]
                ),
            );
        }
    }

    Ok(PackDiffResult {
        pack_a: pack_a.to_path_buf(),
        pack_b: pack_b.to_path_buf(),
        only_in_a,
        only_in_b,
        identical_files,
        differing_files,
        json_diffs,
        non_json_diffs,
        invalid_json_diffs,
    })
}

/// Format the human-readable pack diff report and summary footer.
pub fn format_report(result: &PackDiffResult, quiet: bool, max_diffs: usize) -> String {
    let mut out = String::new();
    if !quiet {
        if !result.only_in_a.is_empty() {
            let _ = writeln!(out, "Files only in pack A ({}):", result.pack_a.display());
            for rel in &result.only_in_a {
                let _ = writeln!(out, "  {rel}");
            }
            out.push('\n');
        }
        if !result.only_in_b.is_empty() {
            let _ = writeln!(out, "Files only in pack B ({}):", result.pack_b.display());
            for rel in &result.only_in_b {
                let _ = writeln!(out, "  {rel}");
            }
            out.push('\n');
        }
        if !result.differing_files.is_empty() {
            out.push_str("Differing shared files:\n");
            for rel in &result.differing_files {
                if let Some(diffs) = result.json_diffs.get(rel) {
                    if diffs.is_empty() {
                        let _ = writeln!(
                            out,
                            "{rel}: formatting/whitespace differs (structural JSON is identical)"
                        );
                    } else {
                        for d in diffs.iter().take(max_diffs) {
                            let _ = writeln!(out, "{rel}: {d}");
                        }
                        if let Some(remaining) = diffs.len().checked_sub(max_diffs)
                            && remaining > 0
                        {
                            let plural = if remaining == 1 {
                                "difference"
                            } else {
                                "differences"
                            };
                            let _ = writeln!(out, "{rel}: ... and {remaining} more {plural}");
                        }
                    }
                } else if let Some(err) = result.invalid_json_diffs.get(rel) {
                    let _ = writeln!(out, "{rel}: JSON decode error: {err}");
                } else if let Some(msg) = result.non_json_diffs.get(rel) {
                    let _ = writeln!(out, "{rel}: {msg}");
                } else {
                    let _ = writeln!(out, "{rel}: content differs");
                }
            }
            out.push('\n');
        }
    }

    out.push_str("============================================================\n");
    out.push_str("Pack Diff Summary:\n");
    let _ = writeln!(out, "  Compared:       {}", result.compared_count());
    let _ = writeln!(out, "  Identical:      {}", result.identical_count());
    let _ = writeln!(out, "  Differing:      {}", result.differing_count());
    let _ = writeln!(out, "  Only in A:      {}", result.only_in_a_count());
    let _ = writeln!(out, "  Only in B:      {}", result.only_in_b_count());
    out.push_str("============================================================\n");
    out
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use flate2::Compression;
    use flate2::write::ZlibEncoder;
    use serde_json::json;

    use super::*;
    use crate::png::encode_indexed;

    fn png_with_compression(pixels: &[u8], palette: &[[u8; 3]], level: Compression) -> Vec<u8> {
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut ihdr = [0u8; 13];
        ihdr[..4].copy_from_slice(&4u32.to_be_bytes());
        ihdr[4..8].copy_from_slice(&4u32.to_be_bytes());
        ihdr[8..].copy_from_slice(&[8, 3, 0, 0, 0]);
        let append_chunk = |buf: &mut Vec<u8>, kind: &[u8; 4], payload: &[u8]| {
            let len = u32::try_from(payload.len()).expect("chunk length");
            buf.extend_from_slice(&len.to_be_bytes());
            buf.extend_from_slice(kind);
            buf.extend_from_slice(payload);
            let mut crc = flate2::Crc::new();
            crc.update(kind);
            crc.update(payload);
            buf.extend_from_slice(&crc.sum().to_be_bytes());
        };
        append_chunk(&mut out, b"IHDR", &ihdr);
        let plte: Vec<u8> = palette.iter().flat_map(|c| *c).collect();
        append_chunk(&mut out, b"PLTE", &plte);
        let mut enc = ZlibEncoder::new(Vec::new(), level);
        let (rows, tail) = pixels.as_chunks::<4>();
        assert!(tail.is_empty());
        for row in rows {
            enc.write_all(&[0]).expect("write filter");
            enc.write_all(row).expect("write row");
        }
        let idat = enc.finish().expect("finish zlib");
        append_chunk(&mut out, b"IDAT", &idat);
        append_chunk(&mut out, b"IEND", &[]);
        out
    }

    #[test]
    fn json_leaf_diffs_cover_nested_arrays_missing_keys_and_types() {
        let d1 = json!({"a": 1, "b": {"c": 2, "d": [10, 20]}});
        let d2 = json!({"a": 1, "b": {"c": 3, "d": [10, 20, 30]}});
        let diffs = diff_json(&d1, &d2, "$");
        assert!(diffs.contains(&"$.b.c: 2 -> 3".to_owned()), "{diffs:?}");
        assert!(
            diffs.contains(&"$.b.d.length: 2 -> 3".to_owned()),
            "{diffs:?}"
        );

        let a1 = json!({"npcs": [{"id": 0}, {"id": 1}, {"id": 2}, {"interactable": true}]});
        let a2 = json!({"npcs": [{"id": 0}, {"id": 1}, {"id": 2}, {"interactable": false}]});
        assert_eq!(
            diff_json(&a1, &a2, "$"),
            vec!["$.npcs[3].interactable: true -> false"]
        );

        let k1 = json!({"x": 1, "del": "foo"});
        let k2 = json!({"x": 1, "add": "bar"});
        let dk = diff_json(&k1, &k2, "$");
        assert!(dk.contains(&"$.add: <missing> -> \"bar\"".to_owned()));
        assert!(dk.contains(&"$.del: \"foo\" -> <missing>".to_owned()));

        let t1 = json!({"flag": true});
        let t2 = json!({"flag": 1});
        assert_eq!(diff_json(&t1, &t2, "$"), vec!["$.flag: true -> 1"]);
    }

    #[test]
    fn compare_packs_and_report_handle_identical_diff_json_png_and_truncation() {
        let tmp = psiv_testkit::scratch_dir("psiv-diff-packs");
        let pa = tmp.join("pack_a");
        let pb = tmp.join("pack_b");
        fs::create_dir_all(pa.join("maps")).expect("mkdir a");
        fs::create_dir_all(pb.join("maps")).expect("mkdir b");

        fs::write(pa.join("manifest.json"), r#"{"version": 1}"#).expect("write");
        fs::write(pb.join("manifest.json"), r#"{"version": 1}"#).expect("write");

        let many_a: serde_json::Map<String, Value> =
            (0..25).map(|i| (format!("k{i:02}"), json!(i))).collect();
        let many_b: serde_json::Map<String, Value> = (0..25)
            .map(|i| (format!("k{i:02}"), json!(i + 1)))
            .collect();
        fs::write(
            pa.join("maps/013.json"),
            serde_json::to_vec(&Value::Object(many_a)).expect("json"),
        )
        .expect("write");
        fs::write(
            pb.join("maps/013.json"),
            serde_json::to_vec(&Value::Object(many_b)).expect("json"),
        )
        .expect("write");
        fs::write(pa.join("fmt.json"), r#"{"x":1,"y":2}"#).expect("write");
        fs::write(pb.join("fmt.json"), "{\n  \"x\": 1,\n  \"y\": 2\n}\n").expect("write");
        fs::write(pa.join("bad.json"), b"{bad").expect("write");
        fs::write(pb.join("bad.json"), b"{still bad").expect("write");

        let palette = [[0, 0, 0], [255, 0, 0]];
        let pixels_a = [0, 1, 0, 1, 1, 0, 1, 0, 0, 1, 0, 1, 1, 0, 1, 0];
        let pixels_b = [0, 0, 0, 1, 1, 0, 1, 0, 0, 1, 0, 1, 1, 0, 1, 0];
        fs::write(
            pa.join("same.png"),
            png_with_compression(&pixels_a, &palette, Compression::fast()),
        )
        .expect("write png a");
        fs::write(
            pb.join("same.png"),
            png_with_compression(&pixels_a, &palette, Compression::best()),
        )
        .expect("write png b");
        fs::write(
            pa.join("changed.png"),
            encode_indexed(4, 4, &pixels_a, &palette, &[]).expect("png"),
        )
        .expect("write png");
        fs::write(
            pb.join("changed.png"),
            encode_indexed(4, 4, &pixels_b, &palette, &[]).expect("png"),
        )
        .expect("write png");
        fs::write(pa.join("only_a.bin"), b"abc").expect("write");
        fs::write(pb.join("only_b.bin"), b"xyz").expect("write");

        let same_res = compare_packs(&pa, &pa).expect("same pack");
        assert!(!same_res.has_differences());
        assert_eq!(same_res.identical_count(), 7);

        let diff_res = compare_packs(&pa, &pb).expect("diff pack");
        assert!(diff_res.has_differences());
        assert_eq!(diff_res.only_in_a, vec!["only_a.bin"]);
        assert_eq!(diff_res.only_in_b, vec!["only_b.bin"]);
        assert_eq!(diff_res.identical_count(), 1);
        assert_eq!(diff_res.differing_count(), 5);

        let report = format_report(&diff_res, false, 20);
        assert!(report.contains("maps/013.json: $.k00: 0 -> 1"));
        assert!(report.contains("maps/013.json: ... and 5 more differences"));
        assert!(report.contains("fmt.json: formatting/whitespace differs"));
        assert!(report.contains("bad.json: JSON decode error:"));
        assert!(report.contains("same.png: encoding differs, same image (image_sha256 equal)"));
        assert!(report.contains("changed.png: binary/content differs"));

        let quiet_report = format_report(&diff_res, true, 20);
        assert!(!quiet_report.contains("maps/013.json"));
        assert!(quiet_report.contains("Compared:       6"));
        assert!(quiet_report.contains("Differing:      5"));

        assert!(compare_packs(&tmp.join("missing"), &pb).is_err());
    }
}
