//! `rust/psiv-check/pack-tests.txt` names tests that exist.
//!
//! CI never has the ROM-derived runtime pack, so `.github/workflows/ci.yml`
//! skips by name the Rust tests listed in `rust/psiv-check/pack-tests.txt`.
//! A renamed or removed test leaves a stale entry that silently skips nothing,
//! and the next test that needs the pack fails CI instead. This check reads the
//! list and fails on an entry whose function (its last `::` segment) no Rust
//! source of the change defines.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use ra_ap_rustc_lexer::TokenKind;

use crate::Report;
use crate::lex::rust;

/// The file that owns the list.
pub const SOURCE: &str = "rust/psiv-check/pack-tests.txt";

/// The test names listed in `pack-tests.txt`: one entry per non-empty,
/// non-comment line (`#` starts a comment line).
pub fn names(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_owned)
        .collect()
}

/// The `fn` names every Rust source in `sources` defines, read by the Rust
/// lexer: `fn` then a name in code, never in a comment or a string.
pub fn functions<'a>(sources: impl IntoIterator<Item = &'a str>) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    for source in sources {
        let code = rust::code_tokens(&rust::tokens(source));
        for pair in code.windows(2) {
            let is_ident =
                |token: &rust::Token| matches!(token.kind, TokenKind::Ident | TokenKind::RawIdent);
            if pair[0].kind == TokenKind::Ident && pair[0].text == "fn" && is_ident(&pair[1]) {
                found.insert(rust::ident(&pair[1]).to_owned());
            }
        }
    }
    found
}

/// The entries whose function (the last `::` segment) `functions` lacks.
pub fn stale(names: &[String], functions: &BTreeSet<String>) -> Vec<String> {
    names
        .iter()
        .filter(|name| {
            let function = name.rsplit("::").next().unwrap_or(name);
            !functions.contains(function)
        })
        .cloned()
        .collect()
}

/// The check at `root` over the change's `files`.
pub fn check(root: &Path, files: &[String]) -> Report {
    let Ok(text) = fs::read_to_string(root.join(SOURCE)) else {
        return Report {
            problems: Vec::new(),
            summary: vec![format!("pack tests: skipped (no {SOURCE})")],
        };
    };
    let names = names(&text);
    let sources: Vec<String> = files
        .iter()
        .filter(|file| file.ends_with(".rs"))
        .filter_map(|file| fs::read_to_string(root.join(file)).ok())
        .collect();
    let functions = functions(sources.iter().map(String::as_str));
    let stale = stale(&names, &functions);
    let problems = stale
        .iter()
        .map(|name| format!("{SOURCE}: names {name}, which no Rust source defines"))
        .collect();
    Report {
        problems,
        summary: vec![format!(
            "checked {} pack test(s) against {} Rust function(s)",
            names.len(),
            functions.len()
        )],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = r#"
# a comment, not an entry

a::b::real_one
  # indented comment
gone_test
"#;

    #[test]
    fn a_stale_pack_test_is_named_and_a_defined_one_is_not() {
        let names = names(LIST);
        assert_eq!(names, ["a::b::real_one", "gone_test"]);
        // A name in a comment or a string defines nothing.
        let defined = functions([
            "#[test]\nfn real_one() {}\n// fn gone_test\nconst S: &str = \"fn gone_test\";\n",
        ]);
        assert_eq!(stale(&names, &defined), ["gone_test"]);
        // The positive control: nothing stale once both exist.
        let defined = functions(["fn real_one() {}\nfn gone_test() {}\n"]);
        assert!(stale(&names, &defined).is_empty());
    }

    #[test]
    fn comments_and_blank_lines_have_no_entries() {
        assert_eq!(names("# only comment\n\n   \n"), Vec::<String>::new());
    }
}
