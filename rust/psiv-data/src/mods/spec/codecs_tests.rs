//! The codecs' laws: what each shorthand expands to, what it refuses, and
//! `expand(base, encode(base, edited)) == edited` whenever `encode` answers,
//! over hand-picked and generated entries.

use super::*;
use kit_pack::codec::{RoundTrip, round_trip};
use proptest::prelude::*;
use std::collections::BTreeMap;

fn cx(assets: &BTreeMap<RelPath, usize>) -> CodecCx<'_> {
    CodecCx {
        doc: "dialogue/trees.json",
        key: None,
        layer: 1,
        assets,
    }
}

fn no_assets() -> BTreeMap<RelPath, usize> {
    BTreeMap::new()
}

fn portrait() -> Value {
    json!({"code": "0xF4", "ctrl": "portrait", "id": 2, "operands": [2], "position": null})
}

/// An entry as the extractor writes it, built by the `lines` rules from
/// `pages`, with a leading portrait when `face`, plus kept provenance.
fn entry(pages: &[&[&str]], face: bool) -> Value {
    let mut obj = Map::from_iter([
        ("block_offset".to_owned(), json!("0x11BE")),
        (
            "segments".to_owned(),
            Value::Array(face.then(portrait).into_iter().collect()),
        ),
    ]);
    let owned: Vec<Vec<String>> = pages
        .iter()
        .map(|p| p.iter().map(|s| (*s).to_owned()).collect())
        .collect();
    apply_lines(&mut obj, &owned, true);
    Value::Object(obj)
}

fn short(v: Value) -> Map<String, Value> {
    v.as_object().expect("object").clone()
}

fn expand(base: &Value, shorthand: Value) -> Result<Value, String> {
    DialogueCodec
        .expand(&cx(&no_assets()), base, &short(shorthand))
        .map_err(|e| e.to_string())
}

#[test]
fn replace_rewrites_every_view_of_the_text_and_keeps_the_rest() {
    let base = entry(&[&["Chaz, where have you been?", "C'mon!"]], true);
    let out = expand(&base, json!({"replace": [["Chaz", "Rune"]]})).unwrap();
    assert_eq!(out["segments"][0], portrait());
    assert_eq!(out["segments"][1]["text"], "Rune, where have you been?");
    assert_eq!(out["pages"][0]["lines"][0], "Rune, where have you been?");
    assert_eq!(out["text"], "Rune, where have you been?\nC'mon!");
    assert_eq!(out["block_offset"], "0x11BE");
}

#[test]
fn lines_rebuild_segments_pages_and_text_keeping_the_portrait_by_default() {
    let base = entry(&[&["Old."]], true);
    let out = expand(&base, json!({"lines": [["One", "Two"], ["Three"]]})).unwrap();
    assert_eq!(
        out["segments"],
        json!([
            portrait(),
            {"text": "One"},
            {"code": "0xFC", "ctrl": "newline", "operands": []},
            {"text": "Two"},
            {"code": "0xFD", "ctrl": "wait", "operands": []},
            {"text": "Three"}
        ])
    );
    assert_eq!(
        out["pages"],
        json!([{"lines": ["One", "Two"], "end": "wait"}, {"lines": ["Three"], "end": "end"}])
    );
    assert_eq!(out["text"], "One\nTwo\nThree");
    let dropped = expand(&base, json!({"lines": ["Solo"], "keep_portrait": false})).unwrap();
    assert_eq!(dropped["segments"], json!([{"text": "Solo"}]));
}

#[test]
fn every_misuse_is_refused_with_its_reason() {
    let base = entry(&[&["Hello there."]], false);
    for (shorthand, reason) in [
        (
            json!({"replace": [["Hello", "Hi"]], "lines": ["x"]}),
            "cannot both edit one entry",
        ),
        (json!({"replace": "Hello"}), "array of [old, new]"),
        (
            json!({"replace": [["Hello"]]}),
            "`replace[0]` must be a 2-element",
        ),
        (json!({"replace": [["", "x"]]}), "`replace[0][0]` is empty"),
        (
            json!({"replace": [["Bye", "x"]]}),
            "did not match any text segment",
        ),
        (json!({"lines": []}), "`lines` must be a non-empty"),
        (json!({"lines": [[]]}), "`lines` must be a non-empty"),
        (json!({"lines": [1]}), "`lines` must be a non-empty"),
        (
            json!({"lines": ["x"], "keep_portrait": 1}),
            "`keep_portrait`",
        ),
        (
            json!({"replace": [["Hello", "Hi"]], "keep_portrait": true}),
            "`keep_portrait`",
        ),
        (json!({"keep_portrait": true}), "`keep_portrait`"),
    ] {
        let err = expand(&base, shorthand.clone()).expect_err(&shorthand.to_string());
        assert!(err.contains(reason), "{shorthand}: {err}");
    }
}

#[test]
fn an_added_entry_takes_lines_and_nothing_that_edits() {
    let plain = Map::new();
    let row = DialogueCodec
        .expand_new(&cx(&no_assets()), &short(json!({"lines": ["New"]})), &plain)
        .expect("lines expand on add")
        .unwrap();
    let mut expected = entry(&[&["New"]], false);
    expected.as_object_mut().unwrap().remove("block_offset");
    assert_eq!(row, expected);
    for key in ["replace", "keep_portrait"] {
        let mut shorthand = short(json!({"lines": ["x"]}));
        shorthand.insert(key.to_owned(), json!(true));
        let err = DialogueCodec
            .expand_new(&cx(&no_assets()), &shorthand, &plain)
            .expect("answers")
            .unwrap_err();
        assert!(err.to_string().contains(key), "{err}");
    }
}

#[test]
fn encode_picks_replace_for_text_runs_and_lines_for_new_structure() {
    let base = entry(&[&["Hello Rolf.", "Bye Rolf."]], true);
    let renamed = expand(&base, json!({"replace": [["Rolf", "Rudo"]]})).unwrap();
    let RoundTrip::Exact(shorthand) =
        round_trip(&DialogueCodec, &cx(&no_assets()), &base, &renamed)
    else {
        panic!("replace round trip");
    };
    assert!(shorthand.contains_key("replace"), "{shorthand:?}");

    let paged = expand(&base, json!({"lines": [["A"], ["B"]]})).unwrap();
    let RoundTrip::Exact(shorthand) = round_trip(&DialogueCodec, &cx(&no_assets()), &base, &paged)
    else {
        panic!("lines round trip");
    };
    assert_eq!(Value::Object(shorthand), json!({"lines": [["A"], ["B"]]}));

    let faceless = expand(&base, json!({"lines": ["A"], "keep_portrait": false})).unwrap();
    let RoundTrip::Exact(shorthand) =
        round_trip(&DialogueCodec, &cx(&no_assets()), &base, &faceless)
    else {
        panic!("faceless round trip");
    };
    assert_eq!(
        Value::Object(shorthand),
        json!({"lines": ["A"], "keep_portrait": false})
    );

    // Nothing changed, or a field outside the three views changed: declined.
    assert_eq!(
        round_trip(&DialogueCodec, &cx(&no_assets()), &base, &base),
        RoundTrip::Declined
    );
    let mut moved = paged.clone();
    moved["block_offset"] = json!("0x0000");
    assert_eq!(
        round_trip(&DialogueCodec, &cx(&no_assets()), &base, &moved),
        RoundTrip::Declined
    );
}

fn line() -> impl Strategy<Value = String> {
    prop::sample::select(vec![
        "Rolf",
        "Chaz",
        "Hello",
        "there",
        "...",
        "Bye",
        "Rolf Rolf",
    ])
    .prop_flat_map(|w| prop::collection::vec(Just(w.to_owned()), 1..3).prop_map(|ws| ws.join(" ")))
}

fn pages_strategy() -> impl Strategy<Value = Vec<Vec<String>>> {
    prop::collection::vec(prop::collection::vec(line(), 1..3), 1..4)
}

fn built(page_lines: &[Vec<String>], face: bool) -> Value {
    let refs: Vec<Vec<&str>> = page_lines
        .iter()
        .map(|p| p.iter().map(String::as_str).collect())
        .collect();
    let slices: Vec<&[&str]> = refs.iter().map(Vec::as_slice).collect();
    entry(&slices, face)
}

proptest! {
    /// Any edit the shorthands can make round-trips exactly, and `encode`
    /// never answers with a shorthand that expands to something else.
    #[test]
    fn dialogue_encode_never_lies(
        before in pages_strategy(),
        after in pages_strategy(),
        face in any::<bool>(),
        keep in any::<bool>(),
    ) {
        let base = built(&before, face);
        let mut shorthand = json!({"lines": after});
        if !keep {
            shorthand["keep_portrait"] = json!(false);
        }
        let edited = expand(&base, shorthand).unwrap();
        match round_trip(&DialogueCodec, &cx(&no_assets()), &base, &edited) {
            RoundTrip::Exact(_) => {}
            RoundTrip::Declined => prop_assert_eq!(&base, &edited),
            mismatch @ RoundTrip::Mismatch { .. } => {
                return Err(TestCaseError::fail(format!("{mismatch:?}")));
            }
        }
    }

    /// A `replace` that matches keeps every non-text segment in place.
    #[test]
    fn dialogue_replace_touches_only_text(before in pages_strategy(), face in any::<bool>()) {
        let base = built(&before, face);
        let edited = expand(&base, json!({"replace": [["Rolf", "Rudo"]]}));
        let mentions = before.iter().flatten().any(|l| l.contains("Rolf"));
        prop_assert_eq!(edited.is_ok(), mentions);
        if let Ok(edited) = edited {
            let shape = |v: &Value| -> Vec<Value> {
                v["segments"].as_array().unwrap().iter()
                    .map(|s| if s.get("text").is_some() { json!("text") } else { s.clone() })
                    .collect()
            };
            prop_assert_eq!(shape(&base), shape(&edited));
            prop_assert!(!edited["text"].as_str().unwrap().contains("Rolf"));
            prop_assert!(matches!(
                round_trip(&DialogueCodec, &cx(&no_assets()), &base, &edited),
                RoundTrip::Exact(_)
            ));
        }
    }
}

fn map_record(redirects: Option<Value>) -> Value {
    let mut record = json!({"id": 16, "png": "maps/010_Piata.png"});
    if let Some(r) = redirects {
        record["map_update_images"] = r;
    }
    record
}

fn layers(entries: &[(&str, usize)]) -> BTreeMap<RelPath, usize> {
    entries
        .iter()
        .map(|(p, l)| (RelPath::parse(p).unwrap(), *l))
        .collect()
}

fn palette(assets: &BTreeMap<RelPath, usize>, base: &Value, modes: Value) -> Result<Value, String> {
    PaletteCodec
        .expand(&cx(assets), base, &short(json!({ "palette": modes })))
        .map_err(|e| e.to_string())
}

#[test]
fn palette_live_redirects_to_an_index_image_at_least_as_new_as_its_art() {
    let base = map_record(None);
    let both = layers(&[("maps/010_Piata.png", 1), ("maps/010_Piata_indices.png", 1)]);
    let live = palette(&both, &base, json!({"maps/010_Piata.png": "live"})).unwrap();
    assert_eq!(
        live["map_update_images"],
        json!({"maps/010_Piata.png": "maps/010_Piata_indices.png"})
    );
    assert!(matches!(
        round_trip(&PaletteCodec, &cx(&both), &base, &live),
        RoundTrip::Exact(_)
    ));

    let stale = layers(&[("maps/010_Piata.png", 2), ("maps/010_Piata_indices.png", 0)]);
    let err = palette(&stale, &base, json!({"maps/010_Piata.png": "live"})).unwrap_err();
    assert!(err.contains("no longer matches the art"), "{err}");
    let err = palette(&no_assets(), &base, json!({"maps/010_Piata.png": "live"})).unwrap_err();
    assert!(err.contains("which no pack supplies"), "{err}");
}

#[test]
fn palette_baked_drops_the_redirect_and_bad_keys_are_refused() {
    let base = map_record(Some(json!({
        "maps/010_Piata.png": "maps/010_Piata_indices.png",
        "maps/010_Piata_over.png": "maps/010_Piata_over_indices.png"
    })));
    let baked = palette(&no_assets(), &base, json!({"maps/010_Piata.png": "baked"})).unwrap();
    assert_eq!(
        baked["map_update_images"],
        json!({"maps/010_Piata_over.png": "maps/010_Piata_over_indices.png"})
    );
    let RoundTrip::Exact(shorthand) = round_trip(&PaletteCodec, &cx(&no_assets()), &base, &baked)
    else {
        panic!("baked round trip");
    };
    assert_eq!(
        Value::Object(shorthand),
        json!({"palette": {"maps/010_Piata.png": "baked"}})
    );
    // A map without redirects keeps the field out.
    let plain = map_record(None);
    let same = palette(&no_assets(), &plain, json!({"maps/x.png": "baked"})).unwrap();
    assert_eq!(same, plain);

    for (modes, reason) in [
        (json!("live"), "must be an object"),
        (json!({"art/x.png": "live"}), "is not a map image"),
        (json!({"maps/a/b.png": "live"}), "is not a map image"),
        (
            json!({"maps/x.png": "vivid"}),
            "must be \"live\" or \"baked\"",
        ),
    ] {
        let err = palette(&no_assets(), &base, modes.clone()).expect_err(&modes.to_string());
        assert!(err.contains(reason), "{modes}: {err}");
    }
    // A redirect to anything but the builder's index image is no shorthand.
    let mut odd = base.clone();
    odd["map_update_images"]["maps/010_Piata.png"] = json!("maps/elsewhere.png");
    assert_eq!(
        round_trip(&PaletteCodec, &cx(&no_assets()), &base, &odd),
        RoundTrip::Declined
    );
}
