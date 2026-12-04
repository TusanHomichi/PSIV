//! The documentation check: every Markdown file of the change, its relative
//! links and heading anchors, the paths its shell blocks name, its `yaml`
//! blocks, and what a document may not be or say (`records`).
//!
//! Fenced code blocks and inline code are skipped as content. A relative
//! `[text](target)` link, `target#anchor` included, must resolve to a file or
//! directory; a bare `#anchor` points at the current file; links with a scheme
//! or host and site-absolute links are passed over uncounted. An anchor must
//! be a heading's GitHub slug. Every `yaml` (or `yml`) block must parse, and
//! none may hold a task graph. Inside a `bash`, `sh`, `shell` or `console`
//! block, every token naming a path under `CHECKED_PATH_PREFIXES` must exist,
//! and a token with a `*` or `?` must match a file of the change. A path Git
//! ignores is a local input (`AGENTS.md`, "Protect local inputs and
//! evidence"), so a link or command naming one passes.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use yaml_rust2::{Yaml, YamlLoader};

use crate::lanes::{LANE_NAME_EXEMPT, lane_name_problems};
use crate::markdown::{
    Fenced, fence_language, fenced_lines, heading_slugs, link_targets, strip_inline_code,
};
use crate::parallel;
use crate::records::{
    DATED_ROW_RE, DATED_ROWS_LIMIT, EVIDENCE_PATH_RE, LANE_NAME_RE, Pin, host_home_paths,
    pinned_versions, record_name_problem, record_title_problem,
};
use crate::regex::{find_all, search};
use crate::repo_files::{ignored_paths, select};
use crate::shell::shell_words;
use crate::text::{dirname, exists, fnmatch, join, normpath, read_text, splitlines, unquote};

/// The top-level directories a command path is checked under.
const CHECKED_PATH_PREFIXES: [&str; 7] = [
    "docs/",
    "godot/",
    "oracle/",
    "psiv_tools/",
    "rust/",
    "tests/",
    "tools/",
];
/// What a command path may start with before its repository path. `$PWD/`
/// survives word splitting only when the quotes around it are stripped
/// first, so both spellings are read.
const PATH_STRIPPED_PREFIXES: [&str; 5] = ["./", "$PWD/", "${PWD}/", "\"$PWD/", "\"${PWD}/"];
const SHELL_PUNCTUATION: [char; 9] = ['.', ',', ';', ':', ')', ']', '}', '"', '\''];
pub const COMMAND_FENCE_LANGS: [&str; 4] = ["bash", "sh", "shell", "console"];
const YAML_FENCE_LANGS: [&str; 2] = ["yaml", "yml"];
/// Keys that make a `yaml` block a task graph.
const TASK_GRAPH_KEYS: [&str; 3] = ["depends_on", "next_action", "nodes"];

/// What the check inspected.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Counts {
    pub files: usize,
    pub links: usize,
    pub anchors: usize,
    pub command_paths: usize,
    pub yaml_blocks: usize,
}

/// A problem line, or one that stands only when Git does not ignore `path`.
enum Finding {
    Problem(String),
    UnlessIgnored { path: String, problem: String },
}

/// `(path, fragment)` of a link target, or None when it is not repository
/// content: a target with a scheme, a host or a leading slash.
fn split_link_target(raw: &str) -> Option<(String, String)> {
    let mut target = raw.trim();
    let bracketed = target.starts_with('<') && target.ends_with('>') && target.len() >= 2;
    if bracketed {
        target = target[1..target.len() - 1].trim();
    } else if target.split_whitespace().count() > 1 {
        target = target.split_whitespace().next().unwrap_or("");
    }
    let scheme = target.split_once(':').is_some_and(|(scheme, _)| {
        scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
    });
    if target.is_empty() || target.starts_with('/') || scheme {
        return None;
    }
    let (path, fragment) = target.split_once('#').unwrap_or((target, ""));
    Some((unquote(path), unquote(fragment)))
}

/// The repository path a shell word names, if any.
fn path_token(word: &str) -> Option<&str> {
    let word = PATH_STRIPPED_PREFIXES
        .iter()
        .find_map(|prefix| word.strip_prefix(prefix))
        .unwrap_or(word)
        .trim_end_matches(SHELL_PUNCTUATION);
    CHECKED_PATH_PREFIXES
        .iter()
        .any(|prefix| word.starts_with(prefix))
        .then_some(word)
}

/// The repository paths a command line names, in order; a `NAME=value`
/// word names its value too.
fn command_paths(line: &str) -> Vec<String> {
    let mut found = Vec::new();
    for word in shell_words(line) {
        let mut candidates = vec![word.as_str()];
        if let Some((name, value)) = word.split_once('=')
            && !value.is_empty()
            && name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            candidates.push(value);
        }
        found.extend(
            candidates
                .into_iter()
                .filter_map(path_token)
                .map(str::to_owned),
        );
    }
    found
}

/// The `TASK_GRAPH_KEYS` that any mapping inside parsed yaml `data` holds.
fn task_graph_keys(data: &Yaml, found: &mut Vec<&'static str>) {
    match data {
        Yaml::Hash(map) => {
            for (key, value) in map {
                if let Yaml::String(key) = key
                    && let Some(graph) = TASK_GRAPH_KEYS.iter().find(|graph| **graph == key)
                    && !found.contains(graph)
                {
                    found.push(graph);
                }
                task_graph_keys(value, found);
            }
        }
        Yaml::Array(items) => items.iter().for_each(|item| task_graph_keys(item, found)),
        _ => {}
    }
}

/// The parser's reason in the check's form: a scanner error reads "while
/// <context>, <problem>", and the check joins context and problem with "; ".
fn yaml_reason(info: &str) -> String {
    match info
        .strip_prefix("while ")
        .and_then(|rest| rest.split_once(", "))
    {
        Some((context, problem)) => format!("while {context}; {problem}"),
        None => info.to_owned(),
    }
}

/// A problem when the `yaml` block opened at `line` does not parse, or
/// parses to a task graph.
fn check_yaml(name: &str, line: usize, body: &[&str]) -> Option<String> {
    let documents = match YamlLoader::load_from_str(&body.join("\n")) {
        Ok(documents) => documents,
        Err(error) => {
            // The mark is where the broken construct opened (a quote's first
            // character), which is the line to fix.
            let at = line + error.marker().line();
            return Some(format!(
                "{name}:{at}: yaml block does not parse: {}",
                yaml_reason(error.info())
            ));
        }
    };
    if documents.len() > 1 {
        let at = line + 1;
        return Some(format!(
            "{name}:{at}: yaml block does not parse: expected a single document in the stream; but found another document"
        ));
    }
    let mut keys = Vec::new();
    documents
        .iter()
        .for_each(|document| task_graph_keys(document, &mut keys));
    keys.sort_unstable();
    (!keys.is_empty()).then(|| {
        format!(
            "{name}:{line}: yaml block is a task graph ({}): task graphs belong in issues and pull requests",
            keys.join(", ")
        )
    })
}

/// What one file's scan needs from the whole tree.
struct Tree<'a> {
    root: &'a Path,
    files: &'a [String],
    slugs: &'a HashMap<String, HashSet<String>>,
    pins: &'a [Pin],
}

impl Tree<'_> {
    /// The finding and the link/anchor counts for one link target.
    fn check_link(&self, source: &str, line: usize, raw: &str) -> (Option<Finding>, usize, usize) {
        let Some((path, fragment)) = split_link_target(raw) else {
            return (None, 0, 0);
        };
        let target = if path.is_empty() {
            source.to_owned()
        } else {
            normpath(&join(dirname(source), &path))
        };
        let raw = raw.trim();
        if target == ".." || target.starts_with("../") {
            let problem = format!("{source}:{line}: link climbs out of the repository: {raw}");
            return (Some(Finding::Problem(problem)), 1, 0);
        }
        if !path.is_empty() && !exists(self.root, &target) {
            let problem = format!("{source}:{line}: broken link target: {raw}");
            return (
                Some(Finding::UnlessIgnored {
                    path: target,
                    problem,
                }),
                1,
                0,
            );
        }
        match self.slugs.get(&target) {
            Some(anchors) if !fragment.is_empty() => {
                if anchors.contains(&fragment) {
                    return (None, 1, 1);
                }
                let place = if path.is_empty() {
                    format!("#{fragment}")
                } else {
                    format!("{target}#{fragment}")
                };
                (
                    Some(Finding::Problem(format!(
                        "{source}:{line}: broken anchor: {place}"
                    ))),
                    1,
                    1,
                )
            }
            _ => (None, 1, 0),
        }
    }

    /// The finding for one command path, if it names nothing in the change.
    fn check_command_path(&self, source: &str, line: usize, path: String) -> Option<Finding> {
        if path.contains(['*', '?']) {
            if self.files.iter().any(|name| fnmatch(name, &path)) {
                return None;
            }
            let problem = format!("{source}:{line}: command glob matches no tracked file: {path}");
            return Some(Finding::UnlessIgnored { path, problem });
        }
        if exists(self.root, &path) {
            return None;
        }
        let problem = format!("{source}:{line}: command path not found: {path}");
        Some(Finding::UnlessIgnored { path, problem })
    }

    /// The per-line rules every line is held to, fenced or not.
    fn line_rules(
        &self,
        name: &str,
        line: &Fenced,
        home: &mut Vec<Finding>,
        evidence: &mut Vec<Finding>,
    ) {
        let (number, text) = (line.index + 1, line.text);
        for path in host_home_paths(text) {
            home.push(Finding::Problem(format!(
                "{name}:{number}: host-absolute home path: {path}"
            )));
        }
        for pin in self.pins {
            if let Some(found) = pin.written_in(text) {
                let file = pin.file;
                home.push(Finding::Problem(format!(
                    "{name}:{number}: pinned version {found} written out: point at {file}, its one owner"
                )));
            }
        }
        if text.contains("build/") {
            for found in find_all(&EVIDENCE_PATH_RE, text) {
                evidence.push(Finding::Problem(format!(
                    "{name}:{number}: run evidence path ({}): receipts belong in commits, issues and pull requests",
                    found.as_str()
                )));
            }
        }
        if text.contains("lane") || text.contains("Lane") {
            for found in find_all(&LANE_NAME_RE, text) {
                evidence.push(Finding::Problem(format!(
                    "{name}:{number}: lane name ({}): say what was found and how to reproduce it; who found it is in the Git log",
                    found.as_str()
                )));
            }
        }
    }

    /// One Markdown file's findings and counts, read in one pass over its lines.
    fn markdown(&self, name: &str, text: &str) -> (Vec<Finding>, Counts) {
        let lines = splitlines(text);
        let mut counts = Counts {
            files: 1,
            ..Counts::default()
        };
        let mut findings: Vec<Finding> = [
            record_name_problem(name),
            record_title_problem(name, &lines),
        ]
        .into_iter()
        .flatten()
        .map(Finding::Problem)
        .collect();
        let (mut home, mut evidence, mut fenced, mut dated) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let mut block: Option<(usize, Vec<&str>)> = None;
        for line in fenced_lines(&lines) {
            let number = line.index + 1;
            self.line_rules(name, &line, &mut home, &mut evidence);
            let language = line.info.map(fence_language);
            match language.as_deref() {
                Some(lang) if YAML_FENCE_LANGS.contains(&lang) => {
                    if !line.delimiter {
                        if let Some((_, body)) = block.as_mut() {
                            body.push(line.text);
                        }
                    } else if let Some((opened, body)) = block.take() {
                        counts.yaml_blocks += 1;
                        fenced.extend(check_yaml(name, opened, &body).map(Finding::Problem));
                    } else {
                        block = Some((number, Vec::new()));
                    }
                }
                None => {
                    if search(&DATED_ROW_RE, line.text).is_some() {
                        dated.push(number);
                    }
                    for raw in link_targets(&strip_inline_code(line.text)) {
                        let (found, links, anchors) = self.check_link(name, number, raw);
                        fenced.extend(found);
                        counts.links += links;
                        counts.anchors += anchors;
                    }
                }
                Some(lang) if COMMAND_FENCE_LANGS.contains(&lang) => {
                    for path in command_paths(line.text) {
                        counts.command_paths += 1;
                        fenced.extend(self.check_command_path(name, number, path));
                    }
                }
                Some(_) => {}
            }
        }
        if dated.len() >= DATED_ROWS_LIMIT {
            evidence.push(Finding::Problem(format!(
                "{name}:{}: dated receipt ledger ({} table rows open with a date): runs and receipts belong in commits, issues and pull requests",
                dated[0],
                dated.len()
            )));
        }
        findings.extend(home);
        findings.extend(evidence);
        findings.extend(fenced);
        (findings, counts)
    }
}

/// Every Markdown problem in the change at `root`, then the lane names in its
/// code, with the counts of what was inspected. `verify` holds this crate's
/// own exemptions to the tree, which is only right in its own repository.
pub fn check_tree(root: &Path, files: &[String], verify: bool) -> (Vec<String>, Counts) {
    let markdown = select(files, &["*.md"]);
    let texts: Vec<(String, String)> = parallel::map(&markdown, |name| {
        read_text(&root.join(name)).map(|text| (name.clone(), text))
    })
    .into_iter()
    .flatten()
    .collect();
    let slugs: HashMap<String, HashSet<String>> = parallel::map(&texts, |(name, text)| {
        (name.clone(), heading_slugs(&splitlines(text)))
    })
    .into_iter()
    .collect();
    let pins = pinned_versions(root);
    let tree = Tree {
        root,
        files,
        slugs: &slugs,
        pins: &pins,
    };
    let scanned = parallel::map(&texts, |(name, text)| tree.markdown(name, text));

    let pending: Vec<&str> = scanned
        .iter()
        .flat_map(|(findings, _)| findings)
        .filter_map(|finding| match finding {
            Finding::UnlessIgnored { path, .. } => Some(path.as_str()),
            Finding::Problem(_) => None,
        })
        .collect();
    let ignored = ignored_paths(pending, root);
    let mut counts = Counts::default();
    let mut problems = Vec::new();
    for (findings, found) in scanned {
        counts.files += found.files;
        counts.links += found.links;
        counts.anchors += found.anchors;
        counts.command_paths += found.command_paths;
        counts.yaml_blocks += found.yaml_blocks;
        for finding in findings {
            match finding {
                Finding::Problem(problem) => problems.push(problem),
                Finding::UnlessIgnored { path, problem } if !ignored.contains(&path) => {
                    problems.push(problem)
                }
                Finding::UnlessIgnored { .. } => {}
            }
        }
    }
    problems.extend(lane_name_problems(root, files, &LANE_NAME_EXEMPT, verify));
    (problems, counts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_targets_split_and_skip() {
        assert_eq!(
            split_link_target(" a.md#b \"title\""),
            Some(("a.md".into(), "b".into()))
        );
        assert_eq!(
            split_link_target("<a b.md>"),
            Some(("a b.md".into(), "".into()))
        );
        assert_eq!(
            split_link_target("a%20b.md"),
            Some(("a b.md".into(), "".into()))
        );
        for skipped in ["https://x/y", "mailto:a@b", "//host/p", "/docs/a.md", ""] {
            assert_eq!(split_link_target(skipped), None, "{skipped}");
        }
    }

    #[test]
    fn command_paths_read_prefixes_and_assignments() {
        assert_eq!(
            command_paths(
                "./tools/run.sh docs/*.md X=tests/a.py \"$PWD/tools/b.sh\" rust/x, # tools/c"
            ),
            [
                "tools/run.sh",
                "docs/*.md",
                "tests/a.py",
                "tools/b.sh",
                "rust/x"
            ]
        );
    }

    #[test]
    fn a_broken_yaml_quote_names_its_opening_line() {
        let body = [
            "outcome: \"a route\"",
            "nodes:",
            "  - id: C",
            "    evidence: [\"one\", \"two]",
            "    state: ready",
        ];
        let problem = check_yaml("g.md", 3, &body).unwrap_or_default();
        assert!(
            problem.starts_with("g.md:7: yaml block does not parse: "),
            "{problem}"
        );
        assert_eq!(
            check_yaml("p.md", 3, &["plan:", "  next_action: C3", "nodes: []"]).unwrap_or_default(),
            "p.md:3: yaml block is a task graph (next_action, nodes): task graphs belong in issues and pull requests"
        );
        assert_eq!(check_yaml("p.md", 3, &["a: [1]"]), None);
    }
}
