//! Gate documentation agreement between `docs/DEVELOPMENT.md` and
//! `rust/psiv-gate/commands.json`.
//!
//! `rust/psiv-gate/commands.json` is the single inventory of gate commands and
//! tier order (embedded into `psiv-gate` for `psiv-gate gate --list` and gate
//! execution). This check parses `docs/DEVELOPMENT.md` with `pulldown-cmark`
//! (`markdown::Document`), parses `commands.json` as structured JSON, and
//! enforces:
//!
//! - the first fenced `bash` block under `## Run checks` matches `full`
//!   verbatim (exact order, no extra lines or comments);
//! - the second fenced `bash` block under `## Run checks` matches `fast`
//!   verbatim;
//! - `full` includes `certify` with its pinned command (#269) and `fast` does
//!   not;
//! - `fast` runs the full gate's static checks (`checks`, `fmt`, `clippy`)
//!   with identical commands;
//! - both `full` and `fast` contain exactly one `cargo test` command, passing
//!   `--no-fail-fast` before any `--` separator (lexed via `shell::shell_words`
//!   so a `# --no-fail-fast` comment never counts).
//!
//! A tree without `rust/psiv-gate/commands.json` skips the check, unless it is
//! this repository (`own`), where both files are required.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::Path;

use serde::Deserialize;

use crate::Report;
use crate::markdown::{Document, Fence, fence_language};
use crate::shell::shell_words;

/// The developer guide documenting the gate's command blocks.
pub const DEVELOPMENT: &str = "docs/DEVELOPMENT.md";
/// The command inventory embedded in `psiv-gate`.
pub const COMMANDS: &str = "rust/psiv-gate/commands.json";
/// The level-2 heading in [`DEVELOPMENT`] whose fenced `bash` blocks list the tiers.
pub const HEADING: &str = "Run checks";
/// Static checks that must run identically in both full and fast tiers.
pub const STATIC_CHECK_KEYS: [&str; 3] = ["checks", "fmt", "clippy"];
/// The inventory key for certification, run in `full` only.
pub const CERTIFY_KEY: &str = "certify";
/// The full-gate certify command (#269: a pair drifted for three days because
/// no merge ran certify).
pub const CERTIFY_COMMAND: &str =
    "PSIV_GODOT_SLOTS=4 nix develop --command python3 tools/certify.py --jobs 4";

/// Structured representation of `rust/psiv-gate/commands.json`.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Inventory {
    pub commands: BTreeMap<String, String>,
    pub full: Vec<String>,
    pub fast: Vec<String>,
}

impl Inventory {
    /// Parse `commands.json` into a typed [`Inventory`].
    pub fn parse(text: &str) -> Result<Self, String> {
        serde_json::from_str(text).map_err(|error| format!("{COMMANDS}: invalid JSON: {error}"))
    }

    /// Resolve a tier's command keys to command strings in order, rejecting
    /// empty tiers, unknown keys, and duplicate commands.
    pub fn resolve_tier(&self, tier_name: &str) -> Result<Vec<String>, Vec<String>> {
        let keys = match tier_name {
            "full" => &self.full,
            "fast" => &self.fast,
            other => return Err(vec![format!("{COMMANDS}: unknown tier {other:?}")]),
        };
        let mut problems = Vec::new();
        if keys.is_empty() {
            problems.push(format!("{COMMANDS}: `{tier_name}` tier has no commands"));
        }
        let mut resolved = Vec::with_capacity(keys.len());
        let mut seen = HashSet::new();
        for key in keys {
            match self.commands.get(key) {
                Some(command) => {
                    if !seen.insert(command.as_str()) {
                        problems.push(format!(
                            "{COMMANDS}: `{tier_name}` tier repeats command `{key}`"
                        ));
                    }
                    resolved.push(command.clone());
                }
                None => problems.push(format!(
                    "{COMMANDS}: `{tier_name}` tier names unknown command `{key}`"
                )),
            }
        }
        if problems.is_empty() {
            Ok(resolved)
        } else {
            Err(problems)
        }
    }
}

/// Whether a fenced code block parsed by `pulldown-cmark` has an explicit
/// closing fence line in `lines` rather than running unclosed to EOF.
fn is_fence_closed(lines: &[&str], fence: &Fence) -> bool {
    let Some(open_line) = fence.line.checked_sub(1).and_then(|idx| lines.get(idx)) else {
        return false;
    };
    let open_trimmed = open_line.trim_start_matches(' ');
    if open_line.len() - open_trimmed.len() > 3 {
        return false;
    }
    let Some(marker) = open_trimmed
        .as_bytes()
        .first()
        .copied()
        .filter(|byte| matches!(byte, b'`' | b'~'))
    else {
        return false;
    };
    let open_run = open_trimmed
        .bytes()
        .take_while(|&byte| byte == marker)
        .count();
    if open_run < 3 {
        return false;
    }
    // `fence.line` is 1-based, so the 0-based index of the closing fence line
    // immediately following `fence.body.len()` lines is `fence.line + fence.body.len()`.
    let Some(close_line) = lines.get(fence.line + fence.body.len()) else {
        return false;
    };
    let close_trimmed = close_line.trim_start_matches(' ');
    if close_line.len() - close_trimmed.len() > 3 {
        return false;
    }
    let closing = close_trimmed.trim_end();
    !closing.is_empty() && closing.len() >= open_run && closing.bytes().all(|byte| byte == marker)
}

/// Extract the command lines of each fenced `bash` block under `## Run checks`
/// in `markdown_text` (parsed with `pulldown-cmark` via [`Document::parse`]).
///
/// The section runs from the `## Run checks` heading up to the next heading of
/// level 2 or higher. Every non-empty line in a block is kept verbatim (trimmed
/// on the right), so an embedded comment or extra command shows up as a
/// mismatch against `commands.json`.
pub fn run_checks_blocks(markdown_text: &str) -> Result<Vec<Vec<String>>, String> {
    let document = Document::parse(markdown_text);
    let Some(heading_index) = document
        .headings
        .iter()
        .position(|heading| heading.level == 2 && heading.text.trim() == HEADING)
    else {
        return Err(format!("{DEVELOPMENT}: has no `## {HEADING}` heading"));
    };
    let start_line = document.headings[heading_index].line;
    let end_line = document.headings[heading_index + 1..]
        .iter()
        .find(|heading| heading.level <= 2)
        .map_or(usize::MAX, |heading| heading.line);
    let lines: Vec<&str> = markdown_text.lines().collect();
    let mut blocks = Vec::new();
    for fence in &document.fences {
        if fence.line <= start_line || fence.line >= end_line {
            continue;
        }
        if fence_language(&fence.info) != "bash" {
            continue;
        }
        if !is_fence_closed(&lines, fence) {
            return Err(format!(
                "{DEVELOPMENT}:{}: fenced `bash` block under `## {HEADING}` is unclosed",
                fence.line
            ));
        }
        let commands = fence
            .body
            .iter()
            .filter(|(_, line)| !line.trim().is_empty())
            .map(|(_, line)| line.trim_end().to_owned())
            .collect();
        blocks.push(commands);
    }
    Ok(blocks)
}

fn is_cargo_test(command: &str) -> bool {
    let words = shell_words(command);
    words.len() >= 2 && words[0] == "cargo" && words[1] == "test"
}

fn has_no_fail_fast(command: &str) -> bool {
    shell_words(command)
        .iter()
        .take_while(|word| word.as_str() != "--")
        .any(|word| word == "--no-fail-fast")
}

/// Check `docs/DEVELOPMENT.md` and `rust/psiv-gate/commands.json` against each
/// other and against the gate tier invariants.
pub fn check_texts(development_md: &str, commands_json: &str) -> Vec<String> {
    let inventory = match Inventory::parse(commands_json) {
        Ok(inventory) => inventory,
        Err(error) => return vec![error],
    };

    let mut problems = Vec::new();
    let full = match inventory.resolve_tier("full") {
        Ok(commands) => Some(commands),
        Err(errors) => {
            problems.extend(errors);
            None
        }
    };
    let fast = match inventory.resolve_tier("fast") {
        Ok(commands) => Some(commands),
        Err(errors) => {
            problems.extend(errors);
            None
        }
    };

    let (Some(full_commands), Some(fast_commands)) = (full, fast) else {
        return problems;
    };

    match run_checks_blocks(development_md) {
        Ok(blocks) => {
            match blocks.first() {
                Some(full_block) if full_block == &full_commands => {}
                Some(_) => problems.push(format!(
                    "{DEVELOPMENT}: first `bash` block under `## {HEADING}` disagrees with `{COMMANDS}` `full` tier"
                )),
                None => problems.push(format!(
                    "{DEVELOPMENT}: no full-gate `bash` block under `## {HEADING}`"
                )),
            }
            match blocks.get(1) {
                Some(fast_block) if fast_block == &fast_commands => {}
                Some(_) => problems.push(format!(
                    "{DEVELOPMENT}: second `bash` block under `## {HEADING}` disagrees with `{COMMANDS}` `fast` tier"
                )),
                None => problems.push(format!(
                    "{DEVELOPMENT}: no fast-tier `bash` block under `## {HEADING}`"
                )),
            }
        }
        Err(error) => problems.push(error),
    }

    match inventory.commands.get(CERTIFY_KEY) {
        Some(command) if command == CERTIFY_COMMAND => {
            if !inventory.full.iter().any(|key| key == CERTIFY_KEY) {
                problems.push(format!(
                    "{COMMANDS}: `full` tier must include `{CERTIFY_KEY}`"
                ));
            }
        }
        Some(command) => problems.push(format!(
            "{COMMANDS}: `{CERTIFY_KEY}` command must be `{CERTIFY_COMMAND}`, found `{command}`"
        )),
        None => problems.push(format!(
            "{COMMANDS}: missing `{CERTIFY_KEY}` command definition"
        )),
    }
    if inventory.fast.iter().any(|key| key == CERTIFY_KEY)
        || fast_commands
            .iter()
            .any(|command| command == CERTIFY_COMMAND)
    {
        problems.push(format!(
            "{COMMANDS}: `fast` tier must not include `{CERTIFY_KEY}`"
        ));
    }

    for key in STATIC_CHECK_KEYS {
        let Some(command) = inventory.commands.get(key) else {
            problems.push(format!("{COMMANDS}: missing static check command `{key}`"));
            continue;
        };
        if !inventory.full.iter().any(|item| item == key) {
            problems.push(format!(
                "{COMMANDS}: `full` tier must include static check `{key}`"
            ));
        }
        if !fast_commands.iter().any(|item| item == command) {
            problems.push(format!(
                "{COMMANDS}: `fast` tier must run the full gate's `{key}` command"
            ));
        }
    }

    for (tier_name, commands) in [("full", &full_commands), ("fast", &fast_commands)] {
        let cargo_tests: Vec<&String> = commands
            .iter()
            .filter(|command| is_cargo_test(command))
            .collect();
        if cargo_tests.len() != 1 {
            problems.push(format!(
                "{COMMANDS}: `{tier_name}` tier must contain exactly one `cargo test` command (found {})",
                cargo_tests.len()
            ));
        } else if !has_no_fail_fast(cargo_tests[0]) {
            problems.push(format!(
                "{COMMANDS}: `{tier_name}` tier's `cargo test` command must pass `--no-fail-fast`"
            ));
        }
    }

    problems
}

/// Check gate documentation agreement at `root`. A tree without
/// `rust/psiv-gate/commands.json` skips the check unless it is this repository
/// (`own`).
pub fn report(root: &Path, own: bool) -> Report {
    if !own && !root.join(COMMANDS).exists() {
        return Report {
            problems: Vec::new(),
            summary: vec![format!("gate docs: skipped (no {COMMANDS})")],
        };
    }
    let commands = match fs::read_to_string(root.join(COMMANDS)) {
        Ok(text) => text,
        Err(error) => {
            return Report {
                problems: vec![format!("{COMMANDS}: cannot read: {error}")],
                summary: vec![format!("gate docs: {COMMANDS} unread")],
            };
        }
    };
    let development = match fs::read_to_string(root.join(DEVELOPMENT)) {
        Ok(text) => text,
        Err(error) => {
            return Report {
                problems: vec![format!("{DEVELOPMENT}: cannot read: {error}")],
                summary: vec![format!("gate docs: {DEVELOPMENT} unread")],
            };
        }
    };
    let problems = check_texts(&development, &commands);
    Report {
        problems,
        summary: vec![format!(
            "gate docs: checked {DEVELOPMENT} against {COMMANDS}"
        )],
    }
}
