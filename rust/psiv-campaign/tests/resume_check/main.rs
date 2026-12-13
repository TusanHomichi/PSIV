//! `psiv-campaign resume-check`: every resume of a route finishes or halts
//! where the manifest says.
//!
//! The cases run the check on a synthetic four-chapter route with a fake
//! campaign binary: a shell script that plays a plan (which resume completes,
//! which halts where, which crashes), checks that it was handed the right
//! predecessor save, and writes the report the real runner writes. So the
//! check's classification, manifest rules, refusals and evaluate mode are
//! tested without running the game. The negative controls are the manifest's
//! own: an entry removed fails naming the halt it covered, an entry for a halt
//! that does not occur fails as stale, an entry without an issue link or a
//! date fails, and a halt that differs from its entry in any one part of the
//! key (objective, objective kind, halt kind, battle) is unlisted. A resume
//! counts as completed or halted only with the exit status that goes with its
//! report. `the_checked_in_manifest_is_well_formed` holds the repository's
//! manifest to the same rules against the real route.

#![cfg(unix)]

#[path = "../common/mod.rs"]
mod common;
mod fixture;
mod manifest;
mod real_runner;

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use fixture::{
    Check, Halt, LOST, OK, PROBLEMS, REFUSED, STUCK, Step, entry, matching, read, route_json, run,
    write,
};

#[test]
fn an_empty_manifest_requires_every_resume_to_finish() {
    let mut check = Check::new();
    check.write_manifest(&[]);
    let (code, out) = check.check(&[]);
    assert_eq!(code, PROBLEMS, "{out}");
    assert_eq!(
        check.problems().len(),
        2,
        "both synthetic halts are unlisted"
    );

    check.set_plan(&[
        ("b", Step::Completed(0)),
        ("c", Step::Completed(0)),
        ("d", Step::Completed(0)),
    ]);
    let (code, out) = check.check(&[]);
    assert_eq!(code, OK, "{out}");
    assert_eq!(check.summary()["completed"], 3);
    assert!(check.problems().is_empty());
}

#[test]
fn outcomes_that_match_the_manifest_pass() {
    let mut check = Check::new();
    let (code, out) = check.check(&[]);
    assert_eq!(code, OK, "{out}");
    assert_eq!(check.calls(), ["b", "c", "d"], "every resume, once");
    let summary = check.summary();
    assert_eq!(summary["result"], "ok");
    assert_eq!(summary["completed"], 1);
    let results: Vec<(&str, &str)> = summary["resumes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r["start"].as_str().unwrap(), r["result"].as_str().unwrap()))
        .collect();
    assert_eq!(
        results,
        [("b", "completed"), ("c", "halted"), ("d", "halted")]
    );
    assert_eq!(
        summary["fights"],
        json!({"1": {"won": ["b", "c", "d"], "lost": []}, "2": {"won": [], "lost": ["c"]}})
    );
    assert!(out.contains("1 of 3 resumes completed"), "{out}");
    let summary_path = check.out(1).join("summary.json");
    assert!(
        out.trim_end()
            .ends_with(&format!("; summary={}", summary_path.display())),
        "the last line names the summary: {out}"
    );
}

#[test]
fn an_unlisted_halt_fails_naming_it() {
    let mut check = Check::new();
    check.write_manifest(&[entry(STUCK, &["d"])]);
    let (code, out) = check.check(&[]);
    assert_eq!(code, PROBLEMS, "{out}");
    assert_eq!(
        check.problems(),
        [
            "resume from c halts at chapter d objective 2 go_to (lost_battle in event:2), which \
          the manifest does not list: what happened"
        ]
    );
}

#[test]
fn an_entry_for_a_halt_that_does_not_occur_is_stale() {
    let mut check = Check::new();
    let wrong = Halt {
        chapter: "c",
        objective: 1,
        objective_kind: "talk",
        kind: "wrong_object",
        battle: None,
    };
    let mut halts = matching();
    halts.push(entry(wrong, &["b"]));
    check.write_manifest(&halts);
    let (code, out) = check.check(&[]);
    assert_eq!(code, PROBLEMS, "{out}");
    let problems = check.problems();
    let [problem] = problems.as_slice() else {
        panic!("{problems:?}")
    };
    assert!(
        problem.starts_with(
            "stale: the manifest lists chapter c objective 1 talk (wrong_object) from b"
        ),
        "{problem}"
    );
    assert!(problem.ends_with("and that resume completes"), "{problem}");
}

#[test]
fn a_listed_halt_at_another_resume_point_fails_both_ways() {
    let mut check = Check::new();
    check.write_manifest(&[entry(LOST, &["b"]), entry(STUCK, &["d"])]);
    let (code, out) = check.check(&[]);
    assert_eq!(code, PROBLEMS, "{out}");
    let problems = check.problems();
    assert_eq!(problems.len(), 2, "{problems:?}");
    assert!(
        problems[0].contains(
            "stale: the manifest lists chapter d objective 2 go_to (lost_battle in event:2) from b"
        ),
        "{problems:?}"
    );
    assert!(
        problems[1].contains("which the manifest lists only from ['b']"),
        "{problems:?}"
    );
}

#[test]
fn an_entry_without_an_issue_link_or_a_date_fails() {
    let mut check = Check::new();
    let mut no_issue = entry(LOST, &["c"]);
    no_issue.as_object_mut().unwrap().remove("issue");
    let mut bad_date = entry(STUCK, &["d"]);
    bad_date["date"] = json!("2026-13-40");
    check.write_manifest(&[no_issue, bad_date]);
    let (code, out) = check.check(&[]);
    assert_eq!(code, PROBLEMS, "{out}");
    let problems = check.problems();
    assert_eq!(problems.len(), 2, "{problems:?}");
    assert!(problems[0].contains("no issue link"), "{problems:?}");
    assert!(problems[1].contains("no date"), "{problems:?}");
}

#[test]
fn a_malformed_entry_fails() {
    let mut check = Check::new();
    let mut misspelt = entry(STUCK, &["a"]);
    misspelt["isue"] = json!("x");
    check.write_manifest(&[entry(LOST, &["c", "c"]), misspelt]);
    let (code, out) = check.check(&[]);
    assert_eq!(code, PROBLEMS, "{out}");
    let problems = check.problems().join(" | ");
    assert!(
        problems.contains("resume point c is also in entry 0"),
        "{problems}"
    );
    assert!(problems.contains("unknown keys ['isue']"), "{problems}");
    assert!(
        problems.contains("resume point 'a' is not a chapter after the first"),
        "{problems}"
    );
}

#[test]
fn a_resume_that_did_not_run_fails() {
    let mut check = Check::new();
    check.set_plan(&[("b", Step::Crash)]);
    let (code, out) = check.check(&[]);
    assert_eq!(code, PROBLEMS, "{out}");
    assert_eq!(
        check.problems(),
        ["resume from b did not run: exit 1 and no report"]
    );
}

/// `halt` from `start`, against the manifest's entry for that resume point
/// (LOST from c, STUCK from d), differing in one part of the key: unlisted,
/// and the entry stale.
fn assert_unlisted(halt: Halt, start: &str) {
    let mut check = Check::new();
    check.set_plan(&[(start, Step::Halted(halt, 2))]);
    let (code, out) = check.check(&[]);
    assert_eq!(code, PROBLEMS, "{out}");
    let problems = check.problems();
    assert_eq!(problems.len(), 2, "{problems:?}");
    assert!(
        problems[0].contains("which the manifest does not list"),
        "{problems:?}"
    );
    assert!(
        problems[1].contains("that resume halts elsewhere"),
        "{problems:?}"
    );
}

#[test]
fn a_halt_at_another_objective_is_unlisted() {
    assert_unlisted(
        Halt {
            objective: 3,
            ..LOST
        },
        "c",
    );
}

#[test]
fn a_halt_at_another_objective_kind_is_unlisted() {
    assert_unlisted(
        Halt {
            objective_kind: "step_onto",
            ..LOST
        },
        "c",
    );
}

#[test]
fn another_halt_kind_is_unlisted() {
    assert_unlisted(
        Halt {
            kind: "budget",
            ..STUCK
        },
        "d",
    );
}

#[test]
fn a_loss_in_another_battle_is_unlisted() {
    assert_unlisted(
        Halt {
            battle: Some("event:3"),
            ..LOST
        },
        "c",
    );
    assert_unlisted(
        Halt {
            battle: Some("random"),
            ..LOST
        },
        "c",
    );
}

#[test]
fn a_random_loss_matches_an_entry_that_names_random() {
    let mut check = Check::new();
    let random = Halt {
        battle: Some("random"),
        ..LOST
    };
    check.set_plan(&[("c", Step::Halted(random, 2))]);
    check.write_manifest(&[entry(random, &["c"]), entry(STUCK, &["d"])]);
    let (code, out) = check.check(&[]);
    assert_eq!(code, OK, "{out}");
}

#[test]
fn a_failed_worker_cannot_use_another_runs_completed_report() {
    for (target, calls) in [("02-c", vec!["b", "d"]), ("01-b", vec!["b", "c", "d"])] {
        let mut check = Check::new();
        check.set_plan(&[("c", Step::Completed(0))]);
        check.write_manifest(&[entry(STUCK, &["d"])]);
        // Either occupy the next directory or preempt this worker's exit file.
        check.plan_extra("b", "preempt", target);
        let (code, out) = check.check(&["--jobs", "1"]);
        assert_eq!(code, PROBLEMS, "{out}");
        assert_eq!(check.calls(), calls);
        let index = if target == "02-c" { 1 } else { 0 };
        assert_eq!(check.summary()["resumes"][index]["result"], "error");
    }
}

#[test]
fn a_malformed_battle_cannot_match_a_listed_random_loss() {
    let mut check = Check::new();
    let random = Halt {
        battle: Some("random"),
        ..LOST
    };
    check.set_plan(&[("c", Step::Halted(random, 2))]);
    check.write_manifest(&[entry(random, &["c"]), entry(STUCK, &["d"])]);
    assert_eq!(check.check(&[]).0, OK);
    let first = check.out(1);
    let path = first.join("02-c/report.json");
    let mut report: Value = serde_json::from_str(&read(&path)).unwrap();
    for invalid in [
        json!(null),
        json!({}),
        json!({"kind":"other","id":1}),
        json!({"kind":"encounter"}),
    ] {
        report["battles"] = json!([invalid]);
        write(&path, &report.to_string());
        let (code, out) = check.evaluate(&first);
        assert_eq!(code, PROBLEMS, "{out}");
        assert!(out.contains("battles[0]"), "{out}");
    }
}

#[test]
fn a_lost_battle_entry_names_its_battle() {
    let mut check = Check::new();
    let no_battle = entry(
        Halt {
            battle: None,
            ..LOST
        },
        &["c"],
    );
    check.write_manifest(&[no_battle, entry(STUCK, &["d"])]);
    let (code, out) = check.check(&[]);
    assert_eq!(code, PROBLEMS, "{out}");
    assert!(
        check.problems()[0].contains("a lost battle names its battle"),
        "{out}"
    );
}

#[test]
fn only_a_lost_battle_entry_names_a_battle() {
    let mut check = Check::new();
    let stray = entry(
        Halt {
            battle: Some("event:2"),
            ..STUCK
        },
        &["d"],
    );
    check.write_manifest(&[entry(LOST, &["c"]), stray]);
    let (code, out) = check.check(&[]);
    assert_eq!(code, PROBLEMS, "{out}");
    assert!(
        check.problems()[0].contains("only a lost battle names a battle"),
        "{out}"
    );
}

#[test]
fn a_halted_report_with_exit_0_is_an_error() {
    let mut check = Check::new();
    check.set_plan(&[("d", Step::Halted(STUCK, 0))]);
    let (code, out) = check.check(&[]);
    assert_eq!(code, PROBLEMS, "{out}");
    assert_eq!(
        check.problems(),
        ["resume from d did not run: exit 0, report result 'halted'"]
    );
}

#[test]
fn a_completed_report_with_exit_2_is_an_error() {
    let mut check = Check::new();
    check.set_plan(&[("b", Step::Completed(2))]);
    let (code, out) = check.check(&[]);
    assert_eq!(code, PROBLEMS, "{out}");
    assert_eq!(
        check.problems(),
        ["resume from b did not run: exit 2, report result 'completed'"]
    );
}

#[test]
fn a_crash_beside_a_report_is_an_error() {
    let mut check = Check::new();
    check.set_plan(&[("b", Step::Completed(101)), ("d", Step::Halted(STUCK, 101))]);
    let (code, out) = check.check(&[]);
    assert_eq!(code, PROBLEMS, "{out}");
    assert_eq!(
        check.problems(),
        [
            "resume from b did not run: exit 101 beside a 'completed' report: the runner \
             stopped without its verdict",
            "resume from d did not run: exit 101 beside a 'halted' report: the runner \
             stopped without its verdict"
        ]
    );
}

/// A resume killed by a signal records minus the signal as its exit status.
#[test]
fn a_resume_killed_by_a_signal_is_an_error() {
    let mut check = Check::new();
    check.set_plan(&[("d", Step::Killed)]);
    let (code, out) = check.check(&[]);
    assert_eq!(code, PROBLEMS, "{out}");
    assert_eq!(read(&check.out(1).join("03-d").join("exit")), "-9\n");
    assert_eq!(
        check.problems(),
        ["resume from d did not run: exit -9 and no report"]
    );
}

#[test]
fn the_summary_is_the_same_bytes_whatever_the_jobs() {
    let mut check = Check::new();
    let (code, out) = check.check(&["--jobs", "1"]);
    assert_eq!(code, OK, "{out}");
    // At four jobs the earlier resumes wait until the check has recorded the
    // last one's exit, so the last finishes first.
    check.plan_extra("b", "wait-for", "03-d/exit");
    check.plan_extra("c", "wait-for", "03-d/exit");
    std::fs::write(check.fake("events.log"), "").unwrap();
    let (code, out) = check.check(&["--jobs", "4"]);
    assert_eq!(code, OK, "{out}");
    let ends: Vec<String> = read(&check.fake("events.log"))
        .lines()
        .filter_map(|line| line.strip_prefix("end ").map(str::to_owned))
        .collect();
    assert_eq!(ends.first().map(String::as_str), Some("d"), "{ends:?}");
    for name in ["summary.json", "resume_check.log"] {
        assert_eq!(
            read(&check.out(1).join(name)),
            read(&check.out(2).join(name)),
            "{name}"
        );
    }
    assert_eq!(check.calls(), ["b", "b", "c", "c", "d", "d"]);
    let text = read(&check.out(2).join("timing.json"));
    let timing: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(timing["jobs"], 4);
    // The parsed map sorts its keys, so the written order is read from the
    // text: resume order, though d finished first.
    let seconds = &text[text.find("\"resume_seconds\"").unwrap()..];
    let at: Vec<usize> = ["b", "c", "d"]
        .iter()
        .map(|id| seconds.find(&format!("\"{id}\":")).unwrap())
        .collect();
    assert!(at.is_sorted(), "{seconds}");
}

/// The most resumes the fake saw running at once, from its start and end
/// lines.
fn most_at_once(events: &str) -> usize {
    let (mut now, mut most) = (0usize, 0usize);
    for line in events.lines() {
        if line.starts_with("start ") {
            now += 1;
            most = most.max(now);
        } else if line.starts_with("end ") {
            now -= 1;
        }
    }
    most
}

#[test]
fn resumes_never_run_more_at_once_than_jobs() {
    let mut check = Check::new();
    // Whichever child runs first, both starts must precede the first
    // exit. With two jobs, only b can release a worker for d.
    check.plan_extra("b", "wait-for", "02-c/started");
    check.plan_extra("c", "wait-for", "01-b/exit");
    check.plan_extra("d", "require", "01-b/exit");
    let (code, out) = check.check(&["--jobs", "2"]);
    let events = read(&check.fake("events.log"));
    assert_eq!(code, OK, "{out}\n{events}");
    assert_eq!(check.calls(), ["b", "c", "d"]);
    assert_eq!(most_at_once(&events), 2, "{events}");
}

#[test]
fn evaluate_judges_an_earlier_check_without_running() {
    let mut check = Check::new();
    check.check(&[]);
    let first = check.out(1);
    check.write_manifest(&[entry(STUCK, &["d"])]);
    let (code, out) = check.evaluate(&first);
    assert_eq!(code, PROBLEMS, "{out}");
    assert_eq!(check.calls(), ["b", "c", "d"], "evaluate runs nothing");
    let evaluated: Value =
        serde_json::from_str(&read(&first.join("evaluate-summary.json"))).unwrap();
    assert_eq!(evaluated["evaluated_only"], true);
    assert!(
        evaluated["problems"][0]
            .as_str()
            .unwrap()
            .contains("which the manifest does not list"),
        "{evaluated}"
    );
    let own: Value = serde_json::from_str(&read(&first.join("summary.json"))).unwrap();
    assert_eq!(own["result"], "ok", "the run's own summary is kept");
    assert!(read(&first.join("evaluate.log")).contains("1 of 3 resumes completed"));
}

/// An evaluation puts its files in place by renaming over the name: a link
/// there is replaced, and what it pointed at is left alone.
#[test]
fn evaluate_replaces_a_link_instead_of_writing_through_it() {
    let mut check = Check::new();
    check.check(&[]);
    let first = check.out(1);
    let precious = check.root.join("precious.txt");
    std::fs::write(&precious, "keep").unwrap();
    let summary = first.join("evaluate-summary.json");
    std::os::unix::fs::symlink(&precious, &summary).unwrap();
    let (code, out) = check.evaluate(&first);
    assert_eq!(code, OK, "{out}");
    assert_eq!(read(&precious), "keep");
    assert!(std::fs::symlink_metadata(&summary).unwrap().is_file());
    let evaluated: Value = serde_json::from_str(&read(&summary)).unwrap();
    assert_eq!(evaluated["result"], "ok");
}

/// Every file under `dir`, with its bytes, and every link with its target.
fn tree(dir: &Path) -> Vec<(PathBuf, String)> {
    let mut found = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let meta = std::fs::symlink_metadata(&path).unwrap();
            if meta.is_dir() {
                stack.push(path);
            } else if meta.file_type().is_symlink() {
                let target = std::fs::read_link(&path).unwrap();
                found.push((path, format!("-> {}", target.display())));
            } else {
                found.push((path.clone(), read(&path)));
            }
        }
    }
    found.sort();
    found
}

/// The run's saves are read and copied, never written: a save that is a link
/// is read through, and the link, its target and the run are left as they
/// were.
#[test]
fn the_run_s_saves_are_only_read() {
    let mut check = Check::new();
    let elsewhere = check.root.join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    let target = elsewhere.join("b.sram");
    std::fs::write(&target, "save of b").unwrap();
    let linked = check.seed.join("01-b").join("slot_1.sram");
    std::fs::remove_file(&linked).unwrap();
    std::os::unix::fs::symlink(&target, &linked).unwrap();
    let before = (tree(&check.seed), tree(&elsewhere));
    let (code, out) = check.check(&[]);
    assert_eq!(code, OK, "{out}");
    assert_eq!((tree(&check.seed), tree(&elsewhere)), before);
    let copy = check.out(1).join("02-c").join("01-b").join("slot_1.sram");
    assert!(
        std::fs::symlink_metadata(&copy).unwrap().is_file(),
        "a copy, not a link"
    );
    assert_eq!(read(&copy), "save of b");
}

#[test]
fn refusals() {
    let mut check = Check::new();
    let report: Value = serde_json::from_str(&read(&check.seed.join("report.json"))).unwrap();
    let mut halted = report.clone();
    halted["result"] = json!("halted");
    std::fs::write(check.seed.join("report.json"), halted.to_string()).unwrap();
    let (code, out) = check.check(&[]);
    assert_eq!(code, REFUSED, "{out}");
    assert!(out.contains("not a completed run"), "{out}");
    let mut short = report.clone();
    short["chapters"] = json!(report["chapters"].as_array().unwrap()[..3]);
    std::fs::write(check.seed.join("report.json"), short.to_string()).unwrap();
    let (code, out) = check.check(&[]);
    assert_eq!(code, REFUSED, "{out}");
    assert!(out.contains("a run of another route"), "{out}");
    std::fs::write(check.seed.join("report.json"), report.to_string()).unwrap();
    std::fs::write(&check.manifest, "{").unwrap();
    let (code, out) = check.check(&[]);
    assert_eq!(code, REFUSED, "{out}");
    assert!(out.contains("cannot read the manifest"), "{out}");
    check.write_manifest(&matching());
    let busy = check.root.join("busy");
    write(&busy.join("x"), "x");
    let (code, out) = run(&[
        "resume-check".into(),
        "--route".into(),
        check.route.display().to_string(),
        "--manifest".into(),
        check.manifest.display().to_string(),
        "--run".into(),
        check.seed.display().to_string(),
        "--binary".into(),
        check.binary.display().to_string(),
        "--out".into(),
        busy.display().to_string(),
    ]);
    assert_eq!(code, REFUSED, "{out}");
    assert!(out.contains("is not empty"), "{out}");
    assert!(check.calls().is_empty(), "a refused check runs nothing");
    for n in 1..=3 {
        assert!(!check.out(n).exists(), "a refused check makes no directory");
    }
}

/// A chapter id becomes a directory name, so one that is not a single plain
/// name is refused before anything is made.
#[test]
fn a_chapter_id_that_cannot_name_a_directory_is_refused() {
    for id in ["x/../../escape", "..", "x/"] {
        let mut check = Check::new();
        write(&check.route, &route_json(&["a", "b", id]).to_string());
        let (code, out) = check.check(&[]);
        assert_eq!(code, REFUSED, "{id}: {out}");
        assert!(out.contains("cannot name a directory"), "{id}: {out}");
        assert!(!check.out(1).exists(), "{id}");
        assert!(check.calls().is_empty(), "{id}");
    }
}

/// Usage errors exit 2 before anything is read or made.
#[test]
fn usage_errors_exit_two_and_run_nothing() {
    let mut check = Check::new();
    for extra in [
        &["--evaluate", "x"][..],
        &["--jobs", "0"],
        &["--jobs", "many"],
        &["--bogus", "x"],
        &["stray"],
    ] {
        let (code, out) = check.check(extra);
        assert_eq!(code, REFUSED, "{extra:?}: {out}");
        assert!(
            out.contains("usage") || out.contains("--jobs"),
            "{extra:?}: {out}"
        );
    }
    let (code, out) = run(&["resume-check".to_owned()]);
    assert_eq!(code, REFUSED, "{out}");
    let (code, out) = run(&[
        "resume-check".into(),
        "--evaluate".into(),
        check.root.display().to_string(),
        "--out".into(),
        check.root.join("elsewhere").display().to_string(),
    ]);
    assert_eq!(code, REFUSED, "{out}");
    assert!(check.calls().is_empty());
    for n in 1..=5 {
        assert!(!check.out(n).exists(), "{n}");
    }
}
