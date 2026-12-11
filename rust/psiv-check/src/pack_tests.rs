//! flake.nix's `packTests` list names tests that exist.
//!
//! CI never has the ROM-derived runtime pack, so flake.nix skips by name the
//! Rust tests that need one. A renamed or removed test leaves a stale entry
//! that silently skips nothing, and the next test that needs the pack fails
//! CI instead. This check reads the list and fails on an entry whose function
//! (its last `::` segment) no Rust source of the change defines.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use ra_ap_rustc_lexer::TokenKind;

use crate::Report;
use crate::lex::{nix, rust};

/// The file that owns the list.
pub const SOURCE: &str = "flake.nix";

/// The test names `flake.nix`'s `packTests` list holds, read by the Nix
/// lexer (comments are not entries); an error when the flake does not lex.
pub fn names(flake: &str) -> Result<Vec<String>, String> {
    let tokens = nix::tokens(flake)?;
    Ok(nix::string_list(&tokens, "packTests")
        .unwrap_or_default()
        .into_iter()
        .map(str::to_owned)
        .collect())
}

/// The `fn` names every Rust source in `sources` defines, read by the Rust
/// lexer: `fn` then a name in code, never in a comment or a string.
pub fn functions<'a>(sources: impl IntoIterator<Item = &'a str>) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    for source in sources {
        let code: Vec<rust::Token> = rust::tokens(source)
            .into_iter()
            .filter(|token| !rust::trivia(token.kind))
            .collect();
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
    let Ok(flake) = fs::read_to_string(root.join(SOURCE)) else {
        return Report {
            problems: Vec::new(),
            summary: vec!["pack tests: skipped (no flake.nix)".to_owned()],
        };
    };
    let names = match names(&flake) {
        Ok(names) => names,
        Err(error) => {
            return Report {
                problems: vec![format!(
                    "{SOURCE}: does not lex, so packTests is unread: {error}"
                )],
                summary: vec!["pack tests: flake.nix unread".to_owned()],
            };
        }
    };
    let sources: Vec<String> = files
        .iter()
        .filter(|file| file.ends_with(".rs"))
        .filter_map(|file| fs::read_to_string(root.join(file)).ok())
        .collect();
    let functions = functions(sources.iter().map(String::as_str));
    let stale = stale(&names, &functions);
    let problems = stale
        .iter()
        .map(|name| format!("{SOURCE}: packTests names {name}, which no Rust source defines"))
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

    const FLAKE: &str = r#"
      packTests = [
        # a comment, not an entry
        "a::b::real_one"
        "gone_test"
      ];
"#;

    #[test]
    fn a_stale_pack_test_is_named_and_a_defined_one_is_not() {
        let names = names(FLAKE).unwrap_or_default();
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
    fn a_flake_without_the_list_has_no_entries() {
        assert_eq!(names("packages = [ ];"), Ok(Vec::new()));
        assert!(names("packTests = [ \"open ];").is_err());
    }
}
