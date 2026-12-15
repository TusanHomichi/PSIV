//! The presentation route stays tied to the ordinary campaign. No pack needed.
mod common;

use common::{MAIN_ROUTE, bin, main_text};
use psiv_campaign::route::{Objective, Route};
use std::fs;

#[test]
fn presentation_route_preserves_every_step_except_for_the_documented_dwell_and_cut() {
    let root = psiv_testkit::scratch_dir("presentation-route");
    let path = root.join("route copy.json");
    let run = || {
        bin()
            .args(["presentation-route", MAIN_ROUTE])
            .arg(&path)
            .output()
            .unwrap()
    };
    let result = run();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let bytes = fs::read_to_string(&path).unwrap();
    let route = Route::parse(&bytes).unwrap();
    let main = Route::parse(&main_text()).unwrap();
    let index = main
        .chapters
        .iter()
        .position(|c| c.id == "bioplant-elevators")
        .unwrap();
    assert_eq!(route.chapters.len(), index + 1);
    assert_eq!(route.chapters[..index], main.chapters[..index]);
    let original = &main.chapters[index];
    let chapter = &route.chapters[index];
    assert_eq!(chapter.id, "bioplant-alarm");
    assert!(chapter.closing.is_empty());
    assert_eq!(chapter.objectives.len(), 9);
    assert_eq!(chapter.objectives[..7], original.objectives[..7]);
    assert!(matches!(
        chapter.objectives[6].objective,
        Objective::GoToMap { map: 0xa3, .. }
    ));
    assert_eq!(
        chapter.objectives[7].objective,
        Objective::Wait {
            frames: 80,
            opens: vec![]
        }
    );
    assert_eq!(chapter.objectives[8], original.objectives[7]);
    assert!(matches!(
        chapter.objectives[8].objective,
        Objective::GoToMap { map: 0xa4, .. }
    ));

    assert!(!run().status.success());
    assert_eq!(fs::read_to_string(&path).unwrap(), bytes);
}

#[test]
fn missing_or_repeated_doorways_are_refused_before_writing_a_route() {
    let root = psiv_testkit::scratch_dir("presentation-invalid");
    let input = root.join("changed.json");
    let output = root.join("result.json");
    let main = Route::parse(&main_text()).unwrap();
    let index = main
        .chapters
        .iter()
        .position(|c| c.id == "bioplant-elevators")
        .unwrap();
    for case in ["missing", "repeated", "no door", "two doors"] {
        let mut candidate = main.clone();
        let chapter = &main.chapters[index];
        match case {
            "missing" => candidate.chapters.truncate(index),
            "repeated" => candidate.chapters.push(chapter.clone()),
            "no door" => {
                candidate.chapters[index].objectives.remove(6);
            }
            "two doors" => candidate.chapters[index]
                .objectives
                .extend_from_slice(&chapter.objectives[6..8]),
            _ => unreachable!(),
        }
        fs::write(&input, serde_json::to_vec(&candidate).unwrap()).unwrap();
        let result = bin()
            .arg("presentation-route")
            .arg(&input)
            .arg(&output)
            .output()
            .unwrap();
        assert!(!result.status.success(), "{case}");
        assert!(!output.exists(), "{case}");
    }
}
