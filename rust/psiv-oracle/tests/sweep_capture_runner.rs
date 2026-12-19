//! Shared capture/extract runner lifecycle, resume, and guard tests.

#[path = "sweep_support/mod.rs"]
mod support;

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use psiv_oracle::force::sha256_bytes;
use psiv_oracle::host_binary::repo_root;
use psiv_oracle::paths::join_rel;
use psiv_oracle::sweep::forced_cases::{
    self as runner, Case, CommandResult, load_cases, run_case_with, validate,
};
use psiv_oracle::sweep::jobs::{self, Options};
use psiv_oracle::sweep::plan::Formation;
use psiv_oracle::sweep::{air_castle, arc, endgame, event_bosses, zelan};
use serde_json::{Value, json};

fn default_case() -> Case {
    let mut c = Case::new("sample", "test", Some(12), 2);
    c.formation = Some(1);
    c
}

fn default_execute(
    calls: &Rc<RefCell<Vec<Vec<String>>>>,
    argv: &[String],
    log: &Path,
) -> CommandResult {
    calls.borrow_mut().push(argv.to_vec());
    if let Some(parent) = log.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(log, "constructed test output").unwrap();
    let out = PathBuf::from(support::flag_value(argv, "--out").unwrap());
    if argv.get(1).map(String::as_str) == Some("force") {
        let mut report = json!({
            "tape": "test.tape",
            "battle_first": 10,
            "battle_last": 20,
        });
        for key in ["trace", "log"] {
            let path = log.parent().unwrap().join(format!("{key}.csv"));
            fs::write(&path, key).unwrap();
            let obj = report.as_object_mut().unwrap();
            obj.insert(key.to_owned(), json!(path.to_string_lossy()));
            obj.insert(format!("{key}_sha256"), json!(sha256_bytes(key.as_bytes())));
        }
        fs::create_dir_all(&out).unwrap();
        fs::write(
            out.join("report.json"),
            serde_json::to_string(&report).unwrap(),
        )
        .unwrap();
    } else {
        fs::create_dir_all(out.parent().unwrap()).unwrap();
        fs::write(
            &out,
            serde_json::to_string(&json!({
                "rounds": [{
                    "round": 1,
                    "actions": [{
                        "actor": 6,
                        "kind": "ability",
                        "ability": 12,
                        "targets": [{ "damage": 10 }]
                    }]
                }]
            }))
            .unwrap(),
        )
        .unwrap();
    }
    support::make_result(argv, 0, log)
}

#[test]
fn capture_extract_then_hash_verified_extract_only() {
    let root = support::temp_dir("runner-hash");
    let (work, fixtures) = (root.join("work"), root.join("fixtures"));
    let case = default_case();
    let calls = Rc::new(RefCell::new(Vec::new()));

    let res = run_case_with(&case, &work, &fixtures, true, true, None, |argv, log| {
        Ok(default_execute(&calls, argv, log))
    })
    .unwrap();
    assert_eq!(res["status"], "captured");
    let kinds: Vec<String> = calls.borrow().iter().map(|a| a[1].clone()).collect();
    assert_eq!(kinds, vec!["force", "fixture"]);

    calls.borrow_mut().clear();
    let res = run_case_with(&case, &work, &fixtures, false, true, None, |argv, log| {
        Ok(default_execute(&calls, argv, log))
    })
    .unwrap();
    assert_eq!(res["status"], "captured");
    let kinds: Vec<String> = calls.borrow().iter().map(|a| a[1].clone()).collect();
    assert_eq!(kinds, vec!["fixture"]);

    fs::write(work.join("sample").join("trace.csv"), "tampered").unwrap();
    calls.borrow_mut().clear();
    let res = run_case_with(&case, &work, &fixtures, false, true, None, |argv, log| {
        Ok(default_execute(&calls, argv, log))
    })
    .unwrap();
    assert_eq!(res["status"], "failed");
    assert!(
        res["attempts"][0]["error"]
            .as_str()
            .unwrap()
            .contains("hash changed")
    );
    assert!(calls.borrow().is_empty());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn changed_case_cannot_reuse_capture() {
    let root = support::temp_dir("runner-changed");
    let (work, fixtures) = (root.join("work"), root.join("fixtures"));
    let mut case = default_case();
    let calls = Rc::new(RefCell::new(Vec::new()));
    run_case_with(&case, &work, &fixtures, true, true, None, |argv, log| {
        Ok(default_execute(&calls, argv, log))
    })
    .unwrap();
    case.rounds = 3;
    calls.borrow_mut().clear();
    let res = run_case_with(&case, &work, &fixtures, false, true, None, |argv, log| {
        Ok(default_execute(&calls, argv, log))
    })
    .unwrap();
    assert_eq!(res["status"], "failed");
    assert!(
        res["attempts"][0]["error"]
            .as_str()
            .unwrap()
            .contains("case changed")
    );
    assert!(calls.borrow().is_empty());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn failed_recapture_cannot_relabel_old_evidence() {
    let root = support::temp_dir("runner-recap");
    let (work, fixtures) = (root.join("work"), root.join("fixtures"));
    let mut case = default_case();
    let calls = Rc::new(RefCell::new(Vec::new()));
    run_case_with(&case, &work, &fixtures, true, true, None, |argv, log| {
        Ok(default_execute(&calls, argv, log))
    })
    .unwrap();
    case.rounds = 3;
    let res = run_case_with(&case, &work, &fixtures, true, true, None, |argv, log| {
        Ok(support::make_result(argv, 2, log))
    })
    .unwrap();
    assert_eq!(res["status"], "failed");
    assert!(!work.join("sample").join("case.sha256").exists());
    let res = run_case_with(&case, &work, &fixtures, false, true, None, |argv, log| {
        Ok(default_execute(&calls, argv, log))
    })
    .unwrap();
    assert_eq!(res["status"], "failed");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn rejected_extraction_preserves_committed_fixture() {
    let root = support::temp_dir("runner-preserve");
    let (work, fixtures) = (root.join("work"), root.join("fixtures"));
    fs::create_dir_all(&fixtures).unwrap();
    let target = fixtures.join("sample.json");
    fs::write(&target, "previous fixture").unwrap();
    let mut case = default_case();
    case.ability = Some(13);
    let calls = Rc::new(RefCell::new(Vec::new()));
    let res = run_case_with(&case, &work, &fixtures, true, true, None, |argv, log| {
        Ok(default_execute(&calls, argv, log))
    })
    .unwrap();
    assert_eq!(res["status"], "failed");
    assert!(
        res["attempts"][0]["error"]
            .as_str()
            .unwrap()
            .contains("absent")
    );
    assert_eq!(fs::read_to_string(&target).unwrap(), "previous fixture");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn delay_retries_share_scout_and_publish_only_valid_attempt() {
    let root = support::temp_dir("runner-delay");
    let (work, fixtures) = (root.join("work"), root.join("fixtures"));
    let mut case = default_case();
    case.max_delay = Some(2);
    let calls = Rc::new(RefCell::new(Vec::new()));
    let res = run_case_with(&case, &work, &fixtures, true, true, None, |argv, log| {
        if argv.get(1).map(String::as_str) == Some("force")
            && support::flag_value(argv, "--delay") == Some("0")
        {
            calls.borrow_mut().push(argv.to_vec());
            return Ok(support::make_result(argv, 1, log));
        }
        Ok(default_execute(&calls, argv, log))
    })
    .unwrap();
    assert_eq!(res["status"], "captured");
    let delays: Vec<i64> = res["attempts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["delay"].as_i64().unwrap())
        .collect();
    assert_eq!(delays, vec![0, 1]);
    for argv in calls.borrow().iter() {
        if argv.get(1).map(String::as_str) == Some("force") {
            assert_eq!(
                support::flag_value(argv, "--scout"),
                Some(work.join("scout.json").to_string_lossy().as_ref())
            );
        }
    }
    assert!(res["report"].as_str().unwrap().contains("delay-1"));
    calls.borrow_mut().clear();
    let res = run_case_with(&case, &work, &fixtures, false, true, None, |argv, log| {
        Ok(default_execute(&calls, argv, log))
    })
    .unwrap();
    assert_eq!(res["status"], "captured");
    let kinds: Vec<String> = calls.borrow().iter().map(|a| a[1].clone()).collect();
    assert_eq!(kinds, vec!["fixture"]);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn failed_extraction_and_failed_reextractions_keep_later_capture_resumable() {
    let root = support::temp_dir("runner-resumable");
    let (work, fixtures) = (root.join("work"), root.join("fixtures"));
    let mut case = default_case();
    case.max_delay = Some(1);
    let calls = Rc::new(RefCell::new(Vec::new()));

    let res = run_case_with(&case, &work, &fixtures, true, true, None, |argv, log| {
        if argv.get(1).map(String::as_str) == Some("force") {
            if support::flag_value(argv, "--delay") == Some("0") {
                return Ok(support::make_result(argv, 1, log));
            }
            return Ok(default_execute(&calls, argv, log));
        }
        calls.borrow_mut().push(argv.to_vec());
        Ok(support::make_result(argv, 2, log))
    })
    .unwrap();
    assert_eq!(res["status"], "failed");
    let captured = work.join("delay-1").join("sample");
    assert!(captured.join("case.sha256").exists());

    let trace = captured.join("trace.csv");
    let original = fs::read(&trace).unwrap();
    fs::write(&trace, b"tampered").unwrap();
    calls.borrow_mut().clear();
    let res = run_case_with(&case, &work, &fixtures, false, true, None, |argv, log| {
        Ok(default_execute(&calls, argv, log))
    })
    .unwrap();
    assert_eq!(res["status"], "failed");
    assert!(calls.borrow().is_empty());

    fs::write(&trace, &original).unwrap();
    let res = run_case_with(&case, &work, &fixtures, false, true, None, |argv, log| {
        let r = default_execute(&calls, argv, log);
        let target = PathBuf::from(support::flag_value(argv, "--out").unwrap());
        fs::write(target, r#"{"rounds":[{"round":1,"actions":[]}]}"#).unwrap();
        Ok(r)
    })
    .unwrap();
    assert_eq!(res["status"], "failed");

    calls.borrow_mut().clear();
    let res = run_case_with(&case, &work, &fixtures, false, true, None, |argv, log| {
        Ok(default_execute(&calls, argv, log))
    })
    .unwrap();
    assert_eq!(res["status"], "captured");
    assert!(res["report"].as_str().unwrap().contains("delay-1"));

    // Overwriting a receipt with a failed verdict does not erase case.sha256.
    let res = run_case_with(&case, &work, &fixtures, false, true, None, |argv, log| {
        Ok(support::make_result(argv, 2, log))
    })
    .unwrap();
    assert_eq!(res["status"], "failed");

    calls.borrow_mut().clear();
    let res = run_case_with(&case, &work, &fixtures, false, true, None, |argv, log| {
        Ok(default_execute(&calls, argv, log))
    })
    .unwrap();
    assert_eq!(res["status"], "captured");
    let kinds: Vec<String> = calls.borrow().iter().map(|a| a[1].clone()).collect();
    assert_eq!(kinds, vec!["fixture"]);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn earlier_invalid_capture_does_not_hide_later_matching_capture() {
    let root = support::temp_dir("runner-later");
    let (work, fixtures) = (root.join("work"), root.join("fixtures"));
    let mut case = default_case();
    case.max_delay = Some(1);
    let calls = Rc::new(RefCell::new(Vec::new()));

    let res = run_case_with(&case, &work, &fixtures, true, true, None, |argv, log| {
        let r = default_execute(&calls, argv, log);
        if argv.get(1).map(String::as_str) == Some("fixture")
            && log.to_string_lossy().contains("delay-0")
        {
            let target = PathBuf::from(support::flag_value(argv, "--out").unwrap());
            fs::write(target, r#"{"rounds":[{"round":1,"actions":[]}]}"#).unwrap();
        }
        Ok(r)
    })
    .unwrap();
    assert_eq!(res["status"], "captured");

    fs::write(
        work.join("delay-0").join("sample").join("trace.csv"),
        "tampered",
    )
    .unwrap();
    calls.borrow_mut().clear();
    let res = run_case_with(&case, &work, &fixtures, false, true, None, |argv, log| {
        Ok(default_execute(&calls, argv, log))
    })
    .unwrap();
    assert_eq!(res["status"], "captured");
    assert!(
        res["attempts"][0]["error"]
            .as_str()
            .unwrap()
            .contains("hash changed")
    );
    let kinds: Vec<String> = calls.borrow().iter().map(|a| a[1].clone()).collect();
    assert_eq!(kinds, vec!["fixture"]);
    assert!(res["report"].as_str().unwrap().contains("delay-1"));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn failed_changed_case_recapture_cannot_reuse_later_old_delay() {
    let root = support::temp_dir("runner-old-delay");
    let (work, fixtures) = (root.join("work"), root.join("fixtures"));
    let mut case = default_case();
    case.max_delay = Some(1);
    let calls = Rc::new(RefCell::new(Vec::new()));

    run_case_with(&case, &work, &fixtures, true, true, None, |argv, log| {
        if argv.get(1).map(String::as_str) == Some("force")
            && support::flag_value(argv, "--delay") == Some("0")
        {
            return Ok(support::make_result(argv, 1, log));
        }
        Ok(default_execute(&calls, argv, log))
    })
    .unwrap();

    case.rounds = 3;
    let res = run_case_with(&case, &work, &fixtures, true, true, None, |argv, log| {
        Ok(support::make_result(argv, 2, log))
    })
    .unwrap();
    assert_eq!(res["status"], "failed");

    calls.borrow_mut().clear();
    let res = run_case_with(&case, &work, &fixtures, false, true, None, |argv, log| {
        Ok(default_execute(&calls, argv, log))
    })
    .unwrap();
    assert_eq!(res["status"], "failed");
    assert!(
        res["attempts"][1]["error"]
            .as_str()
            .unwrap()
            .contains("case changed")
    );
    assert!(calls.borrow().is_empty());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn whole_battle_keeps_script_execution_checks_and_optional_bounded_keep() {
    let mut case = default_case();
    case.rounds = 0;
    case.script = Some(json!({ "rounds": [{ "1": { "command": "technique", "id": 1 } }] }));
    let mut fixture = json!({
        "rounds": [{ "round": 1, "actions": [{ "actor": 6, "kind": "ability", "ability": 12 }] }]
    });
    let err = validate(&case, &fixture).unwrap_err();
    assert!(err.contains("did not execute"), "{err}");
    fixture["rounds"][0]["actions"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "actor": 1, "kind": "technique", "ability": 1 }));
    validate(&case, &fixture).unwrap();
    assert_eq!(case.kept(), 0);
    let mut bounded = case.clone();
    bounded.keep = Some(2);
    assert_eq!(bounded.kept(), 2);

    for (rounds, keep) in [
        (-1, None),
        (2, Some(-1)),
        (2, Some(0)),
        (2, Some(3)),
        (0, Some(-1)),
        (0, Some(0)),
    ] {
        let mut bad = default_case();
        bad.rounds = rounds;
        bad.keep = keep;
        assert!(bad.check().is_err(), "rounds={rounds} keep={keep:?}");
    }
}

#[test]
fn infrastructure_failure_stops_retry() {
    let root = support::temp_dir("runner-infra");
    let (work, fixtures) = (root.join("work"), root.join("fixtures"));
    let mut case = default_case();
    case.max_delay = Some(2);
    let res = run_case_with(&case, &work, &fixtures, true, true, None, |argv, log| {
        Ok(support::make_result(argv, 2, log))
    })
    .unwrap();
    assert_eq!(res["status"], "failed");
    assert_eq!(res["attempts"].as_array().unwrap().len(), 1);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn kept_damage_and_lane_guards() {
    let mut fixture = json!({
        "rounds": [{ "round": 1, "actions": [{ "actor": 6, "ability": 12, "kind": "ability", "targets": [] }] }]
    });
    let mut case = default_case();
    case.damage = true;
    let err = validate(&case, &fixture).unwrap_err();
    assert!(err.contains("damage ability absent"), "{err}");
    fixture["rounds"][0]["actions"][0]["targets"] = json!([{ "damage": 1 }]);
    validate(&case, &fixture).unwrap();
    case.allowed = Some(vec![13]);
    let err = validate(&case, &fixture).unwrap_err();
    assert!(err.contains("outside"), "{err}");
}

#[test]
fn flat_player_cases_use_same_schema() {
    let root = support::temp_dir("runner-flat");
    let path = root.join("cases.json");
    fs::write(
        &path,
        serde_json::to_string(&json!([{
            "name": "party",
            "event": 1,
            "rounds": [{ "1": { "command": "defend" } }]
        }]))
        .unwrap(),
    )
    .unwrap();
    let loaded = load_cases(&path).unwrap();
    assert_eq!(loaded.len(), 1);
    let case = &loaded[0];
    assert_eq!(case.rounds, 1);
    assert!(!case.durable);
    assert_eq!(case.script.as_ref().unwrap()["repeat_last"], json!(false));

    fs::write(
        &path,
        serde_json::to_string(&json!([{
            "name": "../escape",
            "formation": 1,
            "rounds": 1
        }]))
        .unwrap(),
    )
    .unwrap();
    let err = load_cases(&path).unwrap_err();
    assert!(err.contains("basenames"), "{err}");

    fs::write(
        &path,
        serde_json::to_string(&json!([
            { "name": "same", "formation": 1, "rounds": 1 },
            { "name": "same", "formation": 1, "rounds": 1 }
        ]))
        .unwrap(),
    )
    .unwrap();
    let err = load_cases(&path).unwrap_err();
    assert!(err.contains("distinct"), "{err}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn invalid_keep_and_scripted_event_delay_search_are_refused() {
    let mut bad = default_case();
    bad.keep = Some(0);
    assert!(bad.check().is_err());

    let mut event = default_case();
    event.formation = None;
    event.event = Some(1);
    event.max_delay = Some(2);
    event.script = Some(json!({ "rounds": [] }));
    let err = event.check().unwrap_err();
    assert!(err.contains("scripted event"), "{err}");
}

#[test]
fn every_named_recipe_uses_the_same_runner() {
    assert!(!arc::entries().is_empty());
    assert!(!zelan::entries().is_empty());
    assert!(!air_castle::cases().is_empty());
    assert!(!endgame::cases().is_empty());
    assert!(!event_bosses::cases().is_empty());

    // CLI `--list` smoke check on every named recipe binary subcommand.
    let bin = env!("CARGO_BIN_EXE_psiv-oracle");
    for sub in ["arc", "zelan", "air-castle", "endgame", "event-bosses"] {
        let output = std::process::Command::new(bin)
            .args(["sweep", sub, "--list"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{sub}: {:?}", output);
        assert!(
            !output.stdout.is_empty(),
            "{sub} produced empty --list output"
        );
    }

    // `jobs::run_formation_with` delegates straight to `forced_cases::run_case_with`.
    let root = support::temp_dir("runner-jobs");
    let options = Options::new(root.join("work"), root.join("fixtures"));
    let entry = Formation {
        formation: 1,
        groups: vec![0],
        kind: "foot".to_owned(),
        vehicle: None,
    };
    let res = jobs::run_formation_with(&entry, &options, |argv, log| {
        Ok(support::make_result(argv, 2, log))
    })
    .unwrap();
    assert_eq!(res["status"], "failed");
    assert_eq!(res["stage"], "capture");
    let _ = fs::remove_dir_all(&root);
}

fn find_force_fixture_owners(base: &Path, dir: &Path, owners: &mut Vec<String>) {
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if path.is_dir() {
            find_force_fixture_owners(base, &path, owners);
            continue;
        }
        if path.extension().and_then(|e| e.to_str()) != Some("rs") {
            continue;
        }
        let text = fs::read_to_string(&path).unwrap().replace("\r\n", "\n");
        let compact: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if compact.contains("oracle_exe(), \"force\"")
            || compact.contains("oracle_exe(), \"fixture\"")
        {
            let rel = path
                .strip_prefix(base)
                .unwrap()
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            owners.push(rel);
        }
    }
}

#[test]
fn only_owner_constructs_force_and_fixture_commands() {
    let dir = join_rel(&repo_root(), "rust/psiv-oracle/src/sweep");
    let mut owners = Vec::new();
    find_force_fixture_owners(&dir, &dir, &mut owners);
    owners.sort();
    assert_eq!(
        owners,
        vec!["forced_cases/mod.rs"],
        "only forced_cases/mod.rs should construct force/fixture argv vectors"
    );
    assert!(!dir.join("player_capture.rs").exists());
    assert!(!dir.join("capture_route.rs").exists());
    // Negative control: a duplicate owner anywhere under the tree is caught.
    let scratch = support::temp_dir("capture-runner-owner-neg");
    fs::create_dir_all(scratch.join("sub")).unwrap();
    let dup_name = format!("{}.{}", "duplicate", "rs");
    fs::write(
        scratch.join("sub").join(&dup_name),
        "fn build() -> Vec<String> { vec![oracle_exe(), \"force\".to_owned()] }\r\n",
    )
    .unwrap();
    let mut dup_owners = Vec::new();
    find_force_fixture_owners(&scratch, &scratch, &mut dup_owners);
    assert_eq!(dup_owners, vec![format!("sub/{dup_name}")]);
    let _ = fs::remove_dir_all(&scratch);
    // Ensure `runner::extract_argv` is reachable and exported.
    type ExtractFn = fn(&Case, &Path, &Path, Option<&Value>) -> Result<Vec<String>, String>;
    let _: ExtractFn = runner::extract_argv;
}
