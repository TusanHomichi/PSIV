//! E1 differential checks on local packs. Each input is optional: an absent
//! path is skipped, a present one must hold JSON. Nothing here is committed
//! or printed but counts: no keys, strings or file names from the packs,
//! and failures name only an error kind and a document index.
//!
//! Every document's spec is inferred from the document itself (a real game
//! declares its spec; inference only lets this crate read packs whose game
//! types it does not link). Per document:
//! - the inferred spec validates and the document decodes;
//! - decode → encode reproduces the wire form, or normalizes it once;
//! - the base validates against its generated value schema;
//! - seeded mutations obey `apply(base, diff(base, x)) == x` through the
//!   wire form, and every diff patch validates against the patch schema.
//!
//! Pendulum data tables are also run through Pendulum's own merge rule
//! (whole-record replacement, `{"_delete": true}` tombstones that ignore
//! missing keys) and compared with the kit's translation.

mod common;

use kit_patch_spike::compose::{
    ComposeError, DocWire, ModInput, Pack, Provenance, compose, decode_doc, diff_doc,
    doc_patch_to_wire, encode_doc,
};
use kit_patch_spike::error::ErrorKind;
use kit_patch_spike::generate::{Gen, Rng};
use kit_patch_spike::infer::{infer, infer_map_table, policy_for};
use kit_patch_spike::schema::{patch_schema, value_schema};
use kit_patch_spike::ty::{DocSpec, Layout, PackSpec, Ty, validate_spec};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

const SEEDS: u64 = 8;
const MISSING_KEY: &str = "zz_kit_missing_key";

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// Every JSON file is its own document.
    Files,
    /// A Pendulum-style pack: `data/*.json` map tables, `data/dialogue/` a
    /// merged directory, everything else plain documents.
    Pendulum,
}

/// Name, pack root, subdirectory read (empty for all), layout rules.
const CORPORA: &[(&str, &str, &str, Kind)] = &[
    (
        "psiv-sandbox",
        "/data/dev/src/PSIV/packs/sandbox",
        "",
        Kind::Files,
    ),
    (
        "psiv-runtime-pack",
        "/data/dev/src/PSIV/runtime-pack",
        "",
        Kind::Files,
    ),
    (
        "pendulum-sandbox",
        "/data/dev/src/pendulum/packs/sandbox",
        "",
        Kind::Pendulum,
    ),
    (
        "pendulum-base-data",
        "/data/dev/src/pendulum/packs/base",
        "data",
        Kind::Pendulum,
    ),
];

/// JSON files under `root`, following symlinks, in path order.
fn json_files(root: &Path, depth: u32, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
    paths.sort();
    for p in paths {
        let Ok(meta) = fs::metadata(&p) else { continue };
        if meta.is_dir() && depth < 16 {
            json_files(&p, depth + 1, out);
        } else if meta.is_file() && p.extension().is_some_and(|e| e == "json") {
            out.push(p);
        }
    }
}

fn read(p: &Path) -> Value {
    serde_json::from_slice(&fs::read(p).expect("readable")).expect("pack files are JSON")
}

/// Inferred documents of one corpus, by synthetic name.
fn documents(root: &Path, kind: Kind, files: &[PathBuf]) -> Vec<(DocSpec, DocWire)> {
    let mut docs = Vec::new();
    let mut dialogue = BTreeMap::new();
    for (i, path) in files.iter().enumerate() {
        let v = read(path);
        let rel = path.strip_prefix(root).unwrap_or(path);
        let parent = rel.parent().map(Path::to_path_buf).unwrap_or_default();
        if kind == Kind::Pendulum && parent == Path::new("data/dialogue") {
            dialogue.insert(format!("f{i}.json"), v);
            continue;
        }
        let numbers = policy_for(&[&v]);
        let root_ty = if kind == Kind::Pendulum && parent == Path::new("data") && v.is_object() {
            infer_map_table(&[&v], numbers)
        } else {
            infer(&[&v], numbers)
        };
        docs.push((
            DocSpec {
                root: root_ty,
                numbers,
                layout: Layout::File,
            },
            DocWire::File(v),
        ));
    }
    if !dialogue.is_empty() {
        let values: Vec<&Value> = dialogue.values().collect();
        let numbers = policy_for(&values);
        let root_ty = infer_map_table(&values, numbers);
        docs.push((
            DocSpec {
                root: root_ty,
                numbers,
                layout: Layout::Dir,
            },
            DocWire::Dir(dialogue),
        ));
    }
    docs
}

fn files_of(w: &DocWire) -> Vec<&Value> {
    match w {
        DocWire::File(v) => vec![v],
        DocWire::Dir(fs) => fs.values().collect(),
    }
}

fn kind_name(kind: &ErrorKind) -> String {
    format!("{kind:?}")
        .split(['(', ' ', '{'])
        .next()
        .unwrap_or_default()
        .to_owned()
}

fn one_doc_spec(doc: &DocSpec) -> PackSpec {
    PackSpec {
        docs: BTreeMap::from([("d".to_owned(), doc.clone())]),
        budgets: Vec::new(),
    }
}

fn mod_of(wire: DocWire) -> ModInput {
    ModInput {
        id: "m".into(),
        depends: Vec::new(),
        requires: Vec::new(),
        patches: BTreeMap::from([("d".to_owned(), wire)]),
    }
}

#[derive(Default, Debug)]
struct Counts {
    documents: usize,
    dir_documents: usize,
    lenient_documents: usize,
    identical_roundtrip: usize,
    normalized_roundtrip: usize,
    mutations: usize,
    unchanged_mutations: usize,
    patch_files_schema_checked: usize,
}

#[derive(Default, Debug)]
struct PendulumCounts {
    tables: usize,
    agreeing_edits: usize,
    kit_patch_bytes: usize,
    pendulum_patch_bytes: usize,
    missing_key_deletes_ignored_by_pendulum: usize,
    missing_key_deletes_rejected_by_kit: usize,
}

/// Pendulum's merge rule for one `{id: record}` table.
fn pendulum_apply(base: &Map<String, Value>, patch: &Map<String, Value>) -> Map<String, Value> {
    let mut out = base.clone();
    for (k, v) in patch {
        if v == &json!({"_delete": true}) {
            out.remove(k);
        } else {
            out.insert(k.clone(), v.clone());
        }
    }
    out
}

/// The Pendulum patch for `base → x`: whole changed or added records, and
/// a tombstone per removed key.
fn pendulum_patch(base: &Map<String, Value>, x: &Map<String, Value>) -> Map<String, Value> {
    let mut p = Map::new();
    for (k, v) in x {
        if base.get(k) != Some(v) {
            p.insert(k.clone(), v.clone());
        }
    }
    for k in base.keys().filter(|k| !x.contains_key(*k)) {
        p.insert(k.clone(), json!({"_delete": true}));
    }
    p
}

fn pendulum_compare(
    doc: &DocSpec,
    node: &kit_patch_spike::node::Node,
    x: &kit_patch_spike::node::Node,
    pc: &mut PendulumCounts,
) {
    let (DocWire::File(Value::Object(b)), DocWire::File(Value::Object(e))) =
        (encode_doc(doc, node), encode_doc(doc, x))
    else {
        return;
    };
    let pp = pendulum_patch(&b, &e);
    assert!(
        pendulum_apply(&b, &pp) == e,
        "pendulum model reproduces the edit"
    );
    let empty = BTreeSet::new();
    let Some(kp) =
        diff_doc(doc, node, x, &empty).unwrap_or_else(|e| panic!("diff: {}", kind_name(&e.kind)))
    else {
        return;
    };
    let DocWire::File(kw) = doc_patch_to_wire(doc, &kp) else {
        return;
    };
    pc.agreeing_edits += 1;
    pc.kit_patch_bytes += kw.to_string().len();
    pc.pendulum_patch_bytes += Value::Object(pp.clone()).to_string().len();
    // A tombstone for a key that does not exist (a typo): Pendulum drops it
    // silently; the kit's `$delete` fails closed.
    let mut typo = pp;
    typo.insert(MISSING_KEY.into(), json!({"_delete": true}));
    assert!(
        pendulum_apply(&b, &typo) == e,
        "pendulum ignores the missing-key tombstone"
    );
    pc.missing_key_deletes_ignored_by_pendulum += 1;
    let spec = one_doc_spec(doc);
    let base = Pack {
        docs: BTreeMap::from([("d".to_owned(), node.clone())]),
    };
    let kit_typo = mod_of(DocWire::File(json!({ "$delete": [MISSING_KEY] })));
    match compose(&spec, &base, &[kit_typo], &empty, Provenance::Off) {
        Err(ComposeError::Patch { error, .. }) if error.kind == ErrorKind::UnknownDeleteKey => {
            pc.missing_key_deletes_rejected_by_kit += 1;
        }
        other => panic!(
            "kit must reject a missing-key delete (composed: {})",
            other.is_ok()
        ),
    }
}

#[test]
fn local_packs_round_trip_and_obey_the_laws() {
    let (mut ran, mut skipped) = (0, 0);
    let empty = BTreeSet::new();
    for &(name, root, sub, kind) in CORPORA {
        let root = Path::new(root);
        if !root.join(sub).exists() {
            println!("{name}: skipped (absent)");
            skipped += 1;
            continue;
        }
        let mut files = Vec::new();
        json_files(&root.join(sub), 0, &mut files);
        assert!(
            !files.is_empty(),
            "{name}: path exists but holds no JSON files"
        );
        ran += 1;
        let mut c = Counts::default();
        let mut pc = PendulumCounts::default();
        let mut problems: BTreeMap<String, usize> = BTreeMap::new();
        for (ix, (doc, wire)) in documents(root, kind, &files).into_iter().enumerate() {
            c.documents += 1;
            c.dir_documents += usize::from(doc.layout == Layout::Dir);
            c.lenient_documents += usize::from(doc.numbers.allows_floats());
            let spec = one_doc_spec(&doc);
            if let Err(e) = validate_spec(&spec) {
                *problems
                    .entry(format!(
                        "spec:{}",
                        format!("{:?}", e.problem)
                            .split(['(', ' ', '{'])
                            .next()
                            .unwrap_or_default()
                    ))
                    .or_default() += 1;
                continue;
            }
            let node = match decode_doc(&doc, &wire) {
                Ok(n) => n,
                Err(e) => {
                    *problems
                        .entry(format!("decode:{}", kind_name(&e.kind)))
                        .or_default() += 1;
                    continue;
                }
            };
            let enc = encode_doc(&doc, &node);
            if enc == wire {
                c.identical_roundtrip += 1;
            } else {
                c.normalized_roundtrip += 1;
                assert!(
                    decode_doc(&doc, &enc).ok().as_ref() == Some(&node),
                    "{name}: normalization is stable (doc #{ix})"
                );
            }
            let values =
                jsonschema::draft202012::new(&value_schema(&doc)).expect("value schema compiles");
            assert!(
                files_of(&wire).into_iter().all(|v| values.is_valid(v)),
                "{name}: base validates against its value schema (doc #{ix})"
            );
            let patches = jsonschema::draft202012::new(&patch_schema(&doc, &empty))
                .expect("patch schema compiles");
            let base = Pack {
                docs: BTreeMap::from([("d".to_owned(), node.clone())]),
            };
            let pendulum_table = kind == Kind::Pendulum
                && doc.layout == Layout::File
                && matches!(doc.root, Ty::Table(_));
            pc.tables += usize::from(pendulum_table);
            for seed in 0..SEEDS {
                let mut g = Gen {
                    rng: Rng::new(seed.wrapping_mul(0x9e37_79b9) ^ ix as u64),
                    numbers: doc.numbers,
                    caps: &empty,
                };
                let x = g.mutate(&doc.root, &node);
                c.mutations += 1;
                let diffed = diff_doc(&doc, &node, &x, &empty).unwrap_or_else(|e| {
                    panic!(
                        "{name}: spec-legal mutation diffs (doc #{ix}): {}",
                        kind_name(&e.kind)
                    )
                });
                let Some(p) = diffed else {
                    c.unchanged_mutations += 1;
                    continue;
                };
                let w = doc_patch_to_wire(&doc, &p);
                for f in files_of(&w) {
                    assert!(
                        patches.is_valid(f),
                        "{name}: diff patch validates against the patch schema (doc #{ix})"
                    );
                    c.patch_files_schema_checked += 1;
                }
                let composed = compose(&spec, &base, &[mod_of(w)], &empty, Provenance::Off)
                    .unwrap_or_else(|e| {
                        panic!(
                            "{name}: diff applies (doc #{ix}): {}",
                            match e {
                                ComposeError::Patch { error, .. } => kind_name(&error.kind),
                                _ => "compose".into(),
                            }
                        )
                    });
                assert!(
                    composed.pack.docs["d"] == x,
                    "{name}: apply(base, diff(base, x)) == x (doc #{ix}, seed {seed})"
                );
                if pendulum_table {
                    pendulum_compare(&doc, &node, &x, &mut pc);
                }
            }
        }
        println!(
            "{name}: {} files, {c:?}, problems {problems:?}",
            files.len()
        );
        if kind == Kind::Pendulum {
            println!("{name}: {pc:?}");
        }
        assert!(
            problems.is_empty(),
            "{name}: inference or decode problems {problems:?}"
        );
        assert!(
            c.mutations > c.unchanged_mutations,
            "{name}: mutations change something"
        );
    }
    println!("differential corpora: {ran} ran, {skipped} skipped");
}

/// Fenced `json` blocks of a Markdown document, in order.
fn json_blocks(markdown: &str) -> Vec<Value> {
    use pulldown_cmark::{CodeBlockKind, Event, Parser, Tag, TagEnd};
    let mut out = Vec::new();
    let mut current: Option<String> = None;
    for event in Parser::new(markdown) {
        match event {
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(lang))) if &*lang == "json" => {
                current = Some(String::new())
            }
            Event::Text(t) => {
                if let Some(c) = current.as_mut() {
                    c.push_str(&t);
                }
            }
            Event::End(TagEnd::CodeBlock) => {
                if let Some(c) = current.take() {
                    out.push(serde_json::from_str(&c).expect("guide examples are JSON"));
                }
            }
            _ => {}
        }
    }
    out
}

/// Rewrites PSIV's array-form `$add` (records carrying their key fields)
/// into the kit's object form, guided by the type; everything else is
/// already kit syntax or is left for the parser to reject.
fn psiv_to_kit(ty: &Ty, v: &Value, numbers: kit_patch_spike::num::NumberPolicy) -> Value {
    use kit_patch_spike::ty::{Encoding, StructTy};
    let fields = |st: &StructTy, o: &Map<String, Value>| -> Value {
        o.iter()
            .map(|(k, child)| {
                let next = st
                    .fields
                    .get(k)
                    .map_or_else(|| child.clone(), |f| psiv_to_kit(&f.ty, child, numbers));
                (k.clone(), next)
            })
            .collect::<Map<_, _>>()
            .into()
    };
    match (ty, v) {
        (Ty::Nullable(inner), _) => psiv_to_kit(inner, v, numbers),
        (Ty::Struct(st), Value::Object(o)) => fields(st, o),
        (Ty::Union(u), Value::Object(o)) => match o
            .get(&u.tag)
            .and_then(Value::as_str)
            .and_then(|t| u.variants.get(t))
        {
            Some(st) => fields(st, o),
            None => v.clone(),
        },
        (Ty::Table(t), Value::Object(o)) => {
            let mut out = Map::new();
            for (k, child) in o {
                let next = match (k.as_str(), child, &t.encoding) {
                    ("$add", Value::Array(records), Encoding::KeyedArray { key_fields, .. })
                        if !key_fields.is_empty() =>
                    {
                        let mut added = Map::new();
                        for r in records {
                            let Some(obj) = r.as_object() else {
                                return v.clone();
                            };
                            let parts: Vec<Value> = key_fields
                                .iter()
                                .map(|f| obj.get(f).cloned().unwrap_or(Value::Null))
                                .collect();
                            let key_value = if parts.len() == 1 {
                                parts[0].clone()
                            } else {
                                Value::Array(parts)
                            };
                            let Ok(key) = t.key.parse_value(&key_value, numbers) else {
                                return v.clone();
                            };
                            let row: Map<String, Value> = obj
                                .iter()
                                .filter(|(f, _)| !key_fields.contains(f))
                                .map(|(f, x)| (f.clone(), x.clone()))
                                .collect();
                            added.insert(key.name(), Value::Object(row));
                        }
                        Value::Object(added)
                    }
                    (name, _, _) if !name.starts_with('$') => match t
                        .key
                        .parse_name(name)
                        .ok()
                        .and_then(|key| t.row_ty(&key).cloned())
                    {
                        Some(row_ty) => psiv_to_kit(&row_ty, child, numbers),
                        None => child.clone(),
                    },
                    _ => child.clone(),
                };
                out.insert(k.clone(), next);
            }
            Value::Object(out)
        }
        _ => v.clone(),
    }
}

/// The PSIV modding guide's example patches, translated to kit syntax, tried
/// against every runtime-pack document. Reports per-example counts of
/// documents the patch parses for and applies to.
#[test]
fn psiv_guide_examples_against_the_runtime_pack() {
    let guide = Path::new("/data/dev/src/PSIV/docs/MODDING.md");
    let pack = Path::new("/data/dev/src/PSIV/runtime-pack");
    if !guide.exists() || !pack.exists() {
        println!("psiv guide examples: skipped (absent)");
        return;
    }
    let examples = json_blocks(&fs::read_to_string(guide).expect("readable guide"));
    assert!(!examples.is_empty(), "the guide holds JSON examples");
    let mut files = Vec::new();
    json_files(pack, 0, &mut files);
    let docs = documents(pack, Kind::Files, &files);
    let empty = BTreeSet::new();
    let mut applied_somewhere = 0;
    for (i, example) in examples.iter().enumerate() {
        let (mut parsed, mut applied, mut rewritten) = (0, 0, 0);
        for (doc, wire) in &docs {
            let kit = psiv_to_kit(&doc.root, example, doc.numbers);
            rewritten += usize::from(&kit != example);
            let w = DocWire::File(kit);
            if kit_patch_spike::compose::parse_doc_patch(doc, &w, &empty).is_err() {
                continue;
            }
            parsed += 1;
            let node = decode_doc(doc, wire)
                .unwrap_or_else(|e| panic!("runtime-pack decodes: {}", kind_name(&e.kind)));
            let base = Pack {
                docs: BTreeMap::from([("d".to_owned(), node)]),
            };
            if compose(
                &one_doc_spec(doc),
                &base,
                &[mod_of(w)],
                &empty,
                Provenance::Off,
            )
            .is_ok()
            {
                applied += 1;
            }
        }
        applied_somewhere += usize::from(applied > 0);
        println!(
            "guide example {}: parses for {parsed} documents, applies to {applied}, rewritten for {rewritten}",
            i + 1
        );
    }
    println!(
        "guide examples applying to at least one document: {applied_somewhere} of {}",
        examples.len()
    );
}
