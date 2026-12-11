//! E8: the generated Draft 2020-12 patch schemas and the runtime parser
//! agree, checked with the independent `jsonschema` validator on generated
//! valid patches and on single mutations of them.

mod common;

use common::*;
use kit_patch_spike::compose::{DocWire, diff_doc, doc_patch_to_wire, parse_doc_patch};
use kit_patch_spike::error::{ErrorClass, ErrorKind};
use kit_patch_spike::generate::Rng;
use kit_patch_spike::num::NumberPolicy;
use kit_patch_spike::schema::{patch_schema, value_schema};
use kit_patch_spike::ty::{DocSpec, PackSpec};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// Each patch file with the single-file wire it parses as. Merged
/// directories are schema-checked one file at a time.
fn files(wire: &DocWire) -> Vec<(Value, DocWire)> {
    match wire {
        DocWire::File(v) => vec![(v.clone(), wire.clone())],
        DocWire::Dir(fs) => fs.values().map(|v| (v.clone(), single(wire, v))).collect(),
    }
}

fn single(like: &DocWire, v: &Value) -> DocWire {
    match like {
        DocWire::File(_) => DocWire::File(v.clone()),
        DocWire::Dir(_) => DocWire::Dir(BTreeMap::from([("p.json".to_owned(), v.clone())])),
    }
}

#[derive(Default, Debug)]
struct Tally {
    valid: usize,
    invalid: usize,
    gaps: BTreeMap<String, usize>,
}

fn compare(
    doc: &DocSpec,
    validator: &jsonschema::Validator,
    caps: &BTreeSet<String>,
    json: &Value,
    wire: &DocWire,
    tally: &mut Tally,
) {
    let runtime = parse_doc_patch(doc, wire, caps).map_err(|e| e.kind);
    let schema_ok = validator.is_valid(json);
    match (&runtime, schema_ok) {
        (Ok(_), true) => tally.valid += 1,
        (Err(_), false) => tally.invalid += 1,
        (Err(kind), true) => {
            assert_eq!(
                kind.class(),
                ErrorClass::ShapeGap,
                "schema accepts, runtime rejects with a non-gap error {kind:?}:\n{json}"
            );
            *tally.gaps.entry(gap_name(kind)).or_default() += 1;
        }
        (Ok(_), false) => {
            let err = validator.iter_errors(json).next().map(|e| e.to_string());
            panic!("runtime accepts, schema rejects ({err:?}):\n{json}");
        }
    }
}

fn gap_name(kind: &ErrorKind) -> String {
    let s = format!("{kind:?}");
    s.split(['(', ' ', '{'])
        .next()
        .unwrap_or_default()
        .to_owned()
}

fn run_equivalence(numbers: NumberPolicy, seeds: u64) -> (Tally, Tally) {
    let spec: PackSpec = spec(numbers);
    let mut valid_tally = Tally::default();
    let mut mutant_tally = Tally::default();
    let cap_sets = [caps(false), caps(true)];
    let validators: Vec<BTreeMap<&String, jsonschema::Validator>> = cap_sets
        .iter()
        .map(|c| {
            spec.docs
                .iter()
                .map(|(name, doc)| {
                    let schema = patch_schema(doc, c);
                    jsonschema::meta::validate(&schema)
                        .expect("generated schema is valid Draft 2020-12");
                    (
                        name,
                        jsonschema::draft202012::new(&schema).expect("schema compiles"),
                    )
                })
                .collect()
        })
        .collect();
    for seed in 0..seeds {
        let gen_caps = &cap_sets[usize::from(seed % 2 == 1)];
        let mut g = seeded(seed, numbers, gen_caps);
        let base = gen_pack(&spec, &mut g);
        let x = mutate_pack(&spec, &base, &mut g);
        let mut rng = Rng::new(seed.wrapping_mul(31));
        for (name, doc) in &spec.docs {
            let Some(p) = diff_doc(doc, &base.docs[name], &x.docs[name], gen_caps).expect("diff")
            else {
                continue;
            };
            let wire = doc_patch_to_wire(doc, &p);
            for (json, one) in files(&wire) {
                for (c, v) in cap_sets.iter().zip(&validators) {
                    // A mod holding at least the generator's capabilities
                    // must accept the patch; one holding fewer is a
                    // capability-gating cross-check under the same rule.
                    let tally = if gen_caps.is_subset(c) {
                        &mut valid_tally
                    } else {
                        &mut mutant_tally
                    };
                    compare(doc, &v[name], c, &json, &one, tally);
                }
                for _ in 0..6 {
                    let mut m = json.clone();
                    mutate_json(&mut m, &mut rng, 0);
                    let mw = single(&one, &m);
                    for (c, v) in cap_sets.iter().zip(&validators) {
                        compare(doc, &v[name], c, &m, &mw, &mut mutant_tally);
                    }
                }
            }
        }
    }
    (valid_tally, mutant_tally)
}

#[test]
fn runtime_parser_and_json_schema_agree() {
    for numbers in [NumberPolicy::IntegerStrict, lenient()] {
        let (valid, mutants) = run_equivalence(numbers, 600);
        println!("{numbers:?}: generated {valid:?}");
        println!("{numbers:?}: mutants {mutants:?}");
        assert!(valid.valid > 1000 && valid.invalid == 0, "{valid:?}");
        assert!(
            mutants.valid > 1000 && mutants.invalid > 5000,
            "{mutants:?}"
        );
        if numbers == NumberPolicy::IntegerStrict {
            assert!(
                mutants.gaps.get("IntegralFloat").copied().unwrap_or(0) > 0,
                "strict integral-float gap observed"
            );
        } else {
            assert!(
                !mutants.gaps.contains_key("IntegralFloat"),
                "lenient policy has no integral-float gap"
            );
        }
    }
}

#[test]
fn base_documents_validate_against_their_value_schemas() {
    for numbers in [NumberPolicy::IntegerStrict, lenient()] {
        let spec = spec(numbers);
        let validators: BTreeMap<&String, jsonschema::Validator> = spec
            .docs
            .iter()
            .map(|(n, d)| {
                (
                    n,
                    jsonschema::draft202012::new(&value_schema(d)).expect("compiles"),
                )
            })
            .collect();
        for seed in 0..300 {
            let c = caps(false);
            let pack = gen_pack(&spec, &mut seeded(seed, numbers, &c));
            for (name, w) in wire(&spec, &pack) {
                let values = match w {
                    DocWire::File(v) => vec![v],
                    DocWire::Dir(fs) => fs.into_values().collect(),
                };
                for v in values {
                    assert!(validators[&name].is_valid(&v), "{name}: {v}");
                }
            }
        }
    }
}

/// The documented number probes, verdict by verdict.
#[test]
fn number_probes() {
    let mut rows = Vec::new();
    for numbers in [NumberPolicy::IntegerStrict, lenient()] {
        let spec = spec(numbers);
        let doc = &spec.docs["monsters"];
        let none = BTreeSet::new();
        let validator = jsonschema::draft202012::new(&patch_schema(doc, &none)).expect("compiles");
        for (field, text) in [
            ("atk", "10"),
            ("atk", "10.0"),
            ("atk", "1e2"),
            ("atk", "-0"),
            ("atk", "-0.0"),
            ("atk", "0.5"),
            ("atk", "1000"),
            ("atk", "9007199254740993"),
            ("atk", "18446744073709551615"),
            ("atk", "\"10\""),
            ("atk", "null"),
            ("rating", "9"),
            ("rating", "9.0"),
            ("rating", "10"),
            ("rating", "null"),
        ] {
            let target: Value = serde_json::from_str(text).expect("probe");
            let v = if field == "atk" {
                json!({ "monsters": { "slime": { "stats": { "atk": target } } } })
            } else {
                json!({ "monsters": { "slime": { "rating": target } } })
            };
            let runtime =
                parse_doc_patch(doc, &DocWire::File(v.clone()), &none).map_err(|e| e.kind);
            let schema = validator.is_valid(&v);
            rows.push(format!(
                "{numbers:?} {field}={text}: runtime={:?} schema={schema}",
                runtime.as_ref().map(|_| "ok")
            ));
            // serde_json reads `-0` as the float -0.0, so the strict policy
            // cannot tell it from `-0.0` and rejects both.
            let expect_gap = numbers == NumberPolicy::IntegerStrict
                && matches!(text, "10.0" | "1e2" | "-0" | "-0.0" | "9.0");
            if expect_gap {
                assert_eq!(runtime, Err(ErrorKind::IntegralFloat), "{text}");
                assert!(
                    schema,
                    "{text}: JSON Schema `integer` accepts integral floats"
                );
            } else {
                assert_eq!(runtime.is_ok(), schema, "{numbers:?} {field}={text}");
            }
        }
    }
    println!("{}", rows.join("\n"));
}

/// Every `ShapeGap` kind, provoked directly: the generated schema accepts
/// the input and the runtime rejects it with exactly that kind.
#[test]
fn every_gap_kind_is_a_real_gap() {
    use kit_patch_spike::compose::decode_doc;
    let spec = spec(NumberPolicy::IntegerStrict);
    let none = BTreeSet::new();
    let slime = |body: Value| json!({ "monsters": { "slime": body } });
    let row = json!({"name": "X", "price": 1});
    let patches = [
        (
            "monsters",
            slime(json!({"stats": {"atk": 1.0}})),
            ErrorKind::IntegralFloat,
        ),
        (
            "items",
            json!({"$replace": [{"id": 1, "name": "A", "price": 1}, {"id": 1, "name": "B", "price": 2}]}),
            ErrorKind::DuplicateKey,
        ),
        (
            "monsters",
            slime(json!({"phases": {"$replace": [{"index": 1, "hp_pct": 5}]}})),
            ErrorKind::DenseKeyMismatch,
        ),
        (
            "monsters",
            slime(json!({"tags": {"$add": ["x"], "$remove": ["x"]}})),
            ErrorKind::AddRemoveOverlap,
        ),
        (
            "monsters",
            slime(json!({"arena": {"cells": [[0, 0, 1], [0, 0, 2]]}})),
            ErrorKind::DuplicateCell,
        ),
        (
            "items",
            json!({"7": {"price": 1}, "$delete": [7]}),
            ErrorKind::EditAndDelete,
        ),
        (
            "items",
            json!({"7": {"price": 1}, "$add": {"7": row}}),
            ErrorKind::EditAndAdd,
        ),
        (
            "items",
            json!({"$add": {"7": row}, "$delete": [7]}),
            ErrorKind::AddAndDelete,
        ),
    ];
    for (name, patch, kind) in patches {
        let doc = &spec.docs[name];
        let validator = jsonschema::draft202012::new(&patch_schema(doc, &none)).expect("compiles");
        assert!(
            validator.is_valid(&patch),
            "schema accepts {kind:?}: {patch}"
        );
        let err = parse_doc_patch(doc, &DocWire::File(patch), &none).unwrap_err();
        assert_eq!(err.kind, kind);
        assert_eq!(kind.class(), ErrorClass::ShapeGap);
    }
    // Cross-file duplicates exist only in base data: each file validates.
    let doc = &spec.docs["dialogue"];
    let line = json!({"speaker": "a", "lines": ["b"]});
    let files = BTreeMap::from([
        ("a.json".to_owned(), json!({ "hi": line })),
        ("b.json".to_owned(), json!({ "hi": line })),
    ]);
    let validator = jsonschema::draft202012::new(&value_schema(doc)).expect("compiles");
    assert!(files.values().all(|f| validator.is_valid(f)));
    let err = decode_doc(doc, &DocWire::Dir(files)).unwrap_err();
    assert!(
        matches!(err.kind, ErrorKind::DuplicateKeyAcrossFiles(_)),
        "{err:?}"
    );
    assert_eq!(err.kind.class(), ErrorClass::ShapeGap);
}
