//! Godot's pinned downloads cover the version `.godot-version` pins, and
//! `flake.nix` takes its Godot from them.
//!
//! `tools/godot-downloads.json` holds, per Godot version, the official editor
//! zip (the Nix shell's Godot, `flake.nix`) and the export templates (a
//! release build, `rust/psiv-release`), each with Godot's published SHA-512.
//! A bump of `.godot-version` without them passes every other check on a
//! host without Nix, and leaves the Nix shell refusing to start and the
//! release unable to export, so this check fails at the bump instead
//! (`python3 tools/godot.py pin` writes them from the release's published
//! sums):
//!
//! - the pinned version must resolve every download through the reader a
//!   release build runs (`psiv_release::godot::download`), each with a
//!   well-formed SHA-512;
//! - the file must be byte for byte what `pin` writes for that version and
//!   no other: one version, its downloads in `DOWNLOAD_KINDS` order, each
//!   its `file` then its `sha512`, as two-space JSON in ASCII with one final
//!   newline;
//! - `flake.nix`, read by the Nix lexer with its interpolations, must read
//!   the file as the path literal `./tools/godot-downloads.json`, take the
//!   editor's sum as `godotDownloads.editor.sha512`, and hold no name,
//!   string or path containing `godotHashes`, its own table of sums before
//!   the file held them (one problem per line). A comment is not code: it
//!   neither reads the file nor names the table.
//!
//! A tree without the pins file skips the check, unless it is this
//! repository (`own`), whose pins are required.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use psiv_release::godot::{
    DOWNLOAD_KINDS, DOWNLOADS_FILE, Download, VERSION_FILE, download, required_version,
};
use serde::{Serialize, Serializer};

use crate::Report;
use crate::lex::nix::{self, Token};

/// The file that reads the pins for the Nix shell's Godot.
pub const FLAKE: &str = "flake.nix";
/// The selection that takes the editor's sum from the pins the flake read.
pub const EDITOR_SUM: [&str; 3] = ["godotDownloads", "editor", "sha512"];
/// The flake's own table of Godot sums, before the pins file held them.
pub const OWN_SUMS: &str = "godotHashes";

/// One download as `pin` writes it: the file, then its sum.
#[derive(Serialize)]
struct Pinned<'a> {
    file: &'a str,
    sha512: &'a str,
}

/// A JSON object whose members keep the order given.
struct InOrder<'a, V>(&'a [(&'a str, V)]);

impl<V: Serialize> Serialize for InOrder<'_, V> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(self.0.iter().map(|(key, value)| (key, value)))
    }
}

/// The pins file's text as `python3 tools/godot.py pin` writes it for
/// `version` and its `downloads` (each kind with its download, in the order
/// given): `json.dumps({version: {kind: {"file": ..., "sha512": ...}}},
/// indent=2)` and a newline. Python escapes every character past `~` in a
/// string (`ensure_ascii`), which serde_json writes as it is, so this
/// escapes them the same way; outside strings, pretty JSON holds nothing
/// past `~`.
pub fn pinned_text(version: &str, downloads: &[(&str, &Download)]) -> Result<String, String> {
    let kinds: Vec<(&str, Pinned)> = downloads
        .iter()
        .map(|(kind, download)| {
            let pinned = Pinned {
                file: &download.file,
                sha512: &download.sha512,
            };
            (*kind, pinned)
        })
        .collect();
    let document = [(version, InOrder(&kinds))];
    let pretty =
        serde_json::to_string_pretty(&InOrder(&document)).map_err(|error| error.to_string())?;
    let mut text = String::with_capacity(pretty.len() + 1);
    for c in pretty.chars() {
        if c <= '~' {
            text.push(c);
        } else {
            for unit in c.encode_utf16(&mut [0; 2]) {
                write!(text, "\\u{unit:04x}").map_err(|error| error.to_string())?;
            }
        }
    }
    text.push('\n');
    Ok(text)
}

/// The 1-based line where `text` first differs from `expected`.
fn first_difference(text: &str, expected: &str) -> usize {
    let (lines, wanted) = (text.split_inclusive('\n'), expected.split_inclusive('\n'));
    lines
        .clone()
        .zip(wanted.clone())
        .position(|(line, want)| line != want)
        .unwrap_or_else(|| lines.count().min(wanted.count()))
        + 1
}

/// What is wrong with the pins at `root`: the version `.godot-version` pins
/// must resolve every download in the pins file, which must read as `pin`
/// writes it.
pub fn pins_problems(root: &Path) -> Vec<String> {
    let version = match required_version(&root.join(VERSION_FILE)) {
        Ok(version) => version,
        Err(error) => return vec![format!("{VERSION_FILE}:1: {error}")],
    };
    let path = root.join(DOWNLOADS_FILE);
    let mut problems = Vec::new();
    let mut downloads = Vec::new();
    for kind in DOWNLOAD_KINDS {
        match download(kind, &version, &path) {
            Ok(pinned) => downloads.push((kind, pinned)),
            Err(error) => problems.push(format!("{DOWNLOADS_FILE}: {error}")),
        }
    }
    problems.dedup();
    if !problems.is_empty() {
        return problems;
    }
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) => return vec![format!("{DOWNLOADS_FILE}: cannot read: {error}")],
    };
    let downloads: Vec<(&str, &Download)> = downloads
        .iter()
        .map(|(kind, pinned)| (*kind, pinned))
        .collect();
    match pinned_text(&version, &downloads) {
        Ok(expected) if text == expected => {}
        Ok(expected) => problems.push(format!(
            "{DOWNLOADS_FILE}:{}: not what `python3 tools/godot.py pin` writes for Godot {version}; run it",
            first_difference(&text, &expected)
        )),
        Err(error) => problems.push(format!("{DOWNLOADS_FILE}: cannot write as pin: {error}")),
    }
    problems
}

/// Whether `tokens` hold the selection `names` (`a.b.c`).
fn selects(tokens: &[(usize, Token)], names: &[&str]) -> bool {
    tokens.windows(2 * names.len() - 1).any(|window| {
        window.iter().enumerate().all(|(at, (_, token))| {
            if at % 2 == 0 {
                *token == Token::Ident(names[at / 2])
            } else {
                *token == Token::Punct('.')
            }
        })
    })
}

/// What is wrong with how the flake's `text` uses the pins: it must read the
/// pins file, take the editor's sum from it, and name no table of its own:
/// no identifier, string or path containing `OWN_SUMS`.
pub fn flake_problems(text: &str) -> Vec<String> {
    let tokens = match nix::tokens_with_interpolations(text) {
        Ok(tokens) => tokens,
        Err(error) => return vec![format!("{FLAKE}: does not lex: {error}")],
    };
    let mut problems = Vec::new();
    let pins = format!("./{DOWNLOADS_FILE}");
    if !tokens.iter().any(|(_, token)| *token == Token::Path(&pins)) {
        problems.push(format!(
            "{FLAKE}: reads no {pins}: the Nix shell's Godot must come from the pins"
        ));
    }
    if !selects(&tokens, &EDITOR_SUM) {
        problems.push(format!(
            "{FLAKE}: takes no {}: the editor's sum must come from {DOWNLOADS_FILE}",
            EDITOR_SUM.join(".")
        ));
    }
    let mut own_sums = BTreeSet::new();
    for (line, token) in tokens {
        let text = match token {
            Token::Ident(s) | Token::Str(s) | Token::Path(s) | Token::PathPart(s) => s,
            Token::Punct(_) => continue,
        };
        for (offset, part) in text.lines().enumerate() {
            if part.contains(OWN_SUMS) {
                own_sums.insert(line + offset);
            }
        }
    }
    problems.extend(own_sums.into_iter().map(|line| {
        format!(
            "{FLAKE}:{line}: {OWN_SUMS}: the flake keeps no Godot sums of its own; read them from {DOWNLOADS_FILE}"
        )
    }));
    problems
}

/// The pins check at `root`: the pins file against `.godot-version`, then
/// the flake's reading of it. A tree without the pins file skips it, unless
/// it is this repository (`own`).
pub fn report(root: &Path, own: bool) -> Report {
    if !own && !root.join(DOWNLOADS_FILE).exists() {
        return Report {
            problems: Vec::new(),
            summary: vec![format!("godot pins: skipped (no {DOWNLOADS_FILE})")],
        };
    }
    let mut problems = pins_problems(root);
    match fs::read_to_string(root.join(FLAKE)) {
        Ok(text) => problems.extend(flake_problems(&text)),
        Err(error) => problems.push(format!("{FLAKE}: cannot read: {error}")),
    }
    Report {
        problems,
        summary: vec![format!(
            "godot pins: checked {DOWNLOADS_FILE} against {VERSION_FILE} and {FLAKE}"
        )],
    }
}
