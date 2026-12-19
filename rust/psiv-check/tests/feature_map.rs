//! The feature map, `docs/FEATURE_MAP.md`, is a checked artifact, and the
//! guides pin neither Cargo's jobs nor its test threads (#157).
//!
//! The committed map has no problems; a rotted copy of it is named by the
//! check (`check_map` takes the map's text, so a case breaks one thing in
//! memory); the rules the check is built on hold on data built here; and the
//! check reads the change as `repo_files` lists it, so a new file nobody has
//! staged counts (issue #30), which an index-only listing would miss.
//!
//! The cases that read this repository's change need its Git history and
//! pass over a source tree without one; the documentation check runs the map
//! there (`.github/workflows/ci.yml`'s `psiv-check docs` step).

mod common;

use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::path::Path;

use common::{Repo, lines, own_checkout};
use psiv_check::feature_map::serial::{ON_PURPOSE, serial_lines, sources};
use psiv_check::feature_map::{
    self, Focused, NATIVE_DRIVERS, RUNTIME_TESTS, SOURCE, check_map, command_problems, covers,
    features, resolves, runtime_test_targets, workspace_members,
};
use psiv_check::repo_files::repo_files;

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

fn names<'a>(items: &[&'a str]) -> HashSet<&'a str> {
    items.iter().copied().collect()
}

fn members(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

/// This checkout, its change and its map's text; None without its history.
fn own() -> Option<(std::path::PathBuf, Vec<String>, String)> {
    let root = own_checkout()?;
    let files = repo_files(&root, &[]).unwrap_or_else(|error| panic!("{error}"));
    let text = fs::read_to_string(root.join(SOURCE)).unwrap_or_else(|error| panic!("{error}"));
    Some((root, files, text))
}

/// The map's problems with one replacement made in its text.
fn rotted(replace: (&str, &str)) -> Option<Vec<String>> {
    let (root, files, text) = own()?;
    let broken = text.replacen(replace.0, replace.1, 1);
    assert_ne!(text, broken, "the map no longer contains {:?}", replace.0);
    Some(check_map(&root, &files, SOURCE, &broken))
}

fn names_item(problems: &[String], item: &str) -> bool {
    problems.iter().any(|problem| problem.contains(item))
}

// ---------------------------------------------------------------- the map

#[test]
fn the_committed_map_has_no_problems() {
    let Some((root, files, _)) = own() else {
        return;
    };
    let report = feature_map::report(&root, &files, true);
    assert!(report.problems.is_empty(), "{}", report.problems.join("\n"));
}

#[test]
fn every_runtime_test_target_is_covered() {
    let Some((root, _, text)) = own() else { return };
    let listed = repo_files(&root, &[&format!("{RUNTIME_TESTS}*.rs")])
        .unwrap_or_else(|error| panic!("{error}"));
    let expected = runtime_test_targets(&listed);
    assert!(
        !expected.is_empty(),
        "no psiv-runtime integration targets found"
    );
    let (rows, _) = features(SOURCE, &text);
    let run: BTreeSet<String> = rows
        .iter()
        .flat_map(|row| row.commands())
        .flat_map(|command| Focused::parse(command).targets)
        .collect();
    assert_eq!(
        expected.difference(&run).collect::<Vec<_>>(),
        [] as [&String; 0]
    );
}

#[test]
fn every_native_driver_is_listed() {
    let Some((_, files, text)) = own() else {
        return;
    };
    let drivers: Vec<&String> = files
        .iter()
        .filter(|name| name.starts_with(NATIVE_DRIVERS))
        .collect();
    assert!(!drivers.is_empty(), "no native drivers found");
    let (rows, _) = features(SOURCE, &text);
    let tokens: Vec<&String> = rows
        .iter()
        .flat_map(|row| row.cells.iter().flat_map(|cell| &cell.code))
        .collect();
    let unlisted: Vec<&&String> = drivers
        .iter()
        .filter(|driver| !tokens.iter().any(|token| covers(token, driver)))
        .collect();
    assert!(unlisted.is_empty(), "{unlisted:?}");
}

#[test]
fn the_map_is_a_table_per_area_with_rows() {
    let root = psiv_testkit::repo_root();
    let text = fs::read_to_string(root.join(SOURCE)).unwrap_or_else(|error| panic!("{error}"));
    let (rows, problems) = features(SOURCE, &text);
    assert!(problems.is_empty(), "{problems:?}");
    assert!(rows.len() >= 40, "{} rows", rows.len());
    let unique: HashSet<&str> = rows.iter().map(|row| row.name()).collect();
    assert_eq!(unique.len(), rows.len());
}

#[test]
fn the_workspace_members_are_read_from_the_manifest() {
    let members = workspace_members(&psiv_testkit::repo_root()).unwrap_or_default();
    assert!(
        members.contains("psiv-check") && members.contains("psiv-runtime"),
        "{members:?}"
    );
}

/// The link destinations of a Markdown file of this repository.
fn link_targets(name: &str) -> Vec<String> {
    let text = fs::read_to_string(psiv_testkit::repo_root().join(name))
        .unwrap_or_else(|error| panic!("{name}: {error}"));
    pulldown_cmark::Parser::new(&text)
        .filter_map(|event| match event {
            pulldown_cmark::Event::Start(pulldown_cmark::Tag::Link { dest_url, .. }) => {
                Some(dest_url.into_string())
            }
            _ => None,
        })
        .collect()
}

#[test]
fn the_documentation_index_and_the_instructions_link_the_map() {
    assert!(link_targets("docs/README.md").contains(&"FEATURE_MAP.md".to_owned()));
    assert!(link_targets("AGENTS.md").contains(&SOURCE.to_owned()));
}

#[test]
fn the_map_stays_under_the_file_size_limit() {
    let text = fs::read_to_string(psiv_testkit::repo_root().join(SOURCE))
        .unwrap_or_else(|error| panic!("{error}"));
    assert!(text.lines().count() <= psiv_check::size::MAX_LINES);
}

// ------------------------------------------------------- negative controls

#[test]
fn renaming_a_referenced_test_target_fails_and_names_it() {
    let Some(problems) = rotted(("--test chest_slots", "--test chest_slots_renamed")) else {
        return;
    };
    assert!(
        names_item(&problems, "rust/psiv-runtime/tests/chest_slots_renamed.rs"),
        "{problems:?}"
    );
    assert!(
        names_item(&problems, "rust/psiv-runtime/tests/chest_slots.rs"),
        "{problems:?}"
    );
}

#[test]
fn a_broken_ledger_link_is_reported() {
    let Some(problems) = rotted(("field/CHESTS.md", "field/CHESTS_MOVED.md")) else {
        return;
    };
    assert!(
        names_item(&problems, "field/CHESTS_MOVED.md"),
        "{problems:?}"
    );
}

#[test]
fn a_moved_owning_path_is_reported() {
    let Some(problems) = rotted((
        "rust/psiv-core/src/chest.rs",
        "rust/psiv-core/src/chests.rs",
    )) else {
        return;
    };
    assert!(
        names_item(&problems, "rust/psiv-core/src/chests.rs"),
        "{problems:?}"
    );
}

#[test]
fn an_unlisted_native_driver_is_reported() {
    let Some(problems) = rotted((
        "campaign_presentations.json",
        "campaign_presentations_replaced.json",
    )) else {
        return;
    };
    assert!(
        names_item(&problems, "tools/native/campaign_presentations.json"),
        "{problems:?}"
    );
}

#[test]
fn a_row_github_would_pad_or_cut_is_reported() {
    let ledger = " | [Retail title and boot](scenes/TITLE_BOOT.md) |";
    let Some(short) = rotted((ledger, " |")) else {
        return;
    };
    assert!(names_item(&short, "4 cells, expected 5"), "{short:?}");
    let Some(long) = rotted((ledger, &format!("{ledger} extra |"))) else {
        return;
    };
    assert!(
        names_item(&long, "more than 5 cells, expected 5"),
        "{long:?}"
    );
}

#[test]
fn a_child_module_needs_no_row_but_a_new_target_does() {
    let Some((root, files, text)) = own() else {
        return;
    };
    let with = |extra: &str| {
        let mut files = files.clone();
        files.push(extra.to_owned());
        files.sort();
        check_map(&root, &files, SOURCE, &text)
    };
    let child = with(&format!(
        "{RUNTIME_TESTS}session_menus/negative_control_child.rs"
    ));
    assert!(child.is_empty(), "{child:?}");
    let target = with(&format!("{RUNTIME_TESTS}negative_control_target.rs"));
    assert!(
        names_item(&target, "--test negative_control_target"),
        "{target:?}"
    );
}

// ----------------------------------------------------------------- parsing

#[test]
fn only_cargo_targets_are_runtime_test_targets() {
    let files = strings(&[
        "rust/psiv-runtime/tests/session_menus.rs",
        "rust/psiv-runtime/tests/session_menus/hand_cancel.rs",
        "rust/psiv-runtime/tests/session_menus/deeper/more.rs",
        "rust/psiv-runtime/tests/suite/main.rs",
        "rust/psiv-runtime/tests/suite/helper.rs",
        "rust/psiv-runtime/tests/fixtures/data.json",
        "rust/psiv-core/tests/other.rs",
    ]);
    assert_eq!(
        runtime_test_targets(&files).into_iter().collect::<Vec<_>>(),
        ["session_menus", "suite"]
    );
}

#[test]
fn rows_are_read_from_a_table_with_the_expected_columns() {
    let text = lines(&[
        "| Feature | Owning paths | Player reach | Focused test | Ledger |",
        "| --- | --- | --- | --- | --- |",
        "| Chests | `rust/psiv-core/src/chest.rs` | Open one | `tests.test_godot` | [x](README.md) |",
    ]);
    let (rows, problems) = features("map.md", &text);
    assert!(problems.is_empty(), "{problems:?}");
    assert_eq!(rows.iter().map(|row| row.line).collect::<Vec<_>>(), [3]);
    assert_eq!(rows[0].name(), "Chests");
    assert_eq!(rows[0].commands(), ["tests.test_godot"]);
    assert_eq!(rows[0].cells[4].links, ["README.md"]);
}

#[test]
fn a_table_with_other_columns_is_a_problem_not_rows() {
    let (rows, problems) = features(
        "map.md",
        "| Feature | Paths |\n| --- | --- |\n| Chests | x |\n",
    );
    assert!(rows.is_empty());
    assert_eq!(
        problems,
        ["map.md:1: unexpected table columns: Feature | Paths"]
    );
    // A table without a Feature column is some other table.
    let (rows, problems) = features("map.md", "| Date | What |\n| --- | --- |\n| x | y |\n");
    assert!(rows.is_empty() && problems.is_empty());
}

#[test]
fn a_mismatched_header_cannot_hide_a_second_table() {
    let text = lines(&[
        "| Feature | Owning paths | Player reach | Focused test | Ledger |",
        "| --- | --- | --- | --- | --- |",
        "| First | a | b | c | d |",
        "",
        "| Feature | Owning paths | Player reach | Focused test | Ledger | Extra |",
        "| --- | --- | --- | --- | --- |",
        "| Hidden | a | b | c | d |",
        "",
        "```md",
        "| Feature | Paths |",
        "| --- |",
        "```",
    ]);
    let (rows, problems) = features("map.md", &text);
    assert_eq!(rows.len(), 1);
    assert_eq!(
        problems,
        ["map.md:5: malformed feature table header or separator"]
    );
}

#[test]
fn a_short_row_is_reported_with_its_cell_count() {
    let text = lines(&[
        "| Feature | Owning paths | Player reach | Focused test | Ledger |",
        "| --- | --- | --- | --- | --- |",
        "| Chests | `rust/psiv-core/src/chest.rs` | Open one |",
    ]);
    let (rows, problems) = features("map.md", &text);
    assert!(rows.is_empty());
    assert_eq!(problems, ["map.md:3: 3 cells, expected 5"]);
}

#[test]
fn paths_resolve_as_files_directories_and_globs() {
    let files = strings(&["docs/README.md", "rust/psiv-core/src/chest.rs"]);
    assert!(resolves("docs/README.md", &files));
    assert!(resolves("rust/psiv-core/src/", &files));
    assert!(resolves("rust/psiv-core/src", &files));
    assert!(resolves("rust/psiv-core/src/*.rs", &files));
    assert!(!resolves("rust/psiv-core/src/gone.rs", &files));
    assert!(!resolves("rust/psiv-core/src/*.py", &files));
    assert!(!resolves("rust/psiv-core/sr", &files));
    // A directory names no driver; a glob or the path itself does.
    assert!(!covers("tools/native/", "tools/native/x.gd"));
    assert!(covers("tools/native/*.gd", "tools/native/x.gd"));
    assert!(covers("tools/native/x.gd", "tools/native/x.gd"));
}

#[test]
fn commands_name_a_crate_a_target_and_a_module() {
    let names = names(&[
        "rust/psiv-core/tests/warps.rs",
        "rust/psiv-core/tests/suite/main.rs",
        "tests/test_godot.py",
    ]);
    let members = members(&["psiv-core", "psiv-runtime"]);
    let problems = |command: &str| command_problems(command, &members, &names);
    for good in [
        "cargo test --manifest-path rust/Cargo.toml -p psiv-core --test warps",
        "cargo test --manifest-path rust/Cargo.toml -p psiv-core --test suite",
        "cargo test --package=psiv-core --test=warps",
        "PYTHONPATH=. python3 -m unittest tests.test_godot",
        "python3 -m unittest -v tests.test_godot.Case.test_one -k one",
    ] {
        assert_eq!(problems(good), [] as [String; 0], "{good}");
    }
    let broken = problems("cargo test -p psiv-godot --test warps");
    assert!(
        names_item(&broken, "rust/psiv-godot/tests/warps.rs"),
        "{broken:?}"
    );
    assert!(
        names_item(&broken, "not a rust/Cargo.toml member"),
        "{broken:?}"
    );
    assert_eq!(
        problems("python3 -m unittest tests.test_gone"),
        ["no such Python test module: tests/test_gone.py"]
    );
    assert_eq!(
        problems("rust/target/debug/psiv-gate gate"),
        ["names no crate or Python module to check: rust/target/debug/psiv-gate gate"]
    );
}

#[test]
fn a_lib_filter_names_a_module_the_crate_has() {
    let names = names(&[
        "rust/psiv-godot/src/camp.rs",
        "rust/psiv-godot/src/battle/art.rs",
        "rust/psiv-godot/src/saves/mod.rs",
    ]);
    let members = members(&["psiv-godot"]);
    let base = "cargo test --manifest-path rust/Cargo.toml -p psiv-godot --lib";
    for good in [
        "camp::",
        "battle::art::",
        "camp::tests::one_test",
        "saves::",
        "nofilter",
    ] {
        let command = format!("{base} {good}");
        assert_eq!(
            command_problems(&command, &members, &names),
            [] as [String; 0],
            "{good}"
        );
    }
    let command = format!("{base} camps::");
    assert_eq!(
        command_problems(&command, &members, &names),
        ["filter names a module the crate does not have: camps::"]
    );
}

#[test]
fn a_wrapped_command_is_read_as_the_command_it_runs() {
    let focused = Focused::parse(
        "rust/target/debug/psiv-gate lock run --class build -- cargo test --manifest-path rust/Cargo.toml -ppsiv-runtime --lib pad:: -- --skip slow --exact",
    );
    assert_eq!(
        focused,
        Focused {
            crates: strings(&["psiv-runtime"]),
            filters: strings(&["pad::"]),
            ..Focused::default()
        }
    );
    // `python3 -m unittest discover -p ...` names no crate.
    assert_eq!(
        Focused::parse("python3 -m unittest discover -s tests -p 'test_*.py'"),
        Focused::default()
    );
}

#[test]
fn negative_control_a_serial_pin_is_a_problem() {
    // The pre-#157 form, jobs and threads pinned to one, each on its own.
    let names = names(&["rust/psiv-core/tests/warps.rs"]);
    let members = members(&["psiv-core"]);
    let base = "cargo test --manifest-path rust/Cargo.toml -p psiv-core --test warps";
    for command in [
        format!("CARGO_BUILD_JOBS=1 {base} -- --test-threads=1"),
        format!("CARGO_BUILD_JOBS=2 {base}"),
        format!("{base} -- --test-threads=1"),
        format!("{base} -- --test-threads 1"),
    ] {
        let problems = command_problems(&command, &members, &names);
        assert_eq!(problems.len(), 1, "{command}: {problems:?}");
        assert!(
            problems[0].contains("pins CARGO_BUILD_JOBS or --test-threads"),
            "{problems:?}"
        );
    }
}

// ------------------------------------------------------------ serial form

#[test]
fn docs_and_oracle_pin_nothing_but_the_listed_lines() {
    let Some((root, files, _)) = own() else {
        return;
    };
    let sources = sources(&root, &files);
    assert!(
        sources.len() > 100,
        "the scan read too few files to be the tree"
    );
    let (found, held) = serial_lines(&sources, &ON_PURPOSE);
    assert!(found.is_empty(), "{}", found.join("\n"));
    // A listed line that was edited or removed leaves the list, so it cannot
    // excuse another.
    let listed: BTreeSet<(String, String)> = ON_PURPOSE
        .iter()
        .map(|(path, line)| ((*path).to_owned(), (*line).to_owned()))
        .collect();
    assert_eq!(held, listed);
}

#[test]
fn negative_control_a_pin_outside_the_list_is_found() {
    // The pre-#157 docs/oracle/BATTLE_ORACLE_REPLAY.md lines, verbatim.
    let text = "CARGO_BUILD_JOBS=2 cargo test --manifest-path rust/Cargo.toml -p psiv-core \\\n    -- --test-threads=1 replay\n";
    let replay = [(
        "docs/oracle/BATTLE_ORACLE_REPLAY.md".to_owned(),
        text.to_owned(),
    )];
    assert_eq!(serial_lines(&replay, &ON_PURPOSE).0.len(), 2);
    let listed = "CARGO_BUILD_JOBS=2 cargo test --manifest-path rust/Cargo.toml --workspace";
    let sound = [(
        "docs/sound/SOUND_INTEGRATION.md".to_owned(),
        listed.to_owned(),
    )];
    assert!(serial_lines(&sound, &ON_PURPOSE).0.is_empty());
    let other = [("docs/other.md".to_owned(), listed.to_owned())];
    assert_eq!(serial_lines(&other, &ON_PURPOSE).0.len(), 1);
}

// ------------------------------------- the change, as repo_files lists it

/// A map with the five columns, one row (line 5). Its owning path and its
/// focused-test module are the fixture's unstaged new files.
const MAP: &str = "\
# Feature map

| Feature | Owning paths | Player reach | Focused test | Ledger |
| --- | --- | --- | --- | --- |
| A new feature | `rust/psiv-core/src/new.rs` | Start the build | `python3 -m unittest tests.test_new` | [docs](README.md) |
";
const NEW_OWNER: &str = "rust/psiv-core/src/new.rs";
const NEW_TESTS: &str = "tests/test_new.py";

/// A repository whose `docs/README.md` is staged and whose map, owning path
/// and test module are new files nobody has staged.
fn unstaged_fixture() -> Repo {
    let repo = Repo::new("feature map");
    repo.write("docs/README.md", "# Docs\n");
    repo.add();
    repo.write(SOURCE, MAP);
    repo.write(NEW_OWNER, "// a new module\n");
    repo.write(NEW_TESTS, "# a new test\n");
    repo
}

#[test]
fn the_map_check_reads_the_new_unstaged_files() {
    let repo = unstaged_fixture();
    let run = repo.run(&["feature-map"]);
    assert_eq!(run.code, 0, "{}", run.out);
    assert!(run.has("feature map: checked 1 rows"), "{}", run.out);
}

#[test]
fn negative_control_an_index_only_listing_misses_them() {
    // The listing a guard read before issue #30: the index, nothing unstaged.
    let repo = unstaged_fixture();
    let index: Vec<String> = repo.git(&["ls-files"]).lines().map(str::to_owned).collect();
    assert_eq!(index, ["docs/README.md"]);
    let problems = check_map(&repo.root, &index, SOURCE, MAP);
    assert!(
        names_item(
            &problems,
            &format!("owning path is not in the repository: {NEW_OWNER}")
        ),
        "{problems:?}"
    );
    assert!(
        names_item(
            &problems,
            &format!("no such Python test module: {NEW_TESTS}")
        ),
        "{problems:?}"
    );
}

#[test]
fn the_documentation_check_runs_the_map() {
    let repo = unstaged_fixture();
    repo.write(
        NEW_TESTS.replace("test_new", "test_old").as_str(),
        "# moved\n",
    );
    fs::remove_file(repo.path(NEW_TESTS)).unwrap_or_else(|error| panic!("{error}"));
    let run = repo.run(&["docs"]);
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(
        run.has(&format!(
            "{SOURCE}:5: no such Python test module: {NEW_TESTS}"
        )),
        "{}",
        run.out
    );
    assert_eq!(run.count("problem(s)"), 1, "{}", run.out);
}

#[test]
fn a_tree_without_the_map_skips_it_unless_it_is_this_repository() {
    let repo = Repo::new("no map");
    repo.write("docs/README.md", "# Docs\n");
    let run = repo.run(&["feature-map"]);
    assert_eq!(run.code, 0, "{}", run.out);
    assert!(
        run.has("feature map: skipped (no docs/FEATURE_MAP.md)"),
        "{}",
        run.out
    );
    // This repository's marker makes the map, and every ON_PURPOSE line,
    // required.
    repo.write(psiv_check::OWN_SOURCE, "// the marker\n");
    let run = repo.run(&["feature-map"]);
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(run.has("docs/FEATURE_MAP.md: missing"), "{}", run.out);
    assert!(
        run.has("ON_PURPOSE matches no line of docs/DEVELOPMENT.md"),
        "{}",
        run.out
    );
}

#[test]
fn a_ledger_must_be_a_document_of_the_change_under_docs() {
    let repo = Repo::new("ledgers");
    repo.write_all(&[
        ("docs/README.md", "# Docs\n## Section\n"),
        ("README.md", "# Root\n"),
        (NEW_OWNER, "// x\n"),
        (NEW_TESTS, "# x\n"),
    ]);
    let root: &Path = &repo.root;
    let files = repo.files();
    let with = |ledger: &str| {
        check_map(
            root,
            &files,
            SOURCE,
            &MAP.replace("[docs](README.md)", ledger),
        )
    };
    assert_eq!(with("[docs](README.md#section)"), [] as [String; 0]);
    assert_eq!(
        with("[here](#a-new-feature)"),
        ["docs/FEATURE_MAP.md:5: ledger anchor is gone: #a-new-feature"]
    );
    assert_eq!(
        with("[docs](README.md#gone)"),
        ["docs/FEATURE_MAP.md:5: ledger anchor is gone: README.md#gone"]
    );
    assert_eq!(
        with("[root](../README.md)"),
        ["docs/FEATURE_MAP.md:5: ledger link is outside docs/: ../README.md"]
    );
    assert_eq!(
        with("[up](../../x.md)"),
        ["docs/FEATURE_MAP.md:5: ledger link is outside docs/: ../../x.md"]
    );
    assert_eq!(
        with("[web](https://example.org/x.md)"),
        ["docs/FEATURE_MAP.md:5: ledger link does not resolve: https://example.org/x.md"]
    );
    assert_eq!(
        with("[dir](.)"),
        ["docs/FEATURE_MAP.md:5: ledger link does not resolve: ."]
    );
}
