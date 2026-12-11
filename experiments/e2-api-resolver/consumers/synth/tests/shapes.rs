//! The synthetic consumer's proofs, written against the frozen kit.

use consumer_synth::pak::{Pak, PakError};
use consumer_synth::{NAME_HEAP, Rostered, SynthExt, schema};
use reborn_kit::json::DecodeErrorKind;
use reborn_kit::{
    Content, DiscoveryEntry, ErrorKind, MemorySource, Pack, RecordKey, Report, SourceErrorKind,
    SourceMap, discover_mods, load, open_pack,
};
use serde_json::{Value, json};

fn manifest(id: &str, kind: &str) -> String {
    json!({"schema_version": 1, "id": id, "name": id, "version": "1.0.0", "kind": kind}).to_string()
}

fn base() -> MemorySource {
    let uniform = |p: &str, t: &str| json!({"primary": p, "trim": t});
    MemorySource::new("league/base")
        .with("mod.json", manifest("league", "base"))
        .with(
            "league/teams.json",
            json!({
                "harbor": {"name": "Harbor Herons", "uniforms": {"home": uniform("#1b3a5c", "#f2f2f2"), "away": uniform("#f2f2f2", "#1b3a5c")}},
                "mesa": {"name": "Mesa Coyotes", "uniforms": {"home": uniform("#b5562b", "#2b2b2b")}}
            })
            .to_string(),
        )
        .with(
            "rosters/harbor.json",
            json!({"harbor": {
                "qb1": {"name": "Ola Brant", "overall": 60, "ratings": {"arm": 80, "accuracy": 60}},
                "rb1": {"name": "Teo Marsh", "overall": 45, "ratings": {"speed": 80, "power": 30}},
                "k": {"name": "Ivo Penn", "overall": 30, "ratings": {"leg": 60, "accuracy": 45}}
            }})
            .to_string(),
        )
        .with(
            "rosters/mesa.json",
            json!({"mesa": {
                "qb1": {"name": "Rue Dalton", "overall": 45, "ratings": {"arm": 45, "accuracy": 80}},
                "rb1": {"name": "Sol Ibarra", "overall": 60, "ratings": {"speed": 60, "power": 80}}
            }})
            .to_string(),
        )
        .with(
            "league/depth.json",
            json!({
                "harbor": {"offense": {"team": "harbor", "starter": "qb1"}},
                "mesa": {"offense": {"team": "mesa", "starter": "qb1"}}
            })
            .to_string(),
        )
}

fn overlay(id: &str, files: &[(&str, Value)]) -> MemorySource {
    files.iter().fold(
        MemorySource::new(format!("mods/{id}")).with("mod.json", manifest(id, "overlay")),
        |s, (p, v)| s.with(p, v.to_string()),
    )
}

fn run(sources: Vec<MemorySource>) -> (Result<Content, Report>, SourceMap) {
    let (schema, _) = schema();
    let mut map = SourceMap::new();
    let packs: Vec<Pack<SynthExt>> = sources
        .into_iter()
        .map(|s| open_pack(Box::new(s), &mut map).expect("opens"))
        .collect();
    let refs: Vec<&Pack<SynthExt>> = packs.iter().collect();
    (load(&schema, &refs, &mut map), map)
}

fn one_error(sources: Vec<MemorySource>) -> reborn_kit::KitError {
    let (result, map) = run(sources);
    let report = result.err().expect("must fail");
    assert_eq!(report.errors.len(), 1, "{}", report.render(&map));
    report.errors.into_iter().next().expect("one")
}

fn key(team: &str, slot: &str) -> RecordKey {
    RecordKey(vec![
        reborn_kit::KeyPart::Str(team.into()),
        reborn_kit::KeyPart::Str(slot.into()),
    ])
}

#[test]
fn the_league_loads_with_composite_keys_from_a_merged_directory() {
    let (schema, tables) = schema();
    let mut map = SourceMap::new();
    let root: Pack<SynthExt> = open_pack(Box::new(base()), &mut map).expect("base");
    let content = load(&schema, &[&root], &mut map).expect("loads");
    let rosters = content.table(&tables.rosters).expect("rosters");
    assert_eq!(rosters.len(), 5, "two files merged");
    let Rostered::Passer(qb) = &rosters[&key("harbor", "qb1")] else {
        panic!("slot-typed")
    };
    assert_eq!(qb.ratings.arm.get(), 80);
    assert_eq!(key("harbor", "qb1").to_string(), "harbor/qb1");

    let mut dup = base();
    dup.insert(
        "rosters/more.json",
        json!({"harbor": {"k": {"name": "Dup", "ratings": {"leg": 5, "accuracy": 5}}}}).to_string(),
    );
    assert!(matches!(
        one_error(vec![dup]).kind,
        ErrorKind::DuplicateRecord {
            table: "rosters",
            ..
        }
    ));
}

#[test]
fn shape_1_the_slot_in_the_key_fixes_the_record_type() {
    let runner_as_passer = json!({"harbor/qb2": {"$add": {"name": "Vic Lund", "ratings": {"speed": 60, "power": 60}}}});
    let e = one_error(vec![
        base(),
        overlay("swap", &[("patches/rosters/x.json", runner_as_passer)]),
    ]);
    let ErrorKind::Decode(DecodeErrorKind::UnknownField { field, .. }) = &e.kind else {
        panic!("{e}")
    };
    // `json!` sorts keys, so `power` is the first stray field in the file.
    assert_eq!(field, "power");
    // A composite key is one pointer token; its `/` is escaped (RFC 6901).
    assert_eq!(e.pointer(), "/rosters/harbor~1qb2/ratings/power");

    let no_such_slot = json!({"harbor/lb1": {"$add": {"name": "Ny Holt", "ratings": {}}}});
    let e = one_error(vec![
        base(),
        overlay("slot", &[("patches/rosters/x.json", no_such_slot)]),
    ]);
    assert!(
        matches!(
            e.kind,
            ErrorKind::Decode(DecodeErrorKind::UnknownVariant { .. })
        ),
        "{e}"
    );
}

#[test]
fn shape_2_names_share_one_byte_budget() {
    let long = "A Very Long Invented Player Name";
    let rename = json!({"harbor/qb1": {"name": long}, "mesa/rb1": {"name": format!("{long} Jr")}});
    let e = one_error(vec![
        base(),
        overlay("long-names", &[("patches/rosters/x.json", rename)]),
    ]);
    let ErrorKind::BudgetExceeded {
        budget: "name-heap",
        limit,
        total,
        contributors,
        ..
    } = &e.kind
    else {
        panic!("{e}")
    };
    assert_eq!(*limit, NAME_HEAP);
    assert!(*total > NAME_HEAP);
    let who: Vec<String> = contributors.iter().map(|c| c.key.to_string()).collect();
    assert_eq!(
        who,
        ["mesa/rb1", "harbor/qb1"],
        "pack-written names, largest first"
    );
}

#[test]
fn shape_3_ratings_live_on_a_closed_ladder() {
    let off_ladder = json!({"harbor/qb1": {"ratings": {"arm": 81}}});
    let e = one_error(vec![
        base(),
        overlay("buff", &[("patches/rosters/x.json", off_ladder)]),
    ]);
    assert!(
        matches!(
            e.kind,
            ErrorKind::Decode(DecodeErrorKind::InvalidValue { .. })
        ),
        "{e}"
    );
    assert_eq!(e.pointer(), "/rosters/harbor~1qb1/ratings/arm");
    let (ok, _) = run(vec![
        base(),
        overlay(
            "buff",
            &[(
                "patches/rosters/x.json",
                json!({"harbor/qb1": {"ratings": {"arm": 99}}}),
            )],
        ),
    ]);
    assert!(ok.is_ok());
}

#[test]
fn shape_4_cross_references_are_checked_after_every_pack_applies() {
    let promote = overlay(
        "promote",
        &[(
            "patches/league/depth.json",
            json!({"harbor/offense": {"starter": "qb2"}}),
        )],
    );
    let sign = overlay(
        "sign",
        &[(
            "patches/rosters/x.json",
            json!({"harbor/qb2": {"$add": {"name": "Ana Vey", "ratings": {"arm": 60, "accuracy": 60}}}}),
        )],
    );
    let (ok, _) = run(vec![base(), promote, sign]);
    assert!(
        ok.is_ok(),
        "a later pack may supply what an earlier one names"
    );

    let promote = overlay(
        "promote",
        &[(
            "patches/league/depth.json",
            json!({"harbor/offense": {"starter": "qb2"}}),
        )],
    );
    let e = one_error(vec![base(), promote]);
    assert!(
        matches!(
            e.kind,
            ErrorKind::DanglingReference {
                target: "rosters",
                ..
            }
        ),
        "{e}"
    );

    let cut = overlay(
        "cut",
        &[(
            "patches/rosters/x.json",
            json!({"mesa/qb1": {"$delete": true}}),
        )],
    );
    let e = one_error(vec![base(), cut]);
    assert!(
        matches!(e.kind, ErrorKind::DanglingReference { table: "depth", .. }),
        "{e}"
    );
}

#[test]
fn shape_5_code_backed_fields_are_read_only() {
    for patch in [
        json!({"harbor/qb1": {"overall": 99}}),
        json!({"harbor/qb2": {"$add": {"name": "Max Ott", "overall": 99, "ratings": {"arm": 99, "accuracy": 99}}}}),
    ] {
        let e = one_error(vec![
            base(),
            overlay("cheat", &[("patches/rosters/x.json", patch)]),
        ]);
        let ErrorKind::ReadOnlyField { capability, .. } = &e.kind else {
            panic!("{e}")
        };
        assert_eq!(*capability, "computed by the season simulator");
    }
}

#[test]
fn nested_maps_merge_deeply() {
    let (schema, tables) = schema();
    let mut map = SourceMap::new();
    let root: Pack<SynthExt> = open_pack(Box::new(base()), &mut map).expect("base");
    let o = overlay(
        "kits",
        &[(
            "patches/league/teams.json",
            json!({"harbor": {"uniforms": {"away": {"trim": "#000000"}, "retro": {"primary": "#c0ffee", "trim": "#101010"}}}}),
        )],
    );
    let o: Pack<SynthExt> = open_pack(Box::new(o), &mut map).expect("overlay");
    let content = load(&schema, &[&root, &o], &mut map).expect("loads");
    let harbor = &content.table(&tables.teams).expect("teams")[&RecordKey::str("harbor")];
    assert_eq!(harbor.uniforms["away"].trim, "#000000");
    assert_eq!(harbor.uniforms["away"].primary, "#f2f2f2", "siblings kept");
    assert_eq!(harbor.uniforms["home"].primary, "#1b3a5c");
    assert_eq!(harbor.uniforms.len(), 3);
}

#[test]
fn a_container_format_plugs_into_discovery() {
    let dir = tempfile::tempdir().expect("tempdir");
    let pak_files = json!({
        "mod.json": manifest("league-plus", "overlay"),
        "patches/league/teams.json": json!({"mesa": {"name": "Mesa Roadrunners"}}).to_string()
    });
    std::fs::write(dir.path().join("league-plus.pak"), pak_files.to_string()).expect("write");
    std::fs::write(dir.path().join("broken.pak"), "not json").expect("write");
    let mut map = SourceMap::new();
    let entries = discover_mods::<SynthExt>(dir.path(), &[&Pak], &mut map).expect("scan");
    assert_eq!(entries.len(), 2);
    let broken = entries.iter().find_map(|e| match e {
        DiscoveryEntry::Invalid { error, .. } => Some(error),
        _ => None,
    });
    let ErrorKind::Source(source) = &broken.expect("broken pak reported").kind else {
        panic!("source error")
    };
    let SourceErrorKind::Container(inner) = &source.kind else {
        panic!("container error")
    };
    assert!(matches!(
        inner.downcast_ref::<PakError>(),
        Some(PakError::Format(_))
    ));

    let pack = entries
        .into_iter()
        .find_map(|e| match e {
            DiscoveryEntry::Pack(p) => Some(p),
            _ => None,
        })
        .expect("pak pack");
    let (schema, tables) = schema();
    let root: Pack<SynthExt> = open_pack(Box::new(base()), &mut map).expect("base");
    let content = load(&schema, &[&root, &pack], &mut map).expect("loads");
    assert_eq!(
        content.table(&tables.teams).expect("teams")[&RecordKey::str("mesa")].name,
        "Mesa Roadrunners"
    );
}
