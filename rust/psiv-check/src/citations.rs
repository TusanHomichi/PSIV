//! Retail `ps4.asm:N` citations, checked against the local disassembly
//! (issue #158).
//!
//! The disassembly is a local input (`reference/ps4disasm/ps4.asm`); on a
//! public clone the check says it was skipped and passes. When it is present,
//! every citation in the change's text files (every readable file without a
//! NUL byte, whatever its suffix) is read:
//!
//! - `ps4.asm:N` and `ps4.asm:N-M` (or `N–M`, `N..M`) must name existing
//!   lines (`1..line count`), as must the compact `:N` that follows one in
//!   the same file (`ps4.asm:N` and `:M`; `Label`, `:N`) and a bare offset
//!   continuing a citation's list (`ps4.asm:N,M`; `ps4.asm:N/M`;
//!   `ps4.asm:N`, `M` with M of three digits or more, since a short number
//!   after a space is a count: `ps4.asm:N`, 20 entries), which has no label;
//! - where a label is named beside the citation (a backticked label then the
//!   citation, `Label (ps4.asm:N)`, `ps4.asm:N (Label)`, `Label, :N`), the
//!   citation must sit inside the routine the label opens or name a line
//!   that *uses* the label (the cited lines mention it, e.g. a `jsr`). A
//!   routine runs from its label to the next separator comment or the next
//!   label that is not a branch target inside it (`labels`). A citation that
//!   neither defines nor uses the label beside it is a mismatch;
//! - a citation without a neighbouring label is counted unverified, not
//!   failed; the count is printed;
//! - `ps4.asm:` then a digit that is not a citation (a ROM address written
//!   after it) fails: a citation is a line, and the check never reads a form
//!   it lacks as its leading number.
//!
//! The label beside a citation is the word right before it, so prose puts
//! each label next to its own line, `` `A` (`ps4.asm:N`) and `B`
//! (`ps4.asm:M`) ``; `` `A` and `B` (`ps4.asm:N`, `ps4.asm:M`) `` reads `B`
//! against N. A citation split across two lines is unverified.
//!
//! Only label names and line numbers are printed; the disassembly's content
//! never leaves the process.

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::LazyLock;

use fancy_regex::{Captures, Regex};

use crate::parallel;
use crate::regex::{captures_all, compile, match_at, search};
use crate::text::{decode_lossy, is_space, is_word, read_text_lossy, splitlines};

/// The disassembly, relative to the repository root.
pub const DISASM: &str = "reference/ps4disasm/ps4.asm";

/// The range forms in use: `N-M`, `N–M` (an en dash) and `N..M`.
const RANGE: &str = r"(?:-|\x{2013}|\.\.)";

/// A citation: `ps4.asm:N` or a range, or the compact follow-on `:N` / `:N-M`
/// after a space, a backtick, a bracket, a comma or a semicolon. A number
/// runs to a non-word character, so a hex address after `ps4.asm:` is never
/// read as its leading digits; a full citation may end in grep's colon. What
/// may not follow a number: a word character, or a range whose end is
/// malformed (`N-Mx`).
static CITATION: LazyLock<Regex> = LazyLock::new(|| {
    compile(&format!(
        r"(?:(?P<full>ps4\.asm)|(?<=[\s`(,;])|^):(\d+)(?:{RANGE}(\d+))?(?!\w|{RANGE}\d)(?(<full>)|(?!:))"
    ))
});
/// A bare offset continuing a citation's list. It must end the list item.
/// Written tight against the separator (`N,M`, `N/M`) it is any line; after a
/// space or a backtick it has three digits or more, so a count or a value
/// after a citation is not read as one.
static CONTINUATION: LazyLock<Regex> = LazyLock::new(|| {
    compile(&format!(
        r#"(?:[,/]|`?\s*[,/]\s*`?(?=\d{{3}}))(\d+)(?:{RANGE}(\d+))?(?!\w|{RANGE}\d)(?!:)(?=[`"']|\s*[,/;)\]}}]|\.?\s*$|\.\s)"#
    ))
});
/// A list item where a continuation would be, but with a tail the grammar
/// does not read (`N,999oops`, `N,99-`, `N / 999x`): it fails like a
/// malformed token.
static BAD_CONTINUATION: LazyLock<Regex> = LazyLock::new(|| {
    compile(r#"(?:,|(?:`?\s*,|`\s*/|\s+/|/(?=[\s`]))\s*`?(?=\d{3}))(\d+(?!\d)[^\s`),;"'\]}]+)"#)
});
/// The token a citation is read from: `ps4.asm:` (or the compact `:`) then
/// everything up to a space, a backtick, a bracket, a comma or a semicolon.
static TOKEN: LazyLock<Regex> =
    LazyLock::new(|| compile(r#"(?:(?P<full>ps4\.asm)|(?<=[\s`(,;])|^):(\d[^\s`),;"'\]}]*)"#));
/// The whole of a token the check reads: a line or a range, a slash list, an
/// open end (`N+`) and a sentence's full stop, or grep's colon after a full
/// citation. Any other token fails.
static WELL_FORMED: LazyLock<[Regex; 2]> = LazyLock::new(|| {
    let item = format!(r"\d+(?:{RANGE}\d+)?(?:/\d+(?:{RANGE}\d+)?)*");
    [
        compile(&format!(r"^(?:{item}\+?\.?)\z")),
        compile(&format!(r"^(?:{item}\+?[.:]?)\z")),
    ]
});

/// The label-beside-citation forms, tried in order on the citation's line,
/// with the groups of their line number and label. A citation may carry the
/// disassembly's path; a label is a whole word.
static PAIRS: LazyLock<[(Regex, usize, usize); 3]> = LazyLock::new(|| {
    let head = r"(?:(?:\b[\w.-]+/)*ps4\.asm)?";
    let name = r"(?<![\w./])([A-Za-z_][A-Za-z0-9_]*)";
    [
        // `loc_5366`, ps4.asm:7596  /  `Label`; `ps4.asm:N`  /  `Label`, `:N`
        (
            compile(&format!(r"`?{name}`?\s*[,;]?\s*`?{head}:(\d+)")),
            2,
            1,
        ),
        // Label (ps4.asm:N) / `Label` (`reference/ps4disasm/ps4.asm:N`)
        (compile(&format!(r"`?{name}`?\s*\(\s*`?{head}:(\d+)")), 2, 1),
        // ps4.asm:N (Label)
        (
            compile(&format!(
                r"ps4\.asm:(\d+)(?:{RANGE}\d+)?`?\s*\(\s*`?([A-Za-z_][A-Za-z0-9_]*)`?\s*\)"
            )),
            1,
            2,
        ),
    ]
});

/// A global label at the start of a disassembly line: its name.
fn label_name(line: &str) -> Option<&str> {
    let bytes = line.as_bytes();
    let first = *bytes.first()?;
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return None;
    }
    let end = bytes
        .iter()
        .position(|byte| !(byte.is_ascii_alphanumeric() || *byte == b'_'))?;
    (bytes[end] == b':').then(|| &line[..end])
}

/// A label that names a branch target inside a routine, not a routine: the
/// disassembly's anonymous `loc_<address>` and its named loops.
fn is_local(name: &str) -> bool {
    let anonymous = name
        .strip_prefix("loc_")
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|byte| byte.is_ascii_hexdigit()));
    anonymous || name.ends_with("Loop")
}

/// The comment rule the disassembly puts between routines: `;`, spaces, then
/// ten or more `-` or `=`.
fn is_separator(line: &str) -> bool {
    let Some(rest) = line.strip_prefix(';') else {
        return false;
    };
    let rest = rest.trim_start_matches(is_space);
    rest.chars().take_while(|c| matches!(c, '-' | '=')).count() >= 10
}

/// `name -> (label line, body end)`, the body being the routine the label
/// opens or sits in. A retail routine carries its own branch targets, so the
/// body ends before the next separator comment or the next label that is not
/// local, whichever comes first, and at the file's end for the last.
pub fn labels(rows: &[&str]) -> HashMap<String, (usize, usize)> {
    let mut found = Vec::new();
    let mut separators = Vec::new(); // 0-based rows holding a separator comment
    for (row, line) in rows.iter().enumerate() {
        if let Some(name) = label_name(line) {
            found.push((name, row + 1));
        }
        if is_separator(line) {
            separators.push(row);
        }
    }
    let mut bounds = vec![0; found.len()];
    let mut following = None; // the next label that is not local, scanning back
    for (index, (name, number)) in found.iter().enumerate().rev() {
        bounds[index] = following.map_or(rows.len(), |line: usize| line - 1);
        if !is_local(name) {
            following = Some(*number);
        }
    }
    let mut ends = HashMap::new();
    for ((name, number), mut end) in found.into_iter().zip(bounds) {
        // The first separator at 0-based row `number` (the next line) or later.
        let index = separators.partition_point(|row| *row < number);
        if let Some(row) = separators.get(index)
            && *row < end
        {
            end = *row;
        }
        ends.entry(name.to_owned()).or_insert((number, end));
    }
    ends
}

/// The label named beside the citation on `line`, when a form names one.
fn paired_label<'t>(line: &'t str, citation: &Captures<str>) -> Option<&'t str> {
    let start = citation.get(2)?.start();
    for (pattern, number, name) in PAIRS.iter() {
        for found in captures_all(pattern, line) {
            if found
                .get(*number)
                .is_some_and(|group| group.start() == start)
            {
                return found.get(*name).map(|group| group.as_str());
            }
        }
    }
    None
}

/// A line number as written; one too long to be a line reads past every file.
fn number(digits: &str) -> u128 {
    digits.parse().unwrap_or(u128::MAX)
}

/// One citation read from a line.
enum Cited<'t> {
    /// A line or range; the match a label pairs with, None for a bare
    /// continuation, which has no label beside it.
    Lines(u128, u128, Option<Captures<'t, str>>),
    /// A malformed continuation's text.
    Malformed(&'t str),
}

/// Each citation on `line`, in order.
fn cited(line: &str) -> Vec<Cited<'_>> {
    let mut found = Vec::new();
    for cite in captures_all(&CITATION, line) {
        let (Some(whole), Some(first)) = (cite.get(0), cite.get(2)) else {
            continue;
        };
        let start = number(first.as_str());
        let end = cite.get(3).map_or(start, |last| number(last.as_str()));
        let mut position = whole.end();
        found.push(Cited::Lines(start, end, Some(cite)));
        while let Some(more) = match_at(&CONTINUATION, line, position) {
            let start = more.get(1).map_or(0, |first| number(first.as_str()));
            let end = more.get(2).map_or(start, |last| number(last.as_str()));
            position = more.get(0).map_or(position, |whole| whole.end());
            found.push(Cited::Lines(start, end, None));
        }
        if let Some(bad) = match_at(&BAD_CONTINUATION, line, position).and_then(|bad| bad.get(1)) {
            found.push(Cited::Malformed(bad.as_str()));
        }
    }
    found
}

/// Whether `label` occurs as a whole word in `lines`.
fn uses(lines: &[&str], label: &str) -> bool {
    lines.iter().any(|line| {
        line.match_indices(label).any(|(at, _)| {
            let before = line[..at].chars().next_back();
            let after = line[at + label.len()..].chars().next();
            !before.is_some_and(is_word) && !after.is_some_and(is_word)
        })
    })
}

/// What one file's citations came to.
#[derive(Default)]
struct Tally {
    mismatches: Vec<String>,
    citations: usize,
    verified: usize,
    use_sites: usize,
    unverified: usize,
}

/// A file's text, or None for a binary file (one holding a NUL byte) or one
/// that cannot be read, such as a dangling link: every text file of the
/// change is scanned, C, patches and tapes included, whatever its suffix.
fn text_of(path: &Path) -> Option<String> {
    let data = fs::read(path).ok()?;
    (!data.contains(&0)).then(|| decode_lossy(&data))
}

fn check_file(
    name: &str,
    text: &str,
    disasm: &[&str],
    bodies: &HashMap<String, (usize, usize)>,
) -> Tally {
    let mut tally = Tally::default();
    let total = disasm.len() as u128;
    for (index, line) in splitlines(text).into_iter().enumerate() {
        let number = index + 1;
        for token in captures_all(&TOKEN, line) {
            let full = token.name("full").is_some();
            let body = token.get(2).map_or("", |body| body.as_str());
            if search(&WELL_FORMED[usize::from(full)], body).is_none() {
                let whole = token.get(0).map_or("", |whole| whole.as_str());
                tally
                    .mismatches
                    .push(format!("{name}:{number}: {whole} is not a line citation"));
            }
        }
        for citation in cited(line) {
            let (start, end, cite) = match citation {
                Cited::Malformed(text) => {
                    tally
                        .mismatches
                        .push(format!("{name}:{number}: {text} is not a line citation"));
                    continue;
                }
                Cited::Lines(start, end, cite) => (start, end, cite),
            };
            tally.citations += 1;
            if start < 1 || end > total || start > end {
                tally.mismatches.push(format!(
                    "{name}:{number}: ps4.asm:{start}-{end} is past the disassembly's {total} lines"
                ));
                continue;
            }
            let label = cite.as_ref().and_then(|cite| paired_label(line, cite));
            let Some((label, (first, last))) =
                label.and_then(|label| bodies.get(label).map(|body| (label, *body)))
            else {
                tally.unverified += 1;
                continue;
            };
            // Both ends are within the disassembly's line count here.
            let (start, end) = (start as usize, end as usize);
            if first <= start && end <= last {
                tally.verified += 1;
            } else if uses(&disasm[start - 1..end], label) {
                tally.use_sites += 1;
            } else {
                tally.mismatches.push(format!(
                    "{name}:{number}: {label} is at line {first}-{last}, not ps4.asm:{start}-{end}"
                ));
            }
        }
    }
    tally
}

/// `(mismatch lines, summary)` for `files` at `root`, read against the
/// disassembly at `disasm` (default: `DISASM` under `root`); an absent
/// disassembly is reported as skipped and has no mismatches.
pub fn run(root: &Path, disasm: Option<&Path>, files: &[String]) -> (Vec<String>, String) {
    let disasm = disasm.map_or_else(|| root.join(DISASM), Path::to_path_buf);
    let Some(source) = disasm.is_file().then(|| read_text_lossy(&disasm)).flatten() else {
        return (Vec::new(), format!("citations: skipped (no {DISASM})"));
    };
    let rows = splitlines(&source);
    let bodies = labels(&rows);
    let tallies = parallel::map(files, |name| match text_of(&root.join(name)) {
        Some(text) if text.contains("ps4.asm:") => check_file(name, &text, &rows, &bodies),
        _ => Tally::default(),
    });
    let mut total = Tally::default();
    for tally in tallies {
        total.mismatches.extend(tally.mismatches);
        total.citations += tally.citations;
        total.verified += tally.verified;
        total.use_sites += tally.use_sites;
        total.unverified += tally.unverified;
    }
    let summary = format!(
        "citations: {} citation(s), {} label-verified, {} use-site, {} unverified, {} mismatch(es)",
        total.citations,
        total.verified,
        total.use_sites,
        total.unverified,
        total.mismatches.len()
    );
    (total.mismatches, summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `text` with `A` spelled as the disassembly's name and `@` as a colon,
    /// so this file holds no citation of its own.
    fn cite(text: &str) -> String {
        text.replace('A', &["ps4", "asm"].join("."))
            .replace('@', ":")
    }

    #[test]
    fn routines_end_at_separators_and_the_next_routine() {
        let rows = [
            "Start:",
            "  jsr Helper",
            "loc_12:",
            "  rts",
            "; ----------",
            "Helper:",
            "HelperLoop:",
            "  rts",
        ];
        let bodies = labels(&rows);
        assert_eq!(bodies["Start"], (1, 4));
        assert_eq!(bodies["loc_12"], (3, 4));
        assert_eq!(bodies["Helper"], (6, 8));
        assert_eq!(bodies["HelperLoop"], (7, 8));
    }

    #[test]
    fn citations_continue_through_lists() {
        let line =
            cite("`Start` (A@2-3,7/8), @5, `A@9`, 153 entries; grep's A@4: rts, but not @6: here");
        let found: Vec<(u128, u128, bool)> = cited(&line)
            .into_iter()
            .filter_map(|cite| match cite {
                Cited::Lines(start, end, cite) => Some((start, end, cite.is_some())),
                Cited::Malformed(_) => None,
            })
            .collect();
        assert_eq!(
            found,
            [
                (2, 3, true),
                (7, 7, false),
                (8, 8, false),
                (5, 5, true),
                (9, 9, true),
                (4, 4, true)
            ]
        );
    }

    #[test]
    fn labels_pair_with_their_own_citation() {
        let line = cite("`Start` (A@2); A@6 (Helper)");
        let cites = captures_all(&CITATION, &line);
        assert_eq!(paired_label(&line, &cites[0]), Some("Start"));
        assert_eq!(paired_label(&line, &cites[1]), Some("Helper"));
        // The word right before a citation is its label, a form tried first.
        let line = cite("`Start` (A@2) and A@6 (Helper)");
        let cites = captures_all(&CITATION, &line);
        assert_eq!(paired_label(&line, &cites[1]), Some("and"));
    }

    #[test]
    fn malformed_tokens_and_continuations_fail() {
        let disasm = ["Start:", "  rts"];
        let bodies = labels(&disasm);
        let text = cite("A@0x12 and A@1,999oops and A@5 and `Start` (A@2)\n");
        let tally = check_file("n.md", &text, &disasm, &bodies);
        assert_eq!(
            tally.mismatches,
            [
                cite("n.md@1@ A@0x12 is not a line citation"),
                "n.md:1: 999oops is not a line citation".to_owned(),
                cite("n.md@1@ A@5-5 is past the disassembly's 2 lines"),
            ]
        );
        assert_eq!(
            (tally.citations, tally.verified, tally.unverified),
            (3, 1, 1)
        );
    }
}
