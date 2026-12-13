//! The runner against the real pack: the same pads give the same game, a tape
//! replays to the digest it recorded, a chapter save resumes the next chapter,
//! and a broken route halts with a report that names what broke.
//!
//! Every case plays the opening academy chapter or a piece of it, which takes
//! seconds in a debug build. The whole route from New Game is `#[ignore]`d:
//!
//! ```text
//! cargo test --release -p psiv-campaign --test runner -- --ignored
//! ```
//!
//! Cases that need the pack skip with a message when `runtime-pack` is absent,
//! like the other crates' tests.

mod common;

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use psiv_campaign::driver::Driver;
use psiv_campaign::halt::HaltKind;
use psiv_campaign::replay::replay;
use psiv_campaign::route::{Chapter, Route};
use psiv_campaign::runner::{RunConfig, RunResult, run};
use psiv_campaign::start::{StartPoint, open_session};
use psiv_core::{CharId, Flag};
use psiv_runtime::tape::Tape;

use common::{MAIN_ROUTE, bin, main_text, menu_window, pack, pack_dir};

/// A run configuration saving into `save_dir`, whose guard the caller keeps
/// for as long as the run's saves are read.
fn config(
    text: &str,
    save_dir: impl Into<PathBuf>,
    until: Option<&str>,
    from: Option<&str>,
) -> RunConfig {
    RunConfig {
        route: Route::parse(text).expect("the route parses"),
        pack: pack_dir(),
        from_chapter: from.map(str::to_owned),
        until_chapter: until.map(str::to_owned),
        save_dir: save_dir.into(),
        verbose: false,
    }
}

fn mutate(text: &str, from: &str, to: &str) -> String {
    assert!(text.contains(from), "the route has no {from:?} to mutate");
    text.replacen(from, to, 1)
}

/// Chapter one, played once for the whole binary: its tape, digest and saves
/// are the reference several cases compare against.
fn academy() -> Option<&'static (RunConfig, RunResult)> {
    static ACADEMY: OnceLock<Option<(RunConfig, RunResult)>> = OnceLock::new();
    ACADEMY
        .get_or_init(|| {
            pack()?;
            // Kept: the static outlives every test that reads its saves.
            let saves = psiv_testkit::scratch_dir("runner-academy-a").keep();
            let config = config(&main_text(), saves, Some("academy"), None);
            let result = run(&config).expect("chapter one sets up");
            Some((config, result))
        })
        .as_ref()
}

/// A fresh save directory named `name` holding a copy of the academy
/// chapter's save, for a test that resumes after it. Each resuming test writes
/// its chapter saves there, never into the shared academy run's directory, so
/// tests running in parallel do not read each other's saves.
fn after_academy(name: &str) -> Option<psiv_testkit::TempDir> {
    let (first_config, result) = academy()?;
    let save = &result.chapters[0].save;
    let dir = psiv_testkit::scratch_dir(&format!("runner-{name}"));
    let copy = dir.join(
        save.strip_prefix(&first_config.save_dir)
            .expect("the academy save lies in its run's directory"),
    );
    std::fs::create_dir_all(copy.parent().expect("a chapter directory")).unwrap();
    std::fs::copy(save, &copy).unwrap();
    Some(dir)
}

#[test]
fn chapter_one_plays_through_to_motavia() {
    let Some((_, result)) = academy() else {
        return;
    };
    assert!(result.completed, "report: {:#?}", result.report);
    assert_eq!(result.chapters.len(), 1);
    assert_eq!(result.chapters[0].id, "academy");
    assert!(result.chapters[0].save.is_file(), "the chapter save exists");
    assert!(result.tape.pads.len() > 10_000, "a real chapter of frames");
    assert!(
        result.battles.iter().any(|b| b.kind == "event"),
        "Igglanova's scripted battle was fought"
    );
}

/// The determinism contract: same route, same pack, same pads, same game.
#[test]
fn chapter_one_twice_gives_identical_tapes_digests_and_saves() {
    let Some((_, first)) = academy() else {
        return;
    };
    let saves = psiv_testkit::scratch_dir("runner-academy-b");
    let second = run(&config(&main_text(), &saves, Some("academy"), None)).unwrap();
    assert!(second.completed);
    assert_eq!(first.tape, second.tape, "identical tapes");
    assert_eq!(first.digest, second.digest, "identical final-state digests");
    let a = std::fs::read(&first.chapters[0].save).unwrap();
    let b = std::fs::read(&second.chapters[0].save).unwrap();
    assert_eq!(a, b, "identical chapter saves");
}

#[test]
fn replaying_a_recorded_tape_reproduces_its_digest() {
    let Some((_, result)) = academy() else {
        return;
    };
    let text = result.tape.render();
    let tape = Tape::parse(&text).expect("a rendered tape parses");
    assert_eq!(tape, result.tape);
    let replayed = replay(pack_dir().as_path(), &tape, None).expect("replay sets up");
    assert_eq!(replayed.frames, result.tape.pads.len() as u64);
    assert_eq!(replayed.digest, result.digest);
    assert!(replayed.faults.is_empty(), "{:?}", replayed.faults);
}

/// A chapter starts from the save the chapter before it ended on, and its tape
/// replays from that save to the same digest.
#[test]
fn a_chapter_save_resumes_the_next_chapter_and_its_tape_replays() {
    let Some(save_dir) = after_academy("holt-resume") else {
        return;
    };
    let resume = config(&main_text(), &save_dir, Some("holt"), Some("holt"));
    let result = run(&resume).expect("holt sets up from the academy save");
    assert!(result.completed, "report: {:#?}", result.report);
    assert_eq!(result.chapters[0].id, "holt");
    let save = psiv_campaign::runner::chapter_save_file(&save_dir, 0, &resume.route.chapters[0]);
    let replayed =
        replay(pack_dir().as_path(), &result.tape, Some(&save)).expect("replay from the save");
    assert_eq!(replayed.digest, result.digest);
    // The tape names its save: the wrong file is refused.
    let other = result.chapters[0].save.clone();
    assert!(replay(pack_dir().as_path(), &result.tape, Some(&other)).is_err());
    assert!(replay(pack_dir().as_path(), &result.tape, None).is_err());
}

#[test]
fn a_chapter_without_its_predecessors_save_is_a_setup_error() {
    if pack().is_none() {
        return;
    }
    let no_saves = psiv_testkit::scratch_dir("runner-no-saves");
    let missing = config(&main_text(), &no_saves, Some("holt"), Some("holt"));
    let error = run(&missing).unwrap_err();
    assert!(error.0.contains("does not exist"), "{error}");
    let unknown_saves = psiv_testkit::scratch_dir("runner-unknown");
    let unknown = config(&main_text(), &unknown_saves, Some("nowhere"), None);
    let error = run(&unknown).unwrap_err();
    assert!(error.0.contains("nowhere"), "{error}");
}

/// Negative control: an object index the map does not have halts the run at
/// that objective, with a report that names it.
#[test]
fn a_wrong_object_index_halts_naming_the_objective() {
    if pack().is_none() {
        return;
    }
    let text = mutate(
        &main_text(),
        "{\"do\": \"talk\", \"npc\": 0, \"note\": \"principal: face Up, Action\"}",
        "{\"do\": \"talk\", \"npc\": 77, \"note\": \"principal: face Up, Action\"}",
    );
    let saves = psiv_testkit::scratch_dir("runner-bad-npc");
    let result = run(&config(&text, &saves, Some("academy"), None)).unwrap();
    assert!(!result.completed);
    let report = result.report.expect("a halt writes a report");
    assert_eq!(report["chapter"], "academy");
    assert_eq!(report["objective_index"], 4);
    assert_eq!(report["objective_kind"], "talk");
    assert_eq!(report["halt"]["kind"], "wrong_object");
    assert!(
        report["halt"]["detail"]
            .as_str()
            .unwrap()
            .contains("object 77 does not exist"),
        "{report}"
    );
    for key in [
        "frame", "map", "cell", "mode", "party", "money", "events", "view",
    ] {
        assert!(report.get(key).is_some(), "the report holds {key}");
    }
    assert_eq!(report["party"][0]["name"], "Alys");
    assert!(report["events"].as_array().unwrap().len() <= 50);
    // A halted run still replays to the state it halted in.
    let replayed = replay(pack_dir().as_path(), &result.tape, None).unwrap();
    assert_eq!(replayed.digest, result.digest);
}

/// Negative control: an `expect` that cannot hold halts at that objective.
#[test]
fn an_expectation_that_cannot_hold_halts_at_that_objective() {
    if pack().is_none() {
        return;
    }
    let text = mutate(
        &main_text(),
        "{\"do\": \"expect\", \"flags_set\": [\"event:0x8\"], \"map\": 19,",
        "{\"do\": \"expect\", \"flags_set\": [\"event:0x8\", \"event:0x1ff\"], \"map\": 19,",
    );
    let saves = psiv_testkit::scratch_dir("runner-bad-expect");
    let result = run(&config(&text, &saves, Some("academy"), None)).unwrap();
    let report = result.report.expect("a halt writes a report");
    assert_eq!(report["objective_index"], 1);
    assert_eq!(report["objective_kind"], "expect");
    assert_eq!(report["halt"]["kind"], "expect_failed");
    let detail = report["halt"]["detail"].as_str().unwrap();
    assert!(detail.contains("event:0x1ff"), "{detail}");
    assert!(
        !detail.contains("event:0x8 "),
        "the clause that held is not blamed: {detail}"
    );
}

/// Negative control: the route's last claim, the ending's final Start gate,
/// fails anywhere the ending has not reached it.
#[test]
fn an_ending_gate_claim_before_the_ending_halts() {
    if pack().is_none() {
        return;
    }
    let text = mutate(
        &main_text(),
        "{\"do\": \"expect\", \"flags_set\": [\"event:0x8\"], \"map\": 19,",
        "{\"do\": \"expect\", \"ending_gate\": true, \"flags_set\": [\"event:0x8\"], \"map\": 19,",
    );
    let saves = psiv_testkit::scratch_dir("runner-bad-ending-gate");
    let result = run(&config(&text, &saves, Some("academy"), None)).unwrap();
    let report = result.report.expect("a halt writes a report");
    assert_eq!(report["objective_index"], 1);
    assert_eq!(report["halt"]["kind"], "expect_failed");
    let detail = report["halt"]["detail"].as_str().unwrap();
    assert!(detail.contains("final Start gate is not up"), "{detail}");
}

/// Negative control: a target the planner cannot reach halts as unreachable.
#[test]
fn an_unreachable_target_halts_as_unreachable() {
    if pack().is_none() {
        return;
    }
    let text = mutate(
        &main_text(),
        "{\"do\": \"go_to\", \"map\": 19, \"cell\": [38, 17],",
        "{\"do\": \"go_to\", \"map\": 19, \"cell\": [0, 0],",
    );
    let saves = psiv_testkit::scratch_dir("runner-bad-cell");
    let result = run(&config(&text, &saves, Some("academy"), None)).unwrap();
    let report = result.report.expect("a halt writes a report");
    assert_eq!(report["objective_index"], 0);
    assert_eq!(report["halt"]["kind"], "unreachable");
}

/// Negative control: the frame budget is a halt, not a hang.
#[test]
fn an_exhausted_frame_budget_halts() {
    if pack().is_none() {
        return;
    }
    let (session, _) = open_session(pack_dir().as_path(), &StartPoint::NewGame).unwrap();
    let mut driver = Driver::new(session, None);
    driver.set_budget(10);
    let halt = driver.neutral(50).unwrap_err();
    assert_eq!(halt.kind, HaltKind::BudgetExhausted);
    assert_eq!(
        driver.frames(),
        10,
        "the budget stops the tape at 10 frames"
    );
}

/// A one-chapter shopping trip after the academy: the route file's controllers
/// the main route never needs (`sell`, `use_item`, an explicit `use_technique`)
/// walk the same menus.
fn shop_trip(objectives: &str) -> Route {
    let mut route = Route::parse(&main_text()).unwrap();
    route.chapters.truncate(1);
    let chapter = format!(
        r#"{{"id": "item-shop", "title": "Piata item shop", "source": "tests/runner.rs",
            "random_battle_policy": "default",
            "objectives": [
              {{"do": "go_to_map", "map": 27}},
              {{"do": "go_to", "map": 27, "cell": [33, 32]}},
              {objectives}
            ]}}"#
    );
    route
        .chapters
        .push(serde_json::from_str::<Chapter>(&chapter).expect("the chapter parses"));
    route
}

/// Runs [`shop_trip`] from the academy save in its own save directory `name`:
/// the result and the guard of the directory its saves are in.
fn shop_trip_result(name: &str, objectives: &str) -> Option<(RunResult, psiv_testkit::TempDir)> {
    let save_dir = after_academy(name)?;
    let config = RunConfig {
        route: shop_trip(objectives),
        pack: pack_dir(),
        from_chapter: Some("item-shop".to_owned()),
        until_chapter: Some("item-shop".to_owned()),
        save_dir: save_dir.to_path_buf(),
        verbose: false,
    };
    let result = run(&config).expect("the trip sets up from the academy save");
    Some((result, save_dir))
}

/// The party member the academy chapter left furthest below full HP. Which
/// one depends on the chapter's battles, so the trip asks the save rather
/// than naming one: RES on a member at full HP does nothing, and the trip
/// halts on that.
fn most_hurt_after_academy() -> Option<String> {
    let (_, result) = academy()?;
    let save = result.chapters[0].save.clone();
    let (session, _) = open_session(pack_dir().as_path(), &StartPoint::Save(save)).unwrap();
    let party = session.runtime().camp_state().party;
    let member = party
        .iter()
        .max_by_key(|member| member.max_hp - member.current_hp)
        .expect("a party");
    assert!(
        member.current_hp < member.max_hp,
        "the academy left nobody to heal: {:?}",
        party
            .iter()
            .map(|m| (&m.name, m.current_hp, m.max_hp))
            .collect::<Vec<_>>()
    );
    Some(member.name.clone())
}

#[test]
fn the_item_shop_buys_sells_and_the_camp_uses_what_was_bought() {
    let Some(hurt) = most_hurt_after_academy() else {
        return;
    };
    let Some((result, _saves)) = shop_trip_result(
        "shop-buy-sell-use",
        &format!(
            r#"{{"do": "buy", "item": "MONOMATE", "count": 2, "face": "up"}},
           {{"do": "sell", "item": "MONOMATE", "face": "up"}},
           {{"do": "use_technique", "caster": "Hahn", "technique": "RES", "target": "{hurt}"}},
           {{"do": "use_item", "item": "MONOMATE", "target": "{hurt}"}}"#
        ),
    ) else {
        return;
    };
    assert!(result.completed, "report: {:#?}", result.report);
}

/// Negative control for the trip above: two bought, one sold, one used leaves
/// none, and asking the pack for a second use halts naming what the pack holds.
#[test]
fn using_an_item_the_pack_no_longer_holds_halts() {
    let Some((result, _saves)) = shop_trip_result(
        "shop-use-twice",
        r#"{"do": "buy", "item": "MONOMATE", "count": 2, "face": "up"},
           {"do": "sell", "item": "MONOMATE", "face": "up"},
           {"do": "use_item", "item": "MONOMATE", "target": "Alys"},
           {"do": "use_item", "item": "MONOMATE", "target": "Alys"}"#,
    ) else {
        return;
    };
    let report = result.report.expect("the second use halts");
    assert_eq!(report["objective_kind"], "use_item");
    assert_eq!(report["objective_index"], 5);
    assert_eq!(report["halt"]["kind"], "menu_entry_missing");
    assert!(
        report["halt"]["detail"]
            .as_str()
            .unwrap()
            .contains("MONOMATE"),
        "{report}"
    );
}

/// The opening-item policy (`psycho_wand_then_win`'s type) over a pack that
/// holds an item, bought at the Piata shop as a player does: the first actor
/// of the first command round takes ITEM and the rest fight; the next round
/// and the next battle start from the party policy. Negative controls: an
/// enemy-only ambush round, a random encounter and a pack without the item.
#[test]
fn the_first_actor_of_a_scripted_battle_opens_with_the_item() {
    use psiv_campaign::policy::{Intent, Policy};
    use psiv_campaign::policy_opening::OpeningItemPolicy;

    let Some((result, _saves)) = shop_trip_result(
        "shop-opening",
        r#"{"do": "buy", "item": "MONOMATE", "count": 1, "face": "up"}"#,
    ) else {
        return;
    };
    assert!(result.completed, "report: {:#?}", result.report);
    let save = result.chapters.last().expect("the trip saved").save.clone();
    let (session, _) = open_session(pack_dir().as_path(), &StartPoint::Save(save)).unwrap();
    let runtime = session.runtime();
    let item = runtime
        .battle_items()
        .find(|item| item.name == "MONOMATE")
        .expect("MONOMATE has battle data");
    assert!(runtime.game().inventory().contains(item.id));
    let opening = Intent::Item {
        name: item.name.clone(),
        target: None,
    };

    let mut policy = OpeningItemPolicy::new("test_opening", item.id);
    policy.battle_begins(true);
    policy.end_round();
    assert_eq!(
        policy.choose(&menu_window(1), runtime),
        opening,
        "an ambush round with no command window cannot spend the opening"
    );
    assert_eq!(policy.choose(&menu_window(1), runtime), opening);
    assert_eq!(
        policy.choose(&menu_window(1), runtime),
        opening,
        "the same actor's window reopens on the same choice"
    );
    assert_eq!(
        policy.choose(&menu_window(2), runtime),
        Intent::ATTACK,
        "the opening is spent: everyone else fights"
    );
    policy.end_round();
    assert_eq!(policy.choose(&menu_window(1), runtime), Intent::ATTACK);
    policy.battle_begins(true);
    assert_eq!(
        policy.choose(&menu_window(1), runtime),
        opening,
        "the next scripted battle opens again"
    );

    let mut random = OpeningItemPolicy::new("test_opening", item.id);
    random.battle_begins(false);
    assert_eq!(random.choose(&menu_window(1), runtime), Intent::ATTACK);
    let mut missing = OpeningItemPolicy::new("test_opening", 0xFE);
    missing.battle_begins(true);
    assert_eq!(missing.choose(&menu_window(1), runtime), Intent::ATTACK);
}

/// The exit statuses: 2 halted with a report, 1 a setup error, 0 completed.
#[test]
fn run_exits_two_when_halted_one_on_setup_errors_and_zero_when_done() {
    if pack().is_none() {
        return;
    }
    let broken = mutate(
        &main_text(),
        "{\"do\": \"talk\", \"npc\": 0, \"note\": \"principal: face Up, Action\"}",
        "{\"do\": \"talk\", \"npc\": 77, \"note\": \"principal: face Up, Action\"}",
    );
    let dir = psiv_testkit::scratch_dir("runner-cli");
    let route = dir.join("broken.json");
    std::fs::write(&route, broken).unwrap();
    let report = dir.join("report.json");
    let tape = dir.join("broken.tape");
    let halted = bin()
        .arg("run")
        .arg(&route)
        .args(["--until-chapter", "academy", "--save-dir"])
        .arg(dir.join("saves"))
        .arg("--report")
        .arg(&report)
        .arg("--tape")
        .arg(&tape)
        .output()
        .unwrap();
    assert_eq!(halted.status.code(), Some(2));
    let text = std::fs::read_to_string(&report).expect("the report is written");
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(json["objective_index"], 4);
    assert_eq!(json["halt"]["kind"], "wrong_object");
    let said = String::from_utf8_lossy(&halted.stdout);
    assert!(
        said.contains("HALTED in chapter academy at objective 4"),
        "{said}"
    );
    // The tape it wrote replays through the binary to the digest it printed.
    let digest = said
        .lines()
        .find_map(|l| l.split("digest ").nth(1))
        .expect("the run prints a digest")
        .trim()
        .to_owned();
    let replayed = bin().arg("replay").arg(&tape).output().unwrap();
    assert_eq!(replayed.status.code(), Some(0));
    assert!(
        String::from_utf8_lossy(&replayed.stdout).contains(&digest),
        "{}",
        String::from_utf8_lossy(&replayed.stdout)
    );

    let usage = bin().arg("run").output().unwrap();
    assert_eq!(usage.status.code(), Some(1));
    let missing = bin().args(["run", "no-such-route.json"]).output().unwrap();
    assert_eq!(missing.status.code(), Some(1));
    let chapter = bin()
        .arg("run")
        .arg(MAIN_ROUTE)
        .args(["--until-chapter", "no-such-chapter"])
        .output()
        .unwrap();
    assert_eq!(chapter.status.code(), Some(1));
    assert_eq!(bin().arg("replay").output().unwrap().status.code(), Some(1));
    let policy = mutate(
        &main_text(),
        "\"random_battle_policy\": \"attack_all\"",
        "\"random_battle_policy\": \"berserk\"",
    );
    let policy_route = dir.join("policy.json");
    std::fs::write(&policy_route, policy).unwrap();
    let unknown = bin().arg("run").arg(&policy_route).output().unwrap();
    assert_eq!(unknown.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&unknown.stderr).contains("berserk"));
}

/// The boundary the runner is built against: it plays through
/// `Session::frame` and reads views. It never takes the session's mutable
/// runtime, and the only runtime mutators it names are the two the title would
/// call to build a game (in `start.rs`, before the runtime becomes a session).
#[test]
fn the_runner_reaches_no_runtime_mutator() {
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    check_runtime_access(&src, &src);
}

fn check_runtime_access(src: &Path, dir: &Path) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if entry.file_type().unwrap().is_dir() {
            check_runtime_access(src, &path);
            continue;
        }
        let relative = path.strip_prefix(src).unwrap();
        let name = relative.display();
        let text = std::fs::read_to_string(&path).unwrap();
        // The needles are assembled so this file does not match itself.
        let runtime_mut = ["runtime", "_mut"].concat();
        assert!(
            !text.contains(&runtime_mut),
            "{name} reaches the session's mutable runtime"
        );
        if relative != Path::new("start.rs") {
            for needle in ["enable_battles(", "start_event(", "from_save(", "new_game("] {
                assert!(
                    !text.contains(needle),
                    "{name} calls {needle}: construction belongs to start.rs"
                );
            }
        }
    }
}

#[test]
#[should_panic(expected = "start.rs calls new_game(")]
fn a_nested_start_module_cannot_construct_a_game() {
    let src = psiv_testkit::scratch_dir("runner-source");
    let nested = src.join("nested");
    std::fs::create_dir(&nested).unwrap();
    std::fs::write(nested.join("start.rs"), "game.new_game()").unwrap();
    check_runtime_access(&src, &src);
}

/// Chapter one's save, read back by the `inspect` subcommand: position, party
/// with equipment and flags come out of the runtime's own views.
#[test]
fn inspect_reads_a_chapter_save_and_refuses_a_missing_one() {
    let Some((_, result)) = academy() else {
        return;
    };
    let out = bin()
        .arg("inspect")
        .arg(&result.chapters[0].save)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("map 0x0 "), "{text}");
    for line in [
        "party 0 Alys L7",
        "status 0x",
        "wears",
        "  skills [",
        "techniques [",
        "inventory",
        "event flags",
    ] {
        assert!(text.contains(line), "{line}: {text}");
    }
    let missing = bin()
        .args(["inspect", "no-such-file.sram"])
        .output()
        .unwrap();
    assert_eq!(missing.status.code(), Some(1));
}

/// A scene that asks a question on arrival (Chaz's house offers a rest) ends the
/// walk with the prompt open, and the next objective answers it. Negative
/// control: with the `answer` replaced the next objective halts on the open
/// prompt instead of walking through it.
#[test]
#[ignore = "plays the route to Aiedo: cargo test --release -p psiv-campaign --test runner -- --ignored"]
fn an_arrival_prompt_is_the_next_objectives_to_answer() {
    if pack().is_none() {
        return;
    }
    let text = main_text();
    let ok_saves = psiv_testkit::scratch_dir("runner-chaz-prompt");
    let ok = run(&config(&text, &ok_saves, Some("aiedo-chaz-house"), None)).unwrap();
    assert!(ok.completed, "report: {:#?}", ok.report);
    let broken = mutate(
        &text,
        "{\"do\": \"answer\", \"yes\": true, \"note\": \"yes: RecoverStats",
        "{\"do\": \"expect\", \"map\": 94, \"note\": \"yes: RecoverStats",
    );
    let halted_saves = psiv_testkit::scratch_dir("runner-chaz-no-answer");
    let halted = run(&config(
        &broken,
        &halted_saves,
        Some("aiedo-chaz-house"),
        None,
    ))
    .unwrap();
    assert!(!halted.completed);
    let report = halted.report.expect("a halt writes a report");
    assert_eq!(report["chapter"], "aiedo-chaz-house");
    assert_eq!(report["halt"]["kind"], "unexpected_state");
    assert!(
        report["halt"]["detail"]
            .as_str()
            .unwrap()
            .contains("yes/no prompt"),
        "{report}"
    );
}

/// The whole route from New Game to Zio's defeat, the Mota Spaceport, Zelan,
/// the sabotage and the crash landing to Raja Temple on Dezolis, Tyler's grave,
/// Landale, Kuran, the defeat of Dark Force 1, Meese, the trees, the Esper
/// Mansion, the Gumbious Temple, the Air Castle, Lashiec and the Garuberk Tower
/// to the defeat of Dark Force 2, pads only. The Zio chapter makes an ordinary
/// SAVE; a new Session reads it, and replaying the tape in another Session
/// reaches the same digest.
#[test]
#[ignore = "plays the whole route: cargo test --release -p psiv-campaign --test runner -- --ignored"]
fn the_whole_route_defeats_zio_saves_and_replays() {
    if pack().is_none() {
        return;
    }
    let saves = psiv_testkit::scratch_dir("runner-whole-route");
    let config = config(&main_text(), &saves, None, None);
    let result = run(&config).expect("the route sets up");
    let done: Vec<&str> = result.chapters.iter().map(|c| c.id.as_str()).collect();
    assert!(result.completed, "route halted: {:#?}", result.report);
    // Every chapter of the route ran, in its order: the checks below name the
    // chapters they read, so a route that grows keeps this test current.
    let route_ids: Vec<&str> = config
        .route
        .chapters
        .iter()
        .map(|c| c.id.as_str())
        .collect();
    assert_eq!(done, route_ids);
    let save_of = |id: &str| {
        let chapter = result
            .chapters
            .iter()
            .find(|c| c.id == id)
            .expect("the chapter ran");
        assert!(
            chapter.save.is_file(),
            "the runner wrote its read-only snapshot of {id}"
        );
        chapter.save.clone()
    };
    // The spaceport chapter ends in Zelan: the ship's destination menu opened on
    // the Mota Spaceport's boarding row, `World_Index` 3 was picked with the
    // pad, and the flight landed on loc_64B5A's Zelan row (RUNNER_LOG M23, commit 0faa91b^).
    let (at_zelan, _) = open_session(
        pack_dir().as_path(),
        &StartPoint::Save(save_of("mota-spaceport")),
    )
    .unwrap();
    assert_eq!(at_zelan.runtime().map_id().0, 0x18D);
    assert_eq!(at_zelan.runtime().world_index(), 3);
    let cell = psiv_campaign::driver::standing_cell(at_zelan.runtime());
    assert_eq!((cell.x, cell.y), (31, 46));
    // The route ends at first control on Dezolis: Raja Temple's `$14C`, the
    // exit's foot, with the five-member party, the crash landing's flags and
    // `World_Index` 1 (`ps4.asm:155847`). Beyond it the exit's trigger event
    // `$43` plays in the next chapter (RUNNER_LOG_DEZOLIS H28, commit 0faa91b^).
    let (on_dezolis, _) = open_session(
        pack_dir().as_path(),
        &StartPoint::Save(save_of("dezolis-first-control")),
    )
    .unwrap();
    assert_eq!(on_dezolis.runtime().map_id().0, 0x14C);
    assert_eq!(on_dezolis.runtime().world_index(), 1);
    let cell = psiv_campaign::driver::standing_cell(on_dezolis.runtime());
    assert_eq!((cell.x, cell.y), (95, 37));
    let dezolis_game = on_dezolis.runtime().game();
    assert_eq!(dezolis_game.party_members().len(), 5);
    for flag in [0x70, 0x71, 0x72, 0x85, 0x88] {
        assert!(
            dezolis_game.is_set(Flag::event(flag)),
            "event flag {flag:#x}"
        );
    }
    assert!(
        !dezolis_game.is_set(Flag::event(0x80)),
        "Snowstorm is still clear: the exit's event has not run"
    );
    // The next chapter walks out through the exit: `Event_OutsideRajaTemple`
    // (`$43`) played and set Snowstorm, and the party stands where it arrived.
    let (outside, _) = open_session(
        pack_dir().as_path(),
        &StartPoint::Save(save_of("dezolis-outside-raja-temple")),
    )
    .unwrap();
    assert_eq!(outside.runtime().map_id().0, 0x001);
    assert!(outside.runtime().game().is_set(Flag::event(0x80)));
    // Gyuna's space-ship answer set `$81`; the grave's flag is still clear.
    let (pub_, _) = open_session(
        pack_dir().as_path(),
        &StartPoint::Save(save_of("dezolis-gyuna")),
    )
    .unwrap();
    assert_eq!(pub_.runtime().map_id().0, 0x14A);
    assert!(pub_.runtime().game().is_set(Flag::event(0x81)));
    assert!(!pub_.runtime().game().is_set(Flag::event(0x84)));
    // Tyler's grave opened (`$84`) and the stairs led to the Hangar (`$15F`).
    let (hangar, _) = open_session(
        pack_dir().as_path(),
        &StartPoint::Save(save_of("dezolis-tyler-grave")),
    )
    .unwrap();
    assert_eq!(hangar.runtime().map_id().0, 0x15F);
    for flag in [0x81, 0x84] {
        assert!(
            hangar.runtime().game().is_set(Flag::event(flag)),
            "{flag:#x}"
        );
    }
    // Landale: the spaceport rose on the live map and the party stands on
    // Dezolis by its door with `$82` set (RUNNER_LOG_KURAN C6-1, commit 0faa91b^).
    let (landale, _) = open_session(
        pack_dir().as_path(),
        &StartPoint::Save(save_of("dezolis-landale")),
    )
    .unwrap();
    assert_eq!(landale.runtime().map_id().0, 0x001);
    assert!(landale.runtime().game().is_set(Flag::event(0x82)));
    // Kuran: the flight wrote `World_Index` 4 and `Event_KuranArrival` set `$86`.
    let (kuran, _) = open_session(
        pack_dir().as_path(),
        &StartPoint::Save(save_of("kuran-arrival")),
    )
    .unwrap();
    assert_eq!(kuran.runtime().map_id().0, 0x190);
    assert_eq!(kuran.runtime().world_index(), 4);
    assert!(kuran.runtime().game().is_set(Flag::event(0x86)));
    // The elevator chain ends on F3 with Dark Force 1 still ahead.
    let (third_floor, _) = open_session(
        pack_dir().as_path(),
        &StartPoint::Save(save_of("kuran-elevators")),
    )
    .unwrap();
    assert_eq!(third_floor.runtime().map_id().0, 0x198);
    assert!(!third_floor.runtime().game().is_set(Flag::event(0x83)));
    // Dark Force 1 fell: the cutscene put the party on Zelan F1 with the Ice
    // Digger, `$83` and `$89` set, all five members on the roster.
    let (zelan, _) = open_session(
        pack_dir().as_path(),
        &StartPoint::Save(save_of("kuran-dark-force-1")),
    )
    .unwrap();
    assert_eq!(zelan.runtime().map_id().0, 0x18E);
    let defeated = zelan.runtime().game();
    assert_eq!(defeated.party_members().len(), 5);
    for flag in [0x83, 0x89] {
        assert!(defeated.is_set(Flag::event(flag)), "{flag:#x}");
    }
    assert!(defeated.inventory().contains(0x97), "the Ice Digger");
    assert!(
        !defeated.inventory().contains(0x9A),
        "the Canceller is gone"
    );
    // Raja fell sick in Meese's clinic (`$94`) and left the party.
    let (clinic, _) = open_session(
        pack_dir().as_path(),
        &StartPoint::Save(save_of("meese-raja-sick")),
    )
    .unwrap();
    assert_eq!(clinic.runtime().map_id().0, 0x134);
    assert!(clinic.runtime().game().is_set(Flag::event(0x94)));
    assert_eq!(clinic.runtime().game().party_members().len(), 4);
    // The trees were fought and Kyra joined in slot 5 (`$95`, `$A0`).
    let (kyra, _) = open_session(
        pack_dir().as_path(),
        &StartPoint::Save(save_of("dezolis-saving-kyra")),
    )
    .unwrap();
    assert!(kyra.runtime().game().party_members().contains(&CharId(9)));
    for flag in [0x94, 0x95, 0xA0] {
        assert!(kyra.runtime().game().is_set(Flag::event(flag)), "{flag:#x}");
    }
    // The Esper guards gave way (`$96`) and Rune is Lutz (`$97`).
    let (sanctuary, _) = open_session(
        pack_dir().as_path(),
        &StartPoint::Save(save_of("esper-inner-sanctuary")),
    )
    .unwrap();
    assert_eq!(sanctuary.runtime().map_id().0, 0x16F);
    for flag in [0x96, 0x97] {
        assert!(
            sanctuary.runtime().game().is_set(Flag::event(flag)),
            "{flag:#x}"
        );
    }
    // The torch was stolen (`$98`), the Air Castle found (`$99`) and entered
    // (`$9F`).
    let (castle, _) = open_session(
        pack_dir().as_path(),
        &StartPoint::Save(save_of("air-castle-arrival")),
    )
    .unwrap();
    assert_eq!(castle.runtime().map_id().0, 0x171);
    assert_eq!(castle.runtime().world_index(), 5);
    for flag in [0x98, 0x99, 0x9F] {
        assert!(
            castle.runtime().game().is_set(Flag::event(flag)),
            "{flag:#x}"
        );
    }
    // Lashiec fell (`$A6`, `$9B`) and the party holds the Eclipse Torch.
    let (torch, _) = open_session(
        pack_dir().as_path(),
        &StartPoint::Save(save_of("air-castle-lashiec")),
    )
    .unwrap();
    for flag in [0xA6, 0x9B] {
        assert!(
            torch.runtime().game().is_set(Flag::event(flag)),
            "{flag:#x}"
        );
    }
    // Dark Force 2 fell (`$9E`, `$A1`): the party stands on Dezolis without
    // Kyra.
    let (cleared, _) = open_session(
        pack_dir().as_path(),
        &StartPoint::Save(save_of("garuberk-dark-force-2")),
    )
    .unwrap();
    assert_eq!(cleared.runtime().map_id().0, 0x001);
    let after = cleared.runtime().game();
    assert!(!after.party_members().contains(&CharId(9)), "Kyra left");
    for flag in [0x9E, 0xA1] {
        assert!(after.is_set(Flag::event(flag)), "{flag:#x}");
    }
    // Every later world transition (#126): the chapter whose save first stands
    // on the new world, the map it stands on and the `World_Index` the
    // cartridge wrote there. The destination menu writes the chosen row
    // (`ps4.asm:133677`, `:155599` in Sabotage's copy); the scenes write
    // `Cutscene_CrashLaanding` 1 (`:155847`), `Cutscene_DarkForce1Defeated` 3
    // (`:156396`), the Eclipse Torch's return 1 (`:156940`),
    // `Cutscene_GumbiousBishop` 0 (`:157065`) and `Cutscene_Reunion` 0
    // (`:157791`). `psiv-runtime/tests/world_index_writes.rs` holds that list to the
    // disassembly.
    for (chapter, map, world) in [
        ("mota-spaceport", 0x18D, 3),
        ("zelan-sabotage", 0x14C, 1),
        ("kuran-arrival", 0x190, 4),
        ("kuran-dark-force-1", 0x18E, 3),
        ("dezolis-ice-digger", 0x001, 1),
        ("air-castle-arrival", 0x171, 5),
        ("air-castle-lashiec", 0x162, 1),
        ("gumbious-bishop", 0x0BF, 0),
        ("le-roof-meeting", 0x0F0, 2),
        ("le-roof-again", 0x0D4, 1),
        ("reunion", 0x0BF, 0),
        ("anger-tower-top", 0x0FE, 2),
        ("rykros-departure", 0x0BF, 0),
    ] {
        let (session, _) =
            open_session(pack_dir().as_path(), &StartPoint::Save(save_of(chapter))).unwrap();
        assert_eq!(session.runtime().map_id().0, map, "{chapter}'s map");
        assert_eq!(session.runtime().world_index(), world, "{chapter}'s world");
    }
    let pad_save = config.save_dir.join("route/slot_1.sram");
    assert!(
        pad_save.is_file(),
        "the last chapter's pad SAVE wrote the separate route slot"
    );
    let (loaded, _) = open_session(pack_dir().as_path(), &StartPoint::Save(pad_save)).unwrap();
    let game = loaded.runtime().game();
    assert_eq!(loaded.runtime().map_id().0, 0);
    assert_eq!(game.party_members(), [CharId(0), CharId(5), CharId(3)]);
    assert!(game.roster().get(CharId(0)).unwrap().curr_hp > 0);
    for flag in [0x65, 0x68, 0x66, 0x61] {
        assert!(game.is_set(Flag::event(flag)), "event flag {flag:#x}");
    }
    let replayed = replay(pack_dir().as_path(), &result.tape, None).unwrap();
    assert_eq!(replayed.digest, result.digest);
    assert!(
        replayed.faults.is_empty(),
        "replay faults: {:#?}",
        replayed.faults
    );
}
