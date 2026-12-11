//! One table abstraction, three wire encodings: the same patch text gives the
//! same logical result whether the table is a keyed array, a map object, or
//! a merged directory.

mod common;

use common::*;
use kit_patch_spike::compose::{DocWire, ModInput, Provenance, compose, decode_doc, encode_doc};
use kit_patch_spike::diff::diff;
use kit_patch_spike::error::ErrorKind;
use kit_patch_spike::key::{Key, KeyTy};
use kit_patch_spike::node::Node;
use kit_patch_spike::patch::to_json;
use kit_patch_spike::ty::{DocSpec, Encoding, Layout, Order, PackSpec, Rows, TableTy, Ty};
use proptest::prelude::*;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

fn row() -> Ty {
    monster_row(lenient())
}

fn table_ty(encoding: Encoding) -> TableTy {
    TableTy {
        name: None,
        key: KeyTy::str(16),
        encoding,
        rows: Rows::Uniform(row()),
        add: true,
        delete: true,
    }
}

fn one_doc(encoding: Encoding, layout: Layout) -> PackSpec {
    let mut docs = BTreeMap::new();
    docs.insert(
        "t".to_owned(),
        DocSpec {
            root: Ty::Table(Box::new(table_ty(encoding))),
            numbers: lenient(),
            layout,
        },
    );
    PackSpec {
        docs,
        budgets: vec![],
    }
}

/// Writes the same logical rows in each encoding.
fn wires(rows: &BTreeMap<Key, Node>) -> [(PackSpec, DocWire); 3] {
    let ty = row();
    let enc = |n: &Node| kit_patch_spike::codec::encode(&ty, n);
    let array: Vec<Value> = rows
        .iter()
        .map(|(k, n)| {
            let mut v = enc(n);
            v["id"] = k.to_json();
            v
        })
        .collect();
    let object: Map<String, Value> = rows.iter().map(|(k, n)| (k.name(), enc(n))).collect();
    let mut files: BTreeMap<String, Value> = DIR_FILES
        .iter()
        .map(|f| ((*f).to_owned(), json!({})))
        .collect();
    for (i, (k, n)) in rows.iter().enumerate() {
        files.get_mut(DIR_FILES[i % DIR_FILES.len()]).unwrap()[k.name()] = enc(n);
    }
    [
        (
            one_doc(keyed("id", Order::Stable), Layout::File),
            DocWire::File(Value::Array(array)),
        ),
        (
            one_doc(Encoding::MapObject, Layout::File),
            DocWire::File(Value::Object(object)),
        ),
        (
            one_doc(Encoding::MapObject, Layout::Dir),
            DocWire::Dir(files),
        ),
    ]
}

fn rows_of(n: &Node) -> &BTreeMap<Key, Node> {
    match n {
        Node::Table(t) => &t.rows,
        _ => panic!("not a table"),
    }
}

proptest! {
    #![proptest_config(config(256))]

    #[test]
    fn same_patch_same_result_in_every_encoding(seed: u64) {
        let c = caps(false);
        let mut g = seeded(seed, lenient(), &c);
        let t_map = table_ty(Encoding::MapObject);
        let base = g.table(&t_map, false, &[]);
        let edited = g.mutate_table(&t_map, &base);
        let ty = Ty::Table(Box::new(t_map.clone()));
        let p = diff(&ty, &Node::Table(base.clone()), &Node::Table(edited.clone()), &c).expect("diff");
        let patch = p.map_or_else(|| json!({}), |p| to_json(&ty, &p));
        for (spec, wire) in wires(&base.rows) {
            let doc = &spec.docs["t"];
            let base_node = decode_doc(doc, &wire).expect("decode");
            prop_assert_eq!(rows_of(&base_node), &base.rows);
            let patches = match doc.layout {
                Layout::File => DocWire::File(patch.clone()),
                Layout::Dir => DocWire::Dir(BTreeMap::from([("mod.json".to_owned(), patch.clone())])),
            };
            let m = ModInput { id: "m".into(), depends: vec![], requires: vec![], patches: BTreeMap::from([("t".to_owned(), patches)]) };
            let base_pack = kit_patch_spike::compose::Pack { docs: BTreeMap::from([("t".to_owned(), base_node)]) };
            let out = compose(&spec, &base_pack, &[m], &c, Provenance::On).expect("compose");
            prop_assert_eq!(rows_of(&out.pack.docs["t"]), &edited.rows, "{:?}", doc.layout);
            let rewire = encode_doc(doc, &out.pack.docs["t"]);
            let again = decode_doc(doc, &rewire).expect("redecode");
            prop_assert_eq!(rows_of(&again), &edited.rows);
        }
    }
}

fn dialogue_files() -> BTreeMap<String, Value> {
    BTreeMap::from([
        (
            "intro.json".to_owned(),
            json!({"intro.hello": {"speaker": "Guide", "lines": ["Hi."]}, "intro.bye": {"speaker": "Guide", "lines": ["Bye."]}}),
        ),
        (
            "town.json".to_owned(),
            json!({"town.gate": {"speaker": "Guard", "lines": ["Halt."], "portrait": 4}}),
        ),
    ])
}

#[test]
fn merged_directory_keeps_each_record_in_its_file() {
    let spec = spec(lenient());
    let mut wire = BTreeMap::new();
    wire.insert("dialogue".to_owned(), DocWire::Dir(dialogue_files()));
    let base = kit_patch_spike::compose::decode_pack(&spec, &wire).expect("decode");
    let m = ModInput {
        id: "m".into(),
        depends: vec![],
        requires: vec![],
        patches: BTreeMap::from([(
            "dialogue".to_owned(),
            DocWire::Dir(BTreeMap::from([
                (
                    "zz_mod.json".to_owned(),
                    json!({"intro.hello": {"lines": ["Hello!"]}, "$add": {"mod.extra": {"speaker": "Bard", "lines": ["La."]}}}),
                ),
                ("zz_more.json".to_owned(), json!({"$delete": ["town.gate"]})),
            ])),
        )]),
    };
    let r = compose(&spec, &base, &[m], &caps(false), Provenance::On).expect("compose");
    let DocWire::Dir(files) = encode_doc(&spec.docs["dialogue"], &r.pack.docs["dialogue"]) else {
        panic!()
    };
    assert_eq!(
        files["intro.json"]["intro.hello"]["lines"],
        json!(["Hello!"]),
        "edit stays in its base file"
    );
    assert_eq!(
        files["zz_mod.json"]["mod.extra"]["speaker"],
        json!("Bard"),
        "addition lands in the patch file"
    );
    assert_eq!(files["town.json"], json!({}), "the emptied file is kept");
    let mut dup = dialogue_files();
    dup.insert(
        "zz.json".to_owned(),
        json!({"intro.bye": {"speaker": "X", "lines": []}}),
    );
    let err = decode_doc(&spec.docs["dialogue"], &DocWire::Dir(dup)).unwrap_err();
    assert_eq!(
        err.kind,
        ErrorKind::DuplicateKeyAcrossFiles("zz.json".into())
    );
}

#[test]
fn composite_keys_spell_one_way_in_names_and_values() {
    let spec = spec(lenient());
    let base = pack_of(
        &spec,
        vec![("squads", json!({"bears:1": {"player_name": "A"}}))],
    );
    let ok = file_mod(
        "a",
        &[],
        vec![(
            "squads",
            json!({"bears:1": {"face": 3}, "$add": {"owls:12": {"player_name": "B"}}}),
        )],
    );
    let r = run(&spec, &base, &[ok]).unwrap();
    assert_eq!(
        doc_value(&spec, &r, "squads")["owls:12"]["player_name"],
        json!("B")
    );
    for bad in ["bears", "bears:01", "Bears:1", "bears:1:2", "bears: 1"] {
        let m = file_mod("a", &[], vec![("squads", json!({ bad: {"face": 1} }))]);
        assert!(
            matches!(kind_of(run(&spec, &base, &[m])), ErrorKind::InvalidKey(_)),
            "{bad}"
        );
    }
}
