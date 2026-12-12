//! The feature map, `docs/FEATURE_MAP.md`, is a checked artifact.
//!
//! The map answers, per player-facing feature, which paths own it, how a
//! player reaches it in the native build, which focused check proves it and
//! which ledger records its evidence. A map that silently rots teaches wrong
//! paths, so this check reads its tables and fails on every way they can go
//! stale:
//!
//! - a table with a `Feature` column whose columns are not the five the map
//!   defines, a row whose cell count is not five (GitHub pads a short row
//!   and drops the cells past the fifth), an empty cell, or a feature named
//!   twice;
//! - an owning path no longer of the change - the files `repo_files` lists,
//!   tracked and unstaged alike, so a new file nobody has staged counts -
//!   where a glob must still match one of them and a directory must still
//!   hold one;
//! - a focused-test command (`command`) naming a crate that is not a
//!   `rust/Cargo.toml` workspace member, a `--test` target the crate does not
//!   have, a `tests.test_x` module with no file, a filter whose module the
//!   crate's library does not have, or a jobs or test-thread pin (#157);
//! - a ledger link that no longer resolves to a file of the change, points
//!   outside `docs/`, or carries an anchor the target no longer defines;
//! - a `rust/psiv-runtime/tests/*.rs` Cargo target (a child module under a
//!   subdirectory is part of its target, not one) that no command runs, or a
//!   `tools/native/` driver no inline code in the map names. That coverage
//!   is half the map's value: a new integration target or driver fails here
//!   until its row lands beside it.
//!
//! `check_map` takes the map's text and the change's files, so a test can
//! check a rotted copy or another listing of the same tree. The guides'
//! serial form is `serial`'s.

mod command;
pub mod serial;

use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::path::Path;

use serde::Deserialize;

pub use command::{Focused, command_problems, filter_module};

use crate::Report;
use crate::docs::split_link_target;
use crate::markdown::{Cell, Document, Row, heading_slugs};
use crate::repo_files::select;
use crate::text::{dirname, fnmatch, join, normpath};

/// The map.
pub const SOURCE: &str = "docs/FEATURE_MAP.md";
/// The columns of a feature table, in order.
pub const COLUMNS: [&str; 5] = [
    "Feature",
    "Owning paths",
    "Player reach",
    "Focused test",
    "Ledger",
];
/// The Cargo manifest whose workspace members a command's crates must be.
pub const MANIFEST: &str = "rust/Cargo.toml";
/// Where every ledger lives.
const DOCS: &str = "docs/";
/// The integration targets every one of which some row must run.
pub const RUNTIME_TESTS: &str = "rust/psiv-runtime/tests/";
/// The drivers every one of which the map must name.
pub const NATIVE_DRIVERS: &str = "tools/native/";

const OWNING: usize = 1;
const FOCUSED: usize = 3;
const LEDGER: usize = 4;

/// One row of a feature table: its line and its five cells, in `COLUMNS`
/// order.
#[derive(Debug, Clone, PartialEq)]
pub struct Feature {
    pub line: usize,
    pub cells: [Cell; 5],
}

impl Feature {
    pub fn name(&self) -> &str {
        self.cells[0].text.trim()
    }

    /// The commands of its Focused test cell.
    pub fn commands(&self) -> &[String] {
        &self.cells[FOCUSED].code
    }
}

/// The feature rows of the Markdown `text` of the map `map`, and a
/// `map:line:` problem for a table that has a `Feature` column but not the
/// five `COLUMNS`, and for a row whose source does not write five cells.
pub fn features(map: &str, text: &str) -> (Vec<Feature>, Vec<String>) {
    features_of(map, text, &Document::parse(text))
}

fn features_of(map: &str, text: &str, document: &Document) -> (Vec<Feature>, Vec<String>) {
    let mut features = Vec::new();
    let mut problems = Vec::new();
    // A header and separator of different widths render as prose. In that
    // case the Markdown parser gives us no table and we would lose every
    // check on its rows. Diagnose the orphan header without parsing its rows.
    let headers: HashSet<_> = document.tables.iter().map(|t| t.head.line).collect();
    for (index, (header, separator)) in text.lines().zip(text.lines().skip(1)).enumerate() {
        let line = index + 1;
        if !headers.contains(&line)
            && !document.fenced.contains(&line)
            && header.contains('|')
            && header.split('|').any(|cell| cell.trim() == COLUMNS[0])
            && separator.contains('-')
            && separator
                .chars()
                .all(|c| c.is_whitespace() || matches!(c, '-' | ':' | '|'))
        {
            problems.push(format!(
                "{map}:{line}: malformed feature table header or separator"
            ));
        }
    }
    for table in &document.tables {
        let columns: Vec<&str> = table
            .head
            .cells
            .iter()
            .map(|cell| cell.text.trim())
            .collect();
        if columns != COLUMNS {
            if columns.contains(&COLUMNS[0]) {
                problems.push(format!(
                    "{map}:{}: unexpected table columns: {}",
                    table.head.line,
                    columns.join(" | ")
                ));
            }
            continue;
        }
        for row in &table.rows {
            match feature(row) {
                Some(found) => features.push(found),
                None => problems.push(format!(
                    "{map}:{}: {} cells, expected {}",
                    row.line,
                    if row.excess {
                        format!("more than {}", COLUMNS.len())
                    } else {
                        row.cells.len().to_string()
                    },
                    COLUMNS.len()
                )),
            }
        }
    }
    (features, problems)
}

/// `row` as a feature, when its source writes exactly the five cells.
fn feature(row: &Row) -> Option<Feature> {
    if row.excess {
        return None;
    }
    let cells: [Cell; 5] = row.cells.clone().try_into().ok()?;
    Some(Feature {
        line: row.line,
        cells,
    })
}

#[derive(Deserialize)]
struct Manifest {
    workspace: Workspace,
}

#[derive(Deserialize)]
struct Workspace {
    #[serde(default)]
    members: Vec<String>,
}

/// The `workspace.members` of `rust/Cargo.toml` at `root`, as crate
/// directory names: empty when the tree has no manifest, an error when it
/// does not parse.
pub fn workspace_members(root: &Path) -> Result<BTreeSet<String>, String> {
    let Ok(text) = fs::read_to_string(root.join(MANIFEST)) else {
        return Ok(BTreeSet::new());
    };
    let manifest: Manifest =
        toml::from_str(&text).map_err(|error| format!("{MANIFEST}: does not parse: {error}"))?;
    Ok(manifest.workspace.members.into_iter().collect())
}

/// Whether `token` is a pattern rather than one path.
fn has_glob(token: &str) -> bool {
    token.contains(['*', '?'])
}

/// Whether `token` names content of the change: a file, a directory that
/// holds one, or a glob that matches one.
pub fn resolves(token: &str, files: &[String]) -> bool {
    if has_glob(token) {
        return files.iter().any(|name| fnmatch(name, token));
    }
    !select(files, &[token]).is_empty()
}

/// Whether a map token names `path`, literally or as a glob.
pub fn covers(token: &str, path: &str) -> bool {
    token == path || (has_glob(token) && fnmatch(path, token))
}

/// The Cargo integration targets among `files` under `rust/psiv-runtime/tests/`:
/// one per `tests/<name>.rs` and per `tests/<name>/main.rs`. A deeper `.rs`
/// file is a child module of a target
/// (`rust/psiv-runtime/tests/session_menus/hand_cancel.rs` belongs to
/// `rust/psiv-runtime/tests/session_menus.rs`) and has no `--test` name of
/// its own.
pub fn runtime_test_targets(files: &[String]) -> BTreeSet<String> {
    files
        .iter()
        .filter_map(|name| name.strip_prefix(RUNTIME_TESTS))
        .filter_map(|rest| match rest.split('/').collect::<Vec<_>>()[..] {
            [file] => file.strip_suffix(".rs").map(str::to_owned),
            [target, "main.rs"] => Some(target.to_owned()),
            _ => None,
        })
        .collect()
}

/// Every way one ledger link of the map `map` (whose own anchors are
/// `slugs`) fails to resolve to a document of the change under `docs/`.
fn ledger_problem(
    root: &Path,
    map: &str,
    slugs: &HashSet<String>,
    names: &HashSet<&str>,
    link: &str,
) -> Option<String> {
    let Some((path, fragment)) = split_link_target(link) else {
        return Some(format!("ledger link does not resolve: {link}"));
    };
    if path.is_empty() {
        return (!fragment.is_empty() && !slugs.contains(&fragment))
            .then(|| format!("ledger anchor is gone: #{fragment}"));
    }
    let target = normpath(&join(dirname(map), &path));
    if target == ".." || target.starts_with("../") {
        return Some(format!("ledger link is outside {DOCS}: {link}"));
    }
    let file = root.join(&target);
    if !file.is_file() {
        return Some(format!("ledger link does not resolve: {link}"));
    }
    if !names.contains(target.as_str()) {
        return Some(format!("ledger link is not tracked: {link}"));
    }
    if !target.starts_with(DOCS) {
        return Some(format!("ledger link is outside {DOCS}: {link}"));
    }
    let anchors = fs::read_to_string(&file)
        .map(|text| heading_slugs(&text))
        .unwrap_or_default();
    (!fragment.is_empty() && !anchors.contains(&fragment))
        .then(|| format!("ledger anchor is gone: {link}"))
}

/// What one map check read.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Counts {
    pub rows: usize,
    pub commands: usize,
    pub ledgers: usize,
    pub targets: usize,
    pub drivers: usize,
}

/// The problems of the map `map` (its repository path) whose text is `text`,
/// in the tree at `root` whose change is `files`; empty when the map is true.
pub fn check_map(root: &Path, files: &[String], map: &str, text: &str) -> Vec<String> {
    check_counted(root, files, map, text).0
}

fn check_counted(root: &Path, files: &[String], map: &str, text: &str) -> (Vec<String>, Counts) {
    let names: HashSet<&str> = files.iter().map(String::as_str).collect();
    let document = Document::parse(text);
    let slugs = document.slugs();
    let (features, mut problems) = features_of(map, text, &document);
    if features.is_empty() {
        problems.push(format!(
            "{map}: no table with the expected columns: {}",
            COLUMNS.join(" | ")
        ));
    }
    let members = workspace_members(root).unwrap_or_else(|error| {
        problems.push(error);
        BTreeSet::new()
    });
    let mut counts = Counts {
        rows: features.len(),
        ..Counts::default()
    };
    let mut seen: HashSet<&str> = HashSet::new();
    let mut targets_run: HashSet<String> = HashSet::new();
    for row in &features {
        let mut problem = |message: String| problems.push(format!("{map}:{}: {message}", row.line));
        for (column, cell) in COLUMNS.iter().zip(&row.cells) {
            if cell.text.trim().is_empty() {
                problem(format!("{column} is empty"));
            }
        }
        for token in &row.cells[OWNING].code {
            if !resolves(token, files) {
                problem(format!("owning path is not in the repository: {token}"));
            }
        }
        if row.commands().is_empty() {
            problem("Focused test names no command".to_owned());
        }
        for command in row.commands() {
            counts.commands += 1;
            command_problems(command, &members, &names)
                .into_iter()
                .for_each(&mut problem);
            targets_run.extend(Focused::parse(command).targets);
        }
        let links = &row.cells[LEDGER].links;
        if links.is_empty() {
            problem("Ledger names no link".to_owned());
        }
        for link in links {
            counts.ledgers += 1;
            if let Some(found) = ledger_problem(root, map, &slugs, &names, link) {
                problem(found);
            }
        }
        if !seen.insert(row.name()) {
            problem(format!("duplicate feature row: {}", row.name()));
        }
    }
    let targets = runtime_test_targets(files);
    counts.targets = targets.len();
    for target in targets {
        if !targets_run.contains(&target) {
            problems.push(format!(
                "{map}: {RUNTIME_TESTS}{target}.rs: no row runs this target (--test {target})"
            ));
        }
    }
    let tokens: Vec<&str> = document
        .code
        .iter()
        .map(|(_, code)| code.as_str())
        .collect();
    for driver in files.iter().filter(|name| name.starts_with(NATIVE_DRIVERS)) {
        counts.drivers += 1;
        if !tokens.iter().any(|token| covers(token, driver)) {
            problems.push(format!("{map}: {driver}: no row lists this native driver"));
        }
    }
    (problems, counts)
}

/// The map check at `root` over the change's `files`, then the guides'
/// serial form. A tree without the map skips the map, unless it is this
/// repository (`own`), whose map is required.
pub fn report(root: &Path, files: &[String], own: bool) -> Report {
    let mut report = match fs::read_to_string(root.join(SOURCE)) {
        Ok(text) => {
            let (problems, counts) = check_counted(root, files, SOURCE, &text);
            Report {
                problems,
                summary: vec![format!(
                    "feature map: checked {} rows, {} focused tests and {} ledgers against {} runtime targets and {} native drivers",
                    counts.rows, counts.commands, counts.ledgers, counts.targets, counts.drivers
                )],
            }
        }
        Err(_) if own => Report {
            problems: vec![format!(
                "{SOURCE}: missing: the map is required in this repository"
            )],
            summary: vec!["feature map: missing".to_owned()],
        },
        Err(_) => Report {
            problems: Vec::new(),
            summary: vec![format!("feature map: skipped (no {SOURCE})")],
        },
    };
    let serial = serial::check(root, files, own);
    report.problems.extend(serial.problems);
    report.summary.extend(serial.summary);
    report
}
