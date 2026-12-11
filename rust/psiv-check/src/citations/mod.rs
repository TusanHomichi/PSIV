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

mod grammar;

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use crate::parallel;
use crate::text::{decode_lossy, is_space, is_word, read_text_lossy, splitlines};
use grammar::{Citation, citations, continuation, malformed_continuation, paired_label, tokens};

/// The disassembly, relative to the repository root.
pub const DISASM: &str = "reference/ps4disasm/ps4.asm";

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

/// One citation read from a line.
enum Cited<'t> {
    /// A line or range; the citation a label pairs with, None for a bare
    /// continuation, which has no label beside it.
    Lines(u128, u128, Option<Citation>),
    /// A malformed continuation's text.
    Malformed(&'t str),
}

/// Each citation on `line`, in order.
fn cited(line: &str) -> Vec<Cited<'_>> {
    let mut found = Vec::new();
    for citation in citations(line) {
        let mut position = citation.end;
        found.push(Cited::Lines(citation.first, citation.last, Some(citation)));
        while let Some((first, last, end)) = continuation(line, position) {
            position = end;
            found.push(Cited::Lines(first, last, None));
        }
        if let Some(text) = malformed_continuation(line, position) {
            found.push(Cited::Malformed(text));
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
        for token in tokens(line) {
            if !token.well_formed() {
                let whole = token.whole;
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
        let cites = citations(&line);
        assert_eq!(paired_label(&line, &cites[0]), Some("Start"));
        assert_eq!(paired_label(&line, &cites[1]), Some("Helper"));
        // The word right before a citation is its label, a form tried first.
        let line = cite("`Start` (A@2) and A@6 (Helper)");
        let cites = citations(&line);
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

    /// One line read as the check reads it: malformed tokens, then each
    /// citation with its label, continuation or malformed item.
    fn reading(line: &str) -> Vec<String> {
        let line = cite(line);
        let mut found: Vec<String> = tokens(&line)
            .into_iter()
            .filter(|token| !token.well_formed())
            .map(|token| format!("bad {}", token.whole.replace(&cite("A@"), "A@")))
            .collect();
        for citation in cited(&line) {
            found.push(match citation {
                Cited::Lines(first, last, Some(cite)) => {
                    format!("cite {first}-{last} {:?}", paired_label(&line, &cite))
                }
                Cited::Lines(first, last, None) => format!("more {first}-{last}"),
                Cited::Malformed(text) => format!("malformed {text}"),
            });
        }
        found
    }

    /// Edge cases the grammar was compared on against the patterns it
    /// replaced, frozen with the answers both gave.
    #[test]
    fn edge_cases_read_as_the_replaced_patterns_did() {
        let max = u128::MAX;
        for (line, expected) in [
            ("`B`  ,  A@5", vec!["cite 5-5 Some(\"B\")".to_owned()]),
            ("A@5 ( Label )", vec!["cite 5-5 Some(\"Label\")".to_owned()]),
            (
                "A@5` (`Label` )",
                vec!["cite 5-5 Some(\"Label\")".to_owned()],
            ),
            ("A@5-7 (Lab)", vec!["cite 5-7 Some(\"Lab\")".to_owned()]),
            (
                "x A@5 , 123 and @7@ and (@8)",
                vec![
                    "bad @7@".to_owned(),
                    "cite 5-5 Some(\"x\")".to_owned(),
                    "cite 8-8 Some(\"and\")".to_owned(),
                ],
            ),
            (
                "A@1 /  `200`, 3",
                vec!["cite 1-1 None".to_owned(), "more 200-200".to_owned()],
            ),
            (
                "A@1 , 200x",
                vec!["cite 1-1 None".to_owned(), "malformed 200x".to_owned()],
            ),
            (
                "A@1`/ 300y",
                vec!["cite 1-1 None".to_owned(), "malformed 300y".to_owned()],
            ),
            (
                "A@1/ 300y",
                vec![
                    "bad A@1/".to_owned(),
                    "cite 1-1 None".to_owned(),
                    "malformed 300y".to_owned(),
                ],
            ),
            (
                "A@1 /300y",
                vec!["cite 1-1 None".to_owned(), "malformed 300y".to_owned()],
            ),
            ("A@12..13/14+.", vec!["cite 12-13 None".to_owned()]),
            ("`Foo`;`A@9`", vec!["cite 9-9 Some(\"Foo\")".to_owned()]),
            ("Label , @4", vec!["cite 4-4 Some(\"Label\")".to_owned()]),
            (
                "@4@5 and A@4@",
                vec!["bad @4@5".to_owned(), "cite 4-4 Some(\"and\")".to_owned()],
            ),
            ("A@5\u{2013}6", vec!["cite 5-6 None".to_owned()]),
            (
                "A@5\u{2013}x",
                vec!["bad A@5\u{2013}x".to_owned(), "cite 5-5 None".to_owned()],
            ),
            (
                "A@5..",
                vec!["bad A@5..".to_owned(), "cite 5-5 None".to_owned()],
            ),
            (
                "A@99999999999999999999999999999999999999999",
                vec![format!("cite {max}-{max} None")],
            ),
            (
                "A@1,2.",
                vec!["cite 1-1 None".to_owned(), "more 2-2".to_owned()],
            ),
            (
                "A@1,2.x",
                vec!["cite 1-1 None".to_owned(), "malformed 2.x".to_owned()],
            ),
            ("A@1,2 .", vec!["cite 1-1 None".to_owned()]),
        ] {
            let expected: Vec<String> = expected
                .iter()
                .map(|item| cite(item).replace(&cite("A@"), "A@"))
                .collect();
            assert_eq!(reading(line), expected, "{line}");
        }
    }
}
