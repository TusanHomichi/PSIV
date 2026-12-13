//! The manifest's entry rules read through the library, and the repository's
//! own manifest held to them against the real route.

use std::path::Path;

use psiv_campaign::resume_check::manifest::load_manifest;
use psiv_campaign::resume_check::read_route;
use serde_json::{Value, json};

use crate::common::MAIN_ROUTE;
use crate::fixture::{IDS, ISSUE, LOST, entry};

/// A manifest with one entry whose `field` is `value`, otherwise valid.
fn one_entry_problems(field: &str, value: Value) -> Vec<String> {
    let scratch = psiv_testkit::scratch_dir("resume-check-manifest");
    let path = scratch.path().join("manifest.json");
    let mut halt = entry(LOST, &["c"]);
    halt[field] = value;
    std::fs::write(&path, json!({"format": 1, "halts": [halt]}).to_string()).unwrap();
    let ids: Vec<String> = IDS.iter().map(|id| (*id).to_owned()).collect();
    load_manifest(&path, &ids).unwrap().problems
}

/// Dates are days of the calendar, issue links name one GitHub issue, and a
/// lost battle names `event:N` or `random`: each read whole, never by a
/// prefix or a look-alike.
#[test]
fn dates_issue_links_and_battles_are_read_exactly() {
    for date in ["2024-02-29", "2000-02-29", "2026-12-31", "0001-01-01"] {
        assert_eq!(
            one_entry_problems("date", json!(date)),
            Vec::<String>::new(),
            "{date}"
        );
    }
    for date in [
        json!("2026-02-29"),
        json!("1900-02-29"),
        json!("2026-13-01"),
        json!("2026-00-10"),
        json!("2026-04-31"),
        json!("0000-01-01"),
        json!("2026-1-07"),
        json!("2026-01-07\n"),
        json!(" 2026-01-07"),
        json!("\u{ff12}026-01-07"),
        json!("2026/01/07"),
        json!(20_261_007),
        Value::Null,
    ] {
        let problems = one_entry_problems("date", date.clone());
        assert_eq!(problems.len(), 1, "{date}: {problems:?}");
        assert!(
            problems[0].ends_with("no date (YYYY-MM-DD)"),
            "{date}: {problems:?}"
        );
    }
    for link in [ISSUE, "https://github.com/a-b/c.d_e/issues/1"] {
        assert_eq!(
            one_entry_problems("issue", json!(link)),
            Vec::<String>::new(),
            "{link}"
        );
    }
    for link in [
        "http://github.com/a/b/issues/1",
        "https://github.com/a/b/pull/1",
        "https://github.com/a/b/issues/",
        "https://github.com/a/b/issues/1/",
        "https://github.com//b/issues/1",
        "https://github.com/a/b/issues/1#x",
        "https://github.com/a/b/issues/1\n",
        "https://github.com/a/b/c/issues/1",
    ] {
        let problems = one_entry_problems("issue", json!(link));
        assert_eq!(problems.len(), 1, "{link:?}: {problems:?}");
        assert!(
            problems[0].contains("no issue link"),
            "{link:?}: {problems:?}"
        );
    }
    for battle in ["random", "event:12"] {
        assert_eq!(
            one_entry_problems("battle", json!(battle)),
            Vec::<String>::new(),
            "{battle}"
        );
    }
    for battle in ["event:", "event:x", "Random", "event:2 ", "random\n"] {
        let problems = one_entry_problems("battle", json!(battle));
        assert_eq!(problems.len(), 1, "{battle:?}: {problems:?}");
        assert!(
            problems[0].contains("a lost battle names its battle"),
            "{battle:?}: {problems:?}"
        );
    }
}

/// The repository's manifest is well formed against the real route: every
/// entry names a chapter of the route, a resume point after the first
/// chapter, an issue link and a date.
#[test]
fn the_checked_in_manifest_is_well_formed() {
    let route = read_route(Path::new(MAIN_ROUTE)).unwrap();
    let ids: Vec<String> = route.chapters.iter().map(|c| c.id.clone()).collect();
    let manifest = load_manifest(
        Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/routes/resume_manifest.json"
        )),
        &ids,
    )
    .unwrap();
    assert_eq!(manifest.problems, Vec::<String>::new());
    assert!(
        manifest.entries.is_empty(),
        "all 83 chapter resumes finished without a halt"
    );
}
