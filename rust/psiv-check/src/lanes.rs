//! Lane names in the comments and docstrings of the change's code (issue
//! #120): Python, Rust, GDScript and shell. A string, an identifier or
//! shell's `$#` is not a comment, so the same words there pass.

use std::collections::BTreeSet;
use std::path::Path;

use crate::parallel;
use crate::pycode::comments_and_docstrings;
use crate::records::LANE_NAME_RE;
use crate::regex::{find_all, search};
use crate::repo_files::select;
use crate::text::{is_space, read_text, splitlines};

/// The code whose comments and docstrings are read for lane names.
pub const CODE_PATTERNS: [&str; 4] = ["*.py", "*.rs", "*.gd", "*.sh"];

/// This file, which owns `LANE_NAME_EXEMPT`: the name a stale entry is reported under.
pub const SOURCE: &str = "rust/psiv-check/src/lanes.rs";

/// Where this crate's own examples of the rule live, by file and exact line
/// text: those lines name a lane on purpose.
pub const LANE_NAME_EXEMPT: [(&str, &str); 2] = [
    (
        "rust/psiv-check/src/records.rs",
        "/// (issue #120): a hyphenated name ending in \"lane\" (`oracle-lane's`,",
    ),
    (
        "rust/psiv-check/src/records.rs",
        "/// `battle-scout-lane`) or a lane id (`lane A4`, `lanes P88b`). A document",
    ),
];

/// The comment text of one code line, from `marker` (`//` or `#`) outside a
/// string literal to the line's end; a Rust `/* */` block is followed across
/// lines through `in_block`. A `#` counts only at the start of a word, so
/// shell's `$#` and `${#x}` are not comments.
fn quote_aware_comment(line: &str, marker: &str, in_block: &mut bool) -> Option<String> {
    let bytes = line.as_bytes();
    let slashes = marker == "//";
    let mut found: Vec<&str> = Vec::new();
    let mut quote: Option<u8> = None;
    let mut index = 0;
    while index < bytes.len() {
        if *in_block {
            match line[index..].find("*/") {
                None => {
                    found.push(&line[index..]);
                    return Some(found.join(" "));
                }
                Some(end) => {
                    found.push(&line[index..index + end]);
                    *in_block = false;
                    index += end + 2;
                    continue;
                }
            }
        }
        let byte = bytes[index];
        if let Some(open) = quote {
            if byte == b'\\' {
                index += 2;
                continue;
            }
            if byte == open {
                quote = None;
            }
        } else if slashes && line[index..].starts_with("'\"'") {
            index += 3; // Rust's character literal for a double quote
            continue;
        } else if byte == b'"' || (byte == b'\'' && !slashes) {
            quote = Some(byte);
        } else if line[index..].starts_with(marker)
            && (slashes || index == 0 || matches!(bytes[index - 1], b' ' | b'\t' | b';'))
        {
            found.push(&line[index..]);
            return Some(found.join(" "));
        } else if slashes && line[index..].starts_with("/*") {
            *in_block = true;
            index += 2;
            continue;
        }
        index += 1;
    }
    let joined = found.join(" ");
    (!joined.is_empty()).then_some(joined)
}

/// `(line, text)` of every comment and docstring line in the code file
/// `name` that could hold one of `needles`: a line holding none is not read,
/// beyond what a Rust `/* */` block needs to be followed across it.
pub fn code_comments(name: &str, text: &str, needles: &[&str]) -> Vec<(usize, String)> {
    if name.ends_with(".py") {
        return comments_and_docstrings(text);
    }
    let marker = if name.ends_with(".rs") { "//" } else { "#" };
    let mut in_block = false;
    let mut out = Vec::new();
    for (index, line) in splitlines(text).into_iter().enumerate() {
        let wanted = needles.is_empty() || needles.iter().any(|needle| line.contains(needle));
        let block_edge = marker == "//" && line.contains(if in_block { "*/" } else { "/*" });
        if !wanted && !block_edge {
            continue;
        }
        if let Some(comment) = quote_aware_comment(line, marker, &mut in_block)
            && !comment.is_empty()
        {
            out.push((index + 1, comment));
        }
    }
    out
}

/// One code file's lane-name problems, and the exempt lines it holds.
fn file_problems(
    root: &Path,
    name: &str,
    exempt: &[(&str, &str)],
) -> (Vec<String>, Vec<(String, String)>) {
    let mut problems = Vec::new();
    let mut matched = Vec::new();
    let Some(text) = read_text(&root.join(name)) else {
        return (problems, matched);
    };
    if !text.contains("lane") && !text.contains("Lane") {
        return (problems, matched);
    }
    let lines = splitlines(&text);
    for (number, comment) in code_comments(name, &text, &["lane", "Lane"]) {
        if search(&LANE_NAME_RE, &comment).is_none() {
            continue;
        }
        let stripped = lines
            .get(number - 1)
            .map_or("", |line| line.trim_matches(is_space));
        if exempt.contains(&(name, stripped)) {
            matched.push((name.to_owned(), stripped.to_owned()));
            continue;
        }
        for found in find_all(&LANE_NAME_RE, &comment) {
            problems.push(format!(
                "{name}:{number}: lane name ({}): say what the code does or which document owns the finding",
                found.as_str()
            ));
        }
    }
    (problems, matched)
}

/// Lane names in the comments and docstrings of `files`' code at `root`.
/// With `verify`, an `exempt` line that no file holds is a problem too.
pub fn lane_name_problems(
    root: &Path,
    files: &[String],
    exempt: &[(&str, &str)],
    verify: bool,
) -> Vec<String> {
    let code = select(files, &CODE_PATTERNS);
    let results = parallel::map(&code, |name| file_problems(root, name, exempt));
    let mut problems = Vec::new();
    let mut matched = BTreeSet::new();
    for (found, held) in results {
        problems.extend(found);
        matched.extend(held);
    }
    if verify {
        let mut stale: Vec<&(&str, &str)> = exempt
            .iter()
            .filter(|(name, line)| !matched.contains(&((*name).to_owned(), (*line).to_owned())))
            .collect();
        stale.sort();
        stale.dedup();
        for (name, line) in stale {
            problems.push(format!(
                "{SOURCE}: LANE_NAME_EXEMPT matches no line of {name}: {line}"
            ));
        }
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::code_comments;

    #[test]
    fn rust_comments_follow_blocks_and_skip_strings() {
        let text = "let x = 1; // lane A5\n/* the C8-lane's\n   block */ let y = '\"'; // and lane S7\nlet s = \"lane A6 // no\";\n";
        let found = code_comments("a.rs", text, &["lane"]);
        assert_eq!(
            found,
            [
                (1, "// lane A5".to_owned()),
                (2, " the C8-lane's".to_owned()),
                (3, "   block  // and lane S7".to_owned()),
            ]
        );
    }

    #[test]
    fn a_hash_starts_a_shell_comment_only_at_a_word() {
        assert_eq!(
            code_comments("c.sh", "echo \"$# lane\" n=${#x} # lane B1\n", &["lane"]),
            [(1, "# lane B1".to_owned())]
        );
    }
}
