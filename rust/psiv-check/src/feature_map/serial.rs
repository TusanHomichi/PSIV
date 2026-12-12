//! The serial form (#157): no guide or oracle tool pins Cargo's jobs or test
//! threads, except the lines listed on purpose.
//!
//! The gate's cargo steps run at Cargo's defaults since #157
//! (docs/DEVELOPMENT.md, "Run checks"), so a command a reader copies does
//! too. Every Markdown, Python and shell file under `docs/` and `oracle/` is
//! read line by line; a line that sets `CARGO_BUILD_JOBS` or `--test-threads`
//! is a problem unless `ON_PURPOSE` lists its exact text. An entry that no
//! longer matches a line of its file is itself a problem in this repository,
//! so the list cannot excuse a later line. A focused-test command in the
//! feature map is held to the same rule (`command`).

use std::collections::BTreeSet;
use std::path::Path;

use crate::Report;
use crate::parallel;
use crate::repo_files::select;
use crate::text::{read_text, splitlines};

/// This file, which owns `ON_PURPOSE`: the name a stale entry is reported under.
pub const SOURCE: &str = "rust/psiv-check/src/feature_map/serial.rs";

/// The variable that pins Cargo's build jobs.
pub const JOBS: &str = "CARGO_BUILD_JOBS";
/// The test harness option that pins its threads.
pub const THREADS: &str = "--test-threads";

/// The files the scan reads.
const SCOPE: [&str; 6] = [
    "docs/*.md",
    "docs/*.py",
    "docs/*.sh",
    "oracle/*.md",
    "oracle/*.py",
    "oracle/*.sh",
];

/// Lines under docs/ and oracle/ that name a jobs or thread pin on purpose,
/// by file and exact text (trimmed): measurements of a pinned run
/// (DEVELOPMENT.md's table), the opt-level-3 extension build's measured
/// `CARGO_BUILD_JOBS=2` (CAMPAIGN_RUNNER.md, "Native tape replay"), and the
/// sound slice's record of the checks it ran then. Anything else pinned there
/// is the pre-#157 serial form.
pub const ON_PURPOSE: [(&str, &str); 11] = [
    (
        "docs/DEVELOPMENT.md",
        "| the opt-level-3 extension build ([native tape replay](campaign/CAMPAIGN_RUNNER.md#native-tape-replay)), `CARGO_BUILD_JOBS=2`, cold, 0.1 s | 380 s | 4,817 MB | 3,018 MB | - | `exclusive` |",
    ),
    (
        "docs/DEVELOPMENT.md",
        "| the same, `CARGO_BUILD_JOBS=4`, #157, 2.6 GHz | 216 s | 3,999 MB | - | - | `exclusive` |",
    ),
    (
        "docs/DEVELOPMENT.md",
        "| the same, `CARGO_BUILD_JOBS=1`, #157, 2.5 GHz | 583 s | 2,824 MB | - | - | `exclusive` |",
    ),
    (
        "docs/DEVELOPMENT.md",
        "| the workspace `cargo test --test-threads=1`, built (the gate before #157) | 123 s | 292 MB | 199 MB | reads | `exclusive` (the gate) |",
    ),
    (
        "docs/DEVELOPMENT.md",
        "| the same, `--test-threads=4`, #157, 2.8 GHz | 53 s | 305 MB | - | reads | `exclusive` |",
    ),
    (
        "docs/DEVELOPMENT.md",
        "| the same, `--test-threads=2`, #157, 2.6 GHz | 78 s | 305 MB | - | reads | `exclusive` |",
    ),
    (
        "docs/DEVELOPMENT.md",
        "| the same, `--test-threads=1`, #157, 2.5 GHz | 133 s | 305 MB | - | reads | `exclusive` |",
    ),
    (
        "docs/campaign/CAMPAIGN_RUNNER.md",
        "CARGO_BUILD_JOBS=2 CARGO_PROFILE_DEV_OPT_LEVEL=3 CARGO_PROFILE_DEV_DEBUG_ASSERTIONS=false \\",
    ),
    (
        "docs/campaign/CAMPAIGN_RUNNER.md",
        "CARGO_BUILD_JOBS=2 python3 tools/heavy_lock.py run --class build -- \\",
    ),
    (
        "docs/sound/SOUND_INTEGRATION.md",
        "CARGO_BUILD_JOBS=2 cargo clippy --manifest-path rust/Cargo.toml --workspace --all-targets --all-features -- -D warnings",
    ),
    (
        "docs/sound/SOUND_INTEGRATION.md",
        "CARGO_BUILD_JOBS=2 cargo test --manifest-path rust/Cargo.toml --workspace",
    ),
];

/// Whether one line of free text pins Cargo's jobs or test threads.
pub fn pins(line: &str) -> bool {
    line.contains(&format!("{JOBS}=")) || line.contains(THREADS)
}

/// A `path:line:` problem for each line of the `(path, text)` sources that
/// pins jobs or threads and that `on_purpose` does not list by its exact
/// text, then the `on_purpose` entries a source holds.
pub fn serial_lines(
    sources: &[(String, String)],
    on_purpose: &[(&str, &str)],
) -> (Vec<String>, BTreeSet<(String, String)>) {
    let mut found = Vec::new();
    let mut held = BTreeSet::new();
    for (path, text) in sources {
        for (index, line) in splitlines(text).into_iter().enumerate() {
            if !pins(line) {
                continue;
            }
            let line = line.trim();
            if on_purpose.contains(&(path.as_str(), line)) {
                held.insert((path.clone(), line.to_owned()));
            } else {
                found.push(format!(
                    "{path}:{}: pins {JOBS} or {THREADS}; commands run at cargo's defaults, as the gate's cargo steps do (#157): {line}",
                    index + 1
                ));
            }
        }
    }
    (found, held)
}

/// `(path, text)` of every file of the change at `root` the scan reads: the
/// Markdown, Python and shell under `docs/` and `oracle/`.
pub fn sources(root: &Path, files: &[String]) -> Vec<(String, String)> {
    let scope = select(files, &SCOPE);
    parallel::map(&scope, |name| {
        read_text(&root.join(name)).map(|text| (name.clone(), text))
    })
    .into_iter()
    .flatten()
    .collect()
}

/// The scan at `root` over the change's `files`. `verify` holds
/// `ON_PURPOSE` to the tree, which is only right in this repository.
pub fn check(root: &Path, files: &[String], verify: bool) -> Report {
    let sources = sources(root, files);
    let (found, held) = serial_lines(&sources, &ON_PURPOSE);
    let mut problems = found;
    if verify {
        for (path, line) in ON_PURPOSE {
            if !held.contains(&(path.to_owned(), line.to_owned())) {
                problems.push(format!(
                    "{SOURCE}: ON_PURPOSE matches no line of {path}: {line}"
                ));
            }
        }
    }
    Report {
        problems,
        summary: vec![format!(
            "serial form: read {} docs and oracle sources, {} pin(s) listed on purpose",
            sources.len(),
            held.len()
        )],
    }
}
