//! A focused-test command, read from its shell words: the Cargo packages,
//! test targets and test filters it names, the Python test modules a
//! `python3 -m unittest` runs, and whether it pins Cargo's jobs or test
//! threads.
//!
//! A command that runs another after a `--` (`rust/target/debug/psiv-gate lock
//! run --class build -- cargo test ...`) is read as the command it runs.

use std::collections::{BTreeSet, HashSet};

use super::serial::{JOBS, THREADS};
use crate::shell::{assignment, shell_words};

/// The Cargo options before `--` that take a value, besides `-p`,
/// `--package` and `--test`: their value is not a test filter.
const CARGO_VALUES: [&str; 16] = [
    "--bench",
    "--bin",
    "--color",
    "--config",
    "--example",
    "--exclude",
    "--features",
    "--jobs",
    "--lockfile-path",
    "--manifest-path",
    "--message-format",
    "--profile",
    "--target",
    "--target-dir",
    "-F",
    "-j",
];
/// The test harness options after `--` that take a value.
const HARNESS_VALUES: [&str; 6] = [
    "--color",
    "--format",
    "--logfile",
    "--report-time",
    "--shuffle-seed",
    "--skip",
];
/// The `unittest` options that take a value.
const UNITTEST_VALUES: [&str; 2] = ["-k", "--durations"];

/// What one focused-test command runs.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Focused {
    /// The packages `-p` or `--package` names.
    pub crates: Vec<String>,
    /// The integration targets `--test` names.
    pub targets: Vec<String>,
    /// The test-name filters, before and after Cargo's `--`.
    pub filters: Vec<String>,
    /// The dotted names `python3 -m unittest` runs.
    pub modules: Vec<String>,
    /// Whether it sets `CARGO_BUILD_JOBS` or `--test-threads`.
    pub serial: bool,
}

/// An option word split into its name and an inline `=value`.
fn option(word: &str) -> (&str, Option<&str>) {
    match word.split_once('=') {
        Some((name, value)) if name.starts_with("--") => (name, Some(value)),
        _ => (word, None),
    }
}

impl Focused {
    /// `command` read.
    pub fn parse(command: &str) -> Self {
        let mut focused = Focused::default();
        focused.read(&shell_words(command));
        focused
    }

    fn read(&mut self, words: &[String]) {
        let mut rest = words;
        while let Some((name, _)) = rest.first().and_then(|word| assignment(word)) {
            self.serial |= name == JOBS;
            rest = &rest[1..];
        }
        match rest {
            [cargo, _subcommand, args @ ..] if cargo == "cargo" => self.cargo(args),
            [python, flag, unittest, args @ ..]
                if python.starts_with("python") && flag == "-m" && unittest == "unittest" =>
            {
                self.unittest(args)
            }
            _ => {
                if let Some(at) = rest.iter().position(|word| word == "--") {
                    self.read(&rest[at + 1..]);
                }
            }
        }
    }

    fn cargo(&mut self, args: &[String]) {
        let mut words = args.iter();
        while let Some(word) = words.next() {
            if word == "--" {
                self.harness(words.as_slice());
                return;
            }
            let (name, inline) = option(word);
            let mut value = || inline.map(str::to_owned).or_else(|| words.next().cloned());
            match name {
                "-p" | "--package" => self.crates.extend(value()),
                "--test" => self.targets.extend(value()),
                _ if name == THREADS => {
                    self.serial = true;
                    value();
                }
                _ if CARGO_VALUES.contains(&name) => {
                    value();
                }
                _ if name.starts_with("-p") && !name.starts_with("--") => {
                    self.crates.push(name["-p".len()..].to_owned());
                }
                _ if name.starts_with('-') => {}
                _ => self.filters.push(word.clone()),
            }
        }
    }

    fn harness(&mut self, args: &[String]) {
        let mut words = args.iter();
        while let Some(word) = words.next() {
            let (name, inline) = option(word);
            if name == THREADS {
                self.serial = true;
            }
            if inline.is_none() && (name == THREADS || HARNESS_VALUES.contains(&name)) {
                words.next();
            } else if !name.starts_with('-') {
                self.filters.push(word.clone());
            }
        }
    }

    fn unittest(&mut self, args: &[String]) {
        let mut words = args.iter();
        while let Some(word) = words.next() {
            let (name, inline) = option(word);
            if inline.is_none() && UNITTEST_VALUES.contains(&name) {
                words.next();
            } else if word == "discover" {
                return;
            } else if !name.starts_with('-') {
                self.modules.push(word.clone());
            }
        }
    }
}

/// The module path a test filter names: its segments before the last `::`
/// (`camp::` is `camp`, `session::saves::tests::a_test` is
/// `session::saves::tests`), or None when it has no `::`.
pub fn filter_module(filter: &str) -> Option<Vec<&str>> {
    let (module, _) = filter.rsplit_once("::")?;
    Some(module.split("::").collect())
}

/// Whether one of `crates` has the library module `module`: some leading
/// part of its path is a file (`a/b.rs`) or a directory module
/// (`a/b/mod.rs`) under the crate's `src/`.
fn has_module(module: &[&str], crates: &BTreeSet<&str>, names: &HashSet<&str>) -> bool {
    crates.iter().any(|krate| {
        (1..=module.len()).rev().any(|cut| {
            let base = format!("rust/{krate}/src/{}", module[..cut].join("/"));
            names.contains(format!("{base}.rs").as_str())
                || names.contains(format!("{base}/mod.rs").as_str())
        })
    })
}

/// The file of the Python test module a dotted `unittest` name runs: the
/// first leading part that names a `.py` file of the change, else the
/// package and module it would be (`tests/test_x.py`) when it is missing.
fn python_module(name: &str, names: &HashSet<&str>) -> Result<String, String> {
    let parts: Vec<&str> = name.split('.').collect();
    (1..=parts.len())
        .map(|cut| format!("{}.py", parts[..cut].join("/")))
        .find(|file| names.contains(file.as_str()))
        .ok_or_else(|| format!("{}.py", parts[..parts.len().min(2)].join("/")))
}

/// Every way one focused-test command names something that is not there:
/// a crate that is not a workspace member, a `--test` target the crate does
/// not have (`tests/<name>.rs` or `tests/<name>/main.rs`), a Python test
/// module with no file, a filter's module the crate's library does not have,
/// a jobs or test-thread pin (#157), and a command naming neither a crate nor
/// a Python module.
pub fn command_problems(
    command: &str,
    members: &BTreeSet<String>,
    names: &HashSet<&str>,
) -> Vec<String> {
    let focused = Focused::parse(command);
    let crates: BTreeSet<&str> = focused.crates.iter().map(String::as_str).collect();
    let mut problems = Vec::new();
    for krate in &crates {
        if !members.contains(*krate) {
            problems.push(format!("crate is not a rust/Cargo.toml member: -p {krate}"));
        }
    }
    for target in &focused.targets {
        for krate in &crates {
            let file = format!("rust/{krate}/tests/{target}.rs");
            let main = format!("rust/{krate}/tests/{target}/main.rs");
            if !names.contains(file.as_str()) && !names.contains(main.as_str()) {
                problems.push(format!("no such test target: {file}"));
            }
        }
    }
    for module in &focused.modules {
        if let Err(file) = python_module(module, names) {
            problems.push(format!("no such Python test module: {file}"));
        }
    }
    for filter in &focused.filters {
        if let Some(module) = filter_module(filter)
            && !has_module(&module, &crates, names)
        {
            problems.push(format!(
                "filter names a module the crate does not have: {}::",
                module.join("::")
            ));
        }
    }
    if focused.serial {
        problems.push(format!(
            "pins {JOBS} or {THREADS}; a focused test runs at cargo's defaults, as the gate's cargo steps do (#157): {command}"
        ));
    }
    if crates.is_empty() && focused.modules.is_empty() {
        problems.push(format!(
            "names no crate or Python module to check: {command}"
        ));
    }
    problems
}
