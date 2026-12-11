//! Lane names in the comments and docstrings of the change's code (issue
//! #120): Python, Rust, GDScript and shell. A string, an identifier or
//! shell's `$#` is not a comment, so the same words there pass.

use std::collections::BTreeSet;
use std::path::Path;

use crate::lex::python::comments_and_docstrings;
use crate::lex::{Class, spans};
use crate::parallel;
use crate::prose::lane_names;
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
        "rust/psiv-check/src/prose.rs",
        "/// (issue #120): a hyphenated name ending in \"lane\" (`oracle-lane's`,",
    ),
    (
        "rust/psiv-check/src/prose.rs",
        "/// `battle-scout-lane`) or a lane id (`lane A4`, `lanes P88b`). A document",
    ),
];

/// `(line, text)` of every comment line, and in Python every docstring
/// line, of the code file `name`, read by its language's lexer; an error
/// when the file does not lex.
pub fn code_comments(name: &str, text: &str) -> Result<Vec<(usize, String)>, String> {
    let spans = spans(name, text).unwrap_or_else(|| Ok(Vec::new()))?;
    if name.ends_with(".py") {
        return Ok(comments_and_docstrings(text));
    }
    Ok(spans
        .into_iter()
        .filter(|span| span.class == Class::Comment)
        .map(|span| (span.line, span.text.to_owned()))
        .collect())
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
    let comments = match code_comments(name, &text) {
        Ok(comments) => comments,
        Err(error) => {
            problems.push(format!(
                "{name}: does not lex, so its comments are unread: {error}"
            ));
            return (problems, matched);
        }
    };
    for (number, comment) in comments {
        let names = lane_names(&comment);
        if names.is_empty() {
            continue;
        }
        let stripped = lines
            .get(number - 1)
            .map_or("", |line| line.trim_matches(is_space));
        if exempt.contains(&(name, stripped)) {
            matched.push((name.to_owned(), stripped.to_owned()));
            continue;
        }
        for (_, found) in names {
            problems.push(format!(
                "{name}:{number}: lane name ({found}): say what the code does or which document owns the finding"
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

    fn comments(name: &str, text: &str) -> Vec<(usize, String)> {
        code_comments(name, text).unwrap_or_else(|error| panic!("{error}"))
    }

    #[test]
    fn rust_comments_follow_blocks_and_skip_strings() {
        let text = "let x = 1; // lane A5\n/* the C8-lane's\n   block */ let y = '\"'; // and lane S7\nlet s = \"lane A6 // no\";\n";
        assert_eq!(
            comments("a.rs", text),
            [
                (1, " lane A5".to_owned()),
                (2, " the C8-lane's".to_owned()),
                (3, "   block ".to_owned()),
                (3, " and lane S7".to_owned()),
            ]
        );
    }

    #[test]
    fn a_hash_starts_a_shell_comment_only_at_a_word() {
        assert_eq!(
            comments("c.sh", "echo \"$# lane\" n=${#x} # lane B1\n"),
            [(1, " lane B1".to_owned())]
        );
    }

    #[test]
    fn gdscript_comments_skip_strings() {
        assert_eq!(
            comments(
                "tools/native/native_battle_load.gd",
                "var s = \"# lane A6\" # lane B2\n## doc\n"
            ),
            [(1, " lane B2".to_owned()), (2, "# doc".to_owned())]
        );
        assert!(code_comments("tools/native/native_battle_load.gd", "var s = \"open\n").is_err());
    }
}
