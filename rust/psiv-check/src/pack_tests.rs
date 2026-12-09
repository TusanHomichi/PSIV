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
use std::sync::LazyLock;

use fancy_regex::Regex;

use crate::Report;
use crate::regex::{captures_all, compile};

/// The file that owns the list.
pub const SOURCE: &str = "flake.nix";

static LIST: LazyLock<Regex> = LazyLock::new(|| compile(r"(?s)packTests\s*=\s*\[(.*?)\];"));
static ENTRY: LazyLock<Regex> = LazyLock::new(|| compile(r#""([^"]+)""#));
static FUNCTION: LazyLock<Regex> = LazyLock::new(|| compile(r"\bfn\s+([A-Za-z_][A-Za-z0-9_]*)"));

/// The test names `flake.nix`'s `packTests` list holds, comments left out.
pub fn names(flake: &str) -> Vec<String> {
    let Some(list) = captures_all(&LIST, flake)
        .first()
        .and_then(|caps| caps.get(1))
    else {
        return Vec::new();
    };
    let entries = list
        .as_str()
        .lines()
        .map(|line| line.split('#').next().unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n");
    captures_all(&ENTRY, &entries)
        .iter()
        .filter_map(|caps| caps.get(1).map(|entry| entry.as_str().to_owned()))
        .collect()
}

/// The `fn` names every Rust source in `sources` defines.
pub fn functions<'a>(sources: impl IntoIterator<Item = &'a str>) -> BTreeSet<String> {
    sources
        .into_iter()
        .flat_map(|source| {
            captures_all(&FUNCTION, source)
                .into_iter()
                .filter_map(|caps| caps.get(1).map(|name| name.as_str().to_owned()))
                .collect::<Vec<_>>()
        })
        .collect()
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
    let names = names(&flake);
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
        let names = names(FLAKE);
        assert_eq!(names, ["a::b::real_one", "gone_test"]);
        let defined = functions(["#[test]\nfn real_one() {}\n"]);
        assert_eq!(stale(&names, &defined), ["gone_test"]);
        // The positive control: nothing stale once both exist.
        let defined = functions(["fn real_one() {}\nfn gone_test() {}\n"]);
        assert!(stale(&names, &defined).is_empty());
    }

    #[test]
    fn a_flake_without_the_list_has_no_entries() {
        assert!(names("packages = [ ];").is_empty());
    }
}
