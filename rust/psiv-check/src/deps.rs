//! The kit dependency rule: no `kit-*` crate under `rust/` depends on a
//! `psiv-*` crate, so the kit crates stay game-independent and reusable.
//!
//! Every dependency table of each kit manifest counts: `[dependencies]`,
//! `[dev-dependencies]`, `[build-dependencies]`, their `[target.<cfg>.*]`
//! forms and the `[dependencies.<name>]` table form. A dependency is named by
//! its `package = "..."` when it renames one, else by its key; a
//! `workspace = true` entry is read through `rust/Cargo.toml`'s
//! `[workspace.dependencies]`, and a `path = "..."` names the crate directory
//! it points at. Any of those starting `psiv-` or `psiv_` fails.
//!
//! The manifests are read here rather than through `cargo metadata`, so the
//! hosted documentation check, which has no cargo, runs the rule too.

use std::collections::BTreeMap;
use std::path::Path;

/// The workspace manifest, holding `[workspace.dependencies]`.
pub const WORKSPACE_MANIFEST: &str = "rust/Cargo.toml";

/// One dependency entry: its key and what it says about the crate.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Dep {
    key: String,
    package: Option<String>,
    path: Option<String>,
    workspace: bool,
    line: usize,
}

/// Whether `file` (repository-relative) is a kit crate's manifest.
fn is_kit_manifest(file: &str) -> bool {
    file.strip_prefix("rust/")
        .and_then(|rest| rest.strip_prefix("kit-"))
        .and_then(|rest| rest.strip_suffix("/Cargo.toml"))
        .is_some_and(|name| !name.is_empty() && !name.contains('/'))
}

/// Whether a section header (without brackets) is a dependency table, and the
/// dependency key when it is the `[dependencies.<key>]` form.
fn dependency_section(header: &str) -> Option<Option<String>> {
    let header = header.trim();
    let rest = match header.strip_prefix("target.") {
        // `target.'cfg(..)'.dependencies`: skip the quoted or bare cfg segment.
        Some(rest) => {
            let after = match rest.chars().next() {
                Some(quote @ ('\'' | '"')) => {
                    let end = rest[1..].find(quote)? + 2;
                    &rest[end..]
                }
                _ => &rest[rest.find('.')?..],
            };
            after.strip_prefix('.')?
        }
        None => header,
    };
    for table in ["dependencies", "dev-dependencies", "build-dependencies"] {
        if rest == table {
            return Some(None);
        }
        if let Some(key) = rest.strip_prefix(table).and_then(|k| k.strip_prefix('.')) {
            return Some(Some(unquote(key).to_owned()));
        }
    }
    None
}

fn unquote(text: &str) -> &str {
    let text = text.trim();
    text.strip_prefix('"')
        .and_then(|t| t.strip_suffix('"'))
        .or_else(|| text.strip_prefix('\'').and_then(|t| t.strip_suffix('\'')))
        .unwrap_or(text)
}

/// `line` without a trailing `#` comment outside quotes.
fn strip_comment(line: &str) -> &str {
    let mut quote = None;
    for (i, c) in line.char_indices() {
        match (quote, c) {
            (None, '"' | '\'') => quote = Some(c),
            (Some(q), _) if c == q => quote = None,
            (None, '#') => return &line[..i],
            _ => {}
        }
    }
    line
}

/// The string value of `field` inside an inline table body, if present.
fn inline_field(body: &str, field: &str) -> Option<String> {
    body.split(',').find_map(|part| {
        let (key, value) = part.split_once('=')?;
        (key.trim() == field).then(|| unquote(value.trim()).to_owned())
    })
}

/// Applies one `key = value` line of a dependency table to `dep`.
fn apply_field(dep: &mut Dep, field: &str, value: &str) {
    match field {
        "package" => dep.package = Some(unquote(value).to_owned()),
        "path" => dep.path = Some(unquote(value).to_owned()),
        "workspace" => dep.workspace = value.trim() == "true",
        _ => {}
    }
}

/// Every dependency entry of one manifest, plus the entries of
/// `[workspace.dependencies]` keyed by name when `workspace_table` is set.
fn parse(text: &str, workspace_table: bool) -> Vec<Dep> {
    let mut deps: Vec<Dep> = Vec::new();
    // Some(None): a plain dependency table; Some(Some(i)): the table form of
    // deps[i]; None: any other section.
    let mut section: Option<Option<usize>> = None;
    for (index, raw) in text.lines().enumerate() {
        let line = strip_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        if let Some(header) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            let header = header.trim_matches(['[', ']']);
            let table = if workspace_table {
                match header.strip_prefix("workspace.") {
                    Some(rest) => dependency_section(rest),
                    None => None,
                }
            } else {
                dependency_section(header)
            };
            section = table.map(|key| {
                key.map(|key| {
                    deps.push(Dep {
                        key,
                        line: index + 1,
                        ..Dep::default()
                    });
                    deps.len() - 1
                })
            });
            continue;
        }
        let Some(current) = section else { continue };
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        if let Some(i) = current {
            apply_field(&mut deps[i], key, value);
            continue;
        }
        // `name = "1"`, `name = { .. }` or dotted `name.field = value`.
        let (name, field) = match key.split_once('.') {
            Some((name, field)) => (unquote(name), Some(field.trim())),
            None => (unquote(key), None),
        };
        let mut dep = Dep {
            key: name.to_owned(),
            line: index + 1,
            ..Dep::default()
        };
        match field {
            Some(field) => apply_field(&mut dep, field, value),
            None => {
                if let Some(body) = value.strip_prefix('{').and_then(|v| v.strip_suffix('}')) {
                    for field in ["package", "path", "workspace"] {
                        if let Some(v) = inline_field(body, field) {
                            apply_field(&mut dep, field, &v);
                        }
                    }
                }
            }
        }
        deps.push(dep);
    }
    deps
}

fn is_psiv_name(name: &str) -> bool {
    name.starts_with("psiv-") || name.starts_with("psiv_")
}

/// The `psiv-*` crate `dep` resolves to, if any.
fn psiv_crate(dep: &Dep, workspace: &BTreeMap<String, Dep>) -> Option<String> {
    let resolved = if dep.workspace {
        workspace.get(&dep.key).unwrap_or(dep)
    } else {
        dep
    };
    let package = resolved
        .package
        .clone()
        .or_else(|| dep.package.clone())
        .unwrap_or_else(|| dep.key.clone());
    if is_psiv_name(&package) {
        return Some(package);
    }
    let dir = resolved
        .path
        .as_deref()
        .and_then(|path| path.trim_end_matches('/').rsplit('/').next())
        .filter(|dir| is_psiv_name(dir))?;
    Some(dir.to_owned())
}

/// The problems of the kit dependency rule at `root` over `files`, and how
/// many kit manifests it read.
pub fn check(root: &Path, files: &[String]) -> (Vec<String>, usize) {
    let workspace: BTreeMap<String, Dep> = std::fs::read_to_string(root.join(WORKSPACE_MANIFEST))
        .map(|text| {
            parse(&text, true)
                .into_iter()
                .map(|dep| (dep.key.clone(), dep))
                .collect()
        })
        .unwrap_or_default();
    let mut problems = Vec::new();
    let mut manifests = 0;
    for file in files.iter().filter(|file| is_kit_manifest(file)) {
        manifests += 1;
        let text = match std::fs::read_to_string(root.join(file)) {
            Ok(text) => text,
            Err(error) => {
                problems.push(format!("{file}: cannot read: {error}"));
                continue;
            }
        };
        for dep in parse(&text, false) {
            if let Some(name) = psiv_crate(&dep, &workspace) {
                problems.push(format!(
                    "{file}:{}: kit crates stay game-independent: `{}` depends on the PSIV crate `{name}`",
                    dep.line, dep.key
                ));
            }
        }
    }
    (problems, manifests)
}

/// The one summary line for a run that read `manifests` kit manifests.
#[must_use]
pub fn summary(manifests: usize, problems: usize) -> String {
    format!("kit deps: checked {manifests} kit manifest(s); {problems} problem(s)")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(manifest: &str, workspace: &str) -> Vec<String> {
        let workspace: BTreeMap<String, Dep> = parse(workspace, true)
            .into_iter()
            .map(|dep| (dep.key.clone(), dep))
            .collect();
        parse(manifest, false)
            .iter()
            .filter_map(|dep| psiv_crate(dep, &workspace))
            .collect()
    }

    const WORKSPACE: &str = r#"
[workspace]
members = ["kit-pack"]

[workspace.dependencies]
serde = { version = "1" }
psiv-data = { path = "psiv-data" }
game = { path = "psiv-core" }
"#;

    #[test]
    fn every_dependency_table_form_is_read() {
        let manifest = r#"
[package]
name = "kit-x"
description = "psiv-data is not a dependency here"

[dependencies]
serde.workspace = true
psiv-data.workspace = true # direct
alias = { package = "psiv-runtime", version = "1" }

[dev-dependencies]
psiv-testkit = { path = "../psiv-testkit" }

[build-dependencies]
"psiv_core" = "1"

[target.'cfg(unix)'.dependencies]
psiv-sound = "1"

[target.x86_64-unknown-linux-gnu.dev-dependencies]
local = { path = "../psiv-compare" }

[dependencies.renamed]
package = "psiv-check"

[dependencies.ok]
version = "1"
"#;
        assert_eq!(
            names(manifest, WORKSPACE),
            [
                "psiv-data",
                "psiv-runtime",
                "psiv-testkit",
                "psiv_core",
                "psiv-sound",
                "psiv-compare",
                "psiv-check"
            ]
        );
    }

    #[test]
    fn workspace_entries_resolve_through_the_workspace_table() {
        assert_eq!(
            names("[dependencies]\ngame.workspace = true\n", WORKSPACE),
            ["psiv-core"]
        );
        assert!(names("[dependencies]\nserde = { workspace = true }\n", WORKSPACE).is_empty());
    }

    #[test]
    fn only_kit_crate_manifests_are_checked() {
        assert!(is_kit_manifest("rust/kit-pack/Cargo.toml"));
        assert!(!is_kit_manifest("rust/psiv-data/Cargo.toml"));
        assert!(!is_kit_manifest("rust/kit-pack/fuzz/Cargo.toml"));
        assert!(!is_kit_manifest("rust/kit-/Cargo.toml"));
    }
}
