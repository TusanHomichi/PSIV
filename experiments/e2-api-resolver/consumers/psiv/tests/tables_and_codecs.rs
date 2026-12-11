//! PSIV consumer proof: numeric dense tables and both shorthands, with
//! zero kit edits.

mod common;

use common::{World, dialogue_entry, kinds};
use consumer_psiv::codecs::{DialogueCodec, DialogueError, PaletteCodec, PaletteError};
use consumer_psiv::{MapImage, map_image};
use reborn_kit::{CodecCx, ErrorKind, RecordKey, RelPath, RoundTrip, round_trip};
use serde_json::json;
use std::collections::BTreeMap;

fn patch(v: &serde_json::Value) -> Vec<u8> {
    v.to_string().into_bytes()
}

#[test]
fn base_loads_with_every_file_parsed_once() {
    let mut w = World::new();
    let content = w
        .with_overlay(
            "tweak",
            &[("patches/items.json", &patch(&json!({"1": {"price": 15}})))],
        )
        .expect("loads");
    let items = content.table(&w.tables.items).expect("items");
    assert_eq!(items[&RecordKey::int(1)].price, 15);
    assert_eq!(items[&RecordKey::int(0)].tags, ["ring", "starter"]);
    assert!(
        w.sources.parse_counts().values().all(|&n| n == 1),
        "{:?}",
        w.sources.parse_counts()
    );
    let maps = content.table(&w.tables.maps).expect("maps");
    assert_eq!(maps[&RecordKey::int(1)].name, "Port Vell");
}

#[test]
fn dense_tables_append_only_at_the_end_and_never_delete() {
    let mut w = World::new();
    let ok = json!({"2": {"$add": {"id": 2, "name": "Salt Charm", "price": 90}}});
    let content = w
        .with_overlay("more", &[("patches/items.json", &patch(&ok))])
        .expect("append");
    assert_eq!(content.table(&w.tables.items).expect("items").len(), 3);

    let gap = json!({"5": {"$add": {"id": 5, "name": "Gap", "price": 1}}});
    let report = World::new()
        .with_overlay("gap", &[("patches/items.json", &patch(&gap))])
        .err()
        .expect("gap");
    assert!(
        matches!(
            kinds(&report)[..],
            [ErrorKind::DenseKeyGap { expected: 2, .. }]
        ),
        "{report}"
    );

    let del = json!({"1": {"$delete": true}});
    let report = World::new()
        .with_overlay("del", &[("patches/items.json", &patch(&del))])
        .err()
        .expect("delete");
    assert!(
        matches!(
            kinds(&report)[..],
            [ErrorKind::DeleteNotAllowed { table: "items" }]
        ),
        "{report}"
    );
}

#[test]
fn dialogue_replace_rewrites_segments_pages_and_text_together() {
    let mut w = World::new();
    let p = json!({"0": {"replace": [["Port Vell", "Vell Harbor"]]}});
    let content = w
        .with_overlay("rename", &[("patches/text/dialogue.json", &patch(&p))])
        .expect("loads");
    let d = &content.table(&w.tables.dialogue).expect("dialogue")[&RecordKey::int(0)];
    assert_eq!(d.text, "Welcome to Vell Harbor.\nMind the nets.");
    assert_eq!(d.pages[0].lines[0], "Welcome to Vell Harbor.");
    assert_eq!(
        d.segments[1].text.as_deref(),
        Some("Welcome to Vell Harbor.")
    );
    assert_eq!(d.segments[0].ctrl.as_deref(), Some("portrait"));
}

#[test]
fn dialogue_errors_are_typed_not_strings() {
    let cases = [
        (
            json!({"0": {"replace": [["Nowhere", "x"]]}}),
            DialogueError::NoMatch {
                index: 0,
                old: "Nowhere".into(),
            },
        ),
        (
            json!({"0": {"replace": [["", "x"]]}}),
            DialogueError::EmptyOld { index: 0 },
        ),
        (
            json!({"0": {"replace": [["a", "b"]], "lines": ["c"]}}),
            DialogueError::BothShorthands,
        ),
        (json!({"0": {"lines": []}}), DialogueError::LinesShape),
    ];
    for (p, expected) in cases {
        let report = World::new()
            .with_overlay("bad", &[("patches/text/dialogue.json", &patch(&p))])
            .err()
            .expect("error");
        let [ErrorKind::Shorthand(e)] = &kinds(&report)[..] else {
            panic!("{report}")
        };
        assert_eq!(e.downcast_ref::<DialogueError>(), Some(&expected));
    }
    let mixed = json!({"0": {"replace": [["Vell", "Bay"]], "text": "edited by hand"}});
    let report = World::new()
        .with_overlay("mixed", &[("patches/text/dialogue.json", &patch(&mixed))])
        .err()
        .expect("conflict");
    assert!(
        matches!(
            kinds(&report)[..],
            [ErrorKind::ShorthandConflict { field: "text", .. }]
        ),
        "{report}"
    );
}

#[test]
fn dialogue_lines_keep_the_portrait_unless_told_not_to() {
    let mut w = World::new();
    let p = json!({"0": {"lines": [["Fair winds."], ["Come back soon."]]}});
    let content = w
        .with_overlay("lines", &[("patches/text/dialogue.json", &patch(&p))])
        .expect("loads");
    let d = &content.table(&w.tables.dialogue).expect("dialogue")[&RecordKey::int(0)];
    let expected = dialogue_entry(0, true, &[&["Fair winds."], &["Come back soon."]]);
    assert_eq!(serde_json::to_value(d).expect("json"), expected);

    let mut w = World::new();
    let p = json!({"0": {"lines": ["Plain."], "keep_portrait": false}});
    let content = w
        .with_overlay("plain", &[("patches/text/dialogue.json", &patch(&p))])
        .expect("loads");
    let d = &content.table(&w.tables.dialogue).expect("dialogue")[&RecordKey::int(0)];
    assert_eq!(
        serde_json::to_value(d).expect("json"),
        dialogue_entry(0, false, &[&["Plain."]])
    );
}

#[test]
fn dialogue_codec_round_trips_and_picks_the_smallest_shorthand() {
    let assets = BTreeMap::new();
    let key = RecordKey::int(0);
    let cx = CodecCx {
        table: "dialogue",
        key: &key,
        layer: 1,
        assets: &assets,
    };
    let base = dialogue_entry(0, true, &[&["Welcome to Port Vell.", "Mind the nets."]]);
    let word = dialogue_entry(0, true, &[&["Welcome to Vell Harbor.", "Mind the nets."]]);
    let RoundTrip::Exact(s) = round_trip(&DialogueCodec, &cx, &base, &word) else {
        panic!("word edit")
    };
    // Shrunk to the differing middle of the one changed segment.
    assert_eq!(
        serde_json::Value::Object(s),
        json!({"replace": [["Port Vell", "Vell Harbor"]]})
    );
    for edited in [
        dialogue_entry(0, true, &[&["One."], &["Two.", "Three."]]),
        dialogue_entry(0, false, &[&["No portrait."]]),
    ] {
        let RoundTrip::Exact(s) = round_trip(&DialogueCodec, &cx, &base, &edited) else {
            panic!("lines edit")
        };
        assert!(s.contains_key("lines"));
    }
    let mut renamed = base.clone();
    renamed["id"] = json!(9);
    assert_eq!(
        round_trip(&DialogueCodec, &cx, &base, &renamed),
        RoundTrip::Declined,
        "outside its fields"
    );
}

#[test]
fn palette_shorthand_checks_layers_and_round_trips() {
    let live = json!({"1": {"palette": {"maps/001.png": "live"}}});
    let baked = json!({"1": {"palette": {"maps/001.png": "baked"}}});

    let mut w = World::new();
    let content = w
        .with_overlay(
            "baked",
            &[
                ("assets/maps/001.png", b"new art"),
                ("patches/maps/001.json", &patch(&baked)),
            ],
        )
        .expect("baked");
    assert!(
        content.table(&w.tables.maps).expect("maps")[&RecordKey::int(1)]
            .map_update_images
            .is_empty()
    );

    let report = World::new()
        .with_overlay(
            "stale",
            &[
                ("assets/maps/001.png", b"new art"),
                ("patches/maps/001.json", &patch(&live)),
            ],
        )
        .err()
        .expect("stale");
    let [ErrorKind::Shorthand(e)] = &kinds(&report)[..] else {
        panic!("{report}")
    };
    assert!(matches!(
        e.downcast_ref::<PaletteError>(),
        Some(PaletteError::StaleIndex { .. })
    ));

    World::new()
        .with_overlay(
            "fresh",
            &[
                ("assets/maps/001.png", b"new art"),
                ("assets/maps/001_indices.png", b"new idx"),
                ("patches/maps/001.json", &patch(&live)),
            ],
        )
        .expect("live with a fresh index");

    let p = |s: &str| RelPath::parse(s).expect("path");
    let assets: BTreeMap<RelPath, usize> =
        [(p("maps/001.png"), 0), (p("maps/001_indices.png"), 0)].into();
    let key = RecordKey::int(1);
    let cx = CodecCx {
        table: "maps",
        key: &key,
        layer: 1,
        assets: &assets,
    };
    let with = json!({"id": 1, "name": "Port Vell", "width": 32, "height": 24, "map_update_images": {"maps/001.png": "maps/001_indices.png"}});
    let without =
        json!({"id": 1, "name": "Port Vell", "width": 32, "height": 24, "map_update_images": {}});
    assert!(matches!(
        round_trip(&PaletteCodec, &cx, &with, &without),
        RoundTrip::Exact(_)
    ));
    assert!(matches!(
        round_trip(&PaletteCodec, &cx, &without, &with),
        RoundTrip::Exact(_)
    ));
    let mut odd = with.clone();
    odd["map_update_images"]["maps/001.png"] = json!("maps/elsewhere.png");
    assert_eq!(
        round_trip(&PaletteCodec, &cx, &with, &odd),
        RoundTrip::Declined
    );
}

#[test]
fn replaced_art_without_an_index_shows_the_art_without_touching_records() {
    let mut w = World::new();
    let base = w.open(common::base_source());
    let content = w.load(&[&base]).expect("base");
    let map = content.table(&w.tables.maps).expect("maps")[&RecordKey::int(1)].clone();
    assert_eq!(
        map_image(&content, &map, "maps/001.png"),
        MapImage::Indexed("maps/001_indices.png".into())
    );

    let mut w = World::new();
    let content = w
        .with_overlay("art", &[("assets/maps/001.png", b"new art")])
        .expect("art");
    let map = &content.table(&w.tables.maps).expect("maps")[&RecordKey::int(1)];
    assert_eq!(map.map_update_images.len(), 1, "records are untouched");
    assert_eq!(
        map_image(&content, map, "maps/001.png"),
        MapImage::Art("maps/001.png".into())
    );
}
