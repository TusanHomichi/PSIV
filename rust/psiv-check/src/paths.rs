//! The code-path check (issue #114): tracked code names only repository
//! paths that exist.
//!
//! It reads every Rust, GDScript, Python, shell, C and Markdown file of the
//! change and the campaign's JSON routes (`SOURCE_PATTERNS`), comments,
//! string literals, prose and inline code alike (in Markdown, fenced blocks
//! and link targets are the documentation check's), and fails on:
//!
//! - a repository path (`docs/...`, `godot/...`, `oracle/...`,
//!   `psiv_tools/...`, `rust/...`, `tests/...`, `tools/...`, `.github/...`)
//!   that names neither a file nor a directory of the change. A path resolves
//!   beside the file that names it first (a Markdown link's way), then from
//!   the repository root, then, inside a Rust crate, from that crate
//!   (`tests/runner.rs`). A template (`oracle/states/{name}.json`,
//!   `tools/native/*.gd`) is checked up to its last whole directory, and a
//!   range of siblings (`docs/scenes/03_A.md..11_B.md`) at both ends;
//! - a climbing path (`../battle/BATTLE_RULES.md`), read beside its file and
//!   from its crate; one that climbs out of the repository is not checked;
//! - a path built on a crate's directory (`concat!(env!("CARGO_MANIFEST_DIR"),
//!   "/routes/main.json")` or `...).join("../x")`, on one line or several),
//!   and a Godot `res://` path, read from `godot/`;
//! - a bare file name (`native_alshline.gd`, `RUNNER_LOG.md`,
//!   `rust-toolchain.toml`) ending in `.md`, `.gd`, `.rs`, `.py` or `.toml`,
//!   or a hyphenated dotfile name (`.godot-version`), that resolves nowhere
//!   and that no file of the change ends with;
//! - a section of a Markdown file the file does not have: `path.md#anchor`
//!   must be a heading's slug, and a quoted name after the path
//!   (`` `path.md` "Heading" ``, `` `path.md`'s "Heading" ``, `path.md,
//!   "Heading"`, JSON's `path.md \"Heading\"`) must give a heading's leading
//!   words (its section number and a leading "The" may be left out) or open
//!   a bold paragraph label (`**Heading`). The quoted form is matched across
//!   consecutive comment lines (`//`, `///`, `//!`, `#`, `#:`) and
//!   consecutive prose lines of Markdown.
//!
//! In Python, a regular expression's escaped dot is read as a dot, so
//! `r"tools/godot\.py"` names `tools/godot.py`. A file that no longer exists
//! is cited by its commit instead: `RUNNER_LOG (commit 0faa91b^)`. A path Git
//! ignores is a local input and passes; so does a crate-relative spelling of
//! an ignored root path (`rust/psiv-core/build/x`).
//!
//! Not read, so a stale reference there passes: a section cited without
//! quotes, JSON outside the campaign routes, configuration files as sources,
//! a path assembled at run time from pieces, and a quoted section name
//! wrapped across lines of a string literal. Sources that name paths outside
//! the change on purpose are listed in `EXEMPT`, with the reason; an entry
//! that no longer matches its file is itself a problem, so the list cannot
//! rot.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::LazyLock;

use fancy_regex::Regex;

use crate::markdown::{fenced_lines, heading_slugs, slugify, without_link_targets};
use crate::parallel;
use crate::regex::{captures_all, compile, find_all};
use crate::repo_files::{ignored_paths, select};
use crate::text::{blank, dirname, join, normpath, read_text, read_text_lossy, splitlines};

/// This file, which owns `EXEMPT`: the name its own problems are reported under.
pub const SOURCE: &str = "rust/psiv-check/src/paths.rs";

/// The sources scanned: code, and the routes whose note strings cite docs.
const SOURCE_PATTERNS: [&str; 8] = [
    "*.rs",
    "*.gd",
    "*.py",
    "*.sh",
    "*.c",
    "*.h",
    "*.md",
    "rust/psiv-campaign/routes/*.json",
];
/// The top-level directories a repository path starts with.
const PATH_PREFIXES: [&str; 8] = [
    ".github",
    "docs",
    "godot",
    "oracle",
    "psiv_tools",
    "rust",
    "tests",
    "tools",
];

/// One source's exemption: every path in it (None), or these exact tokens.
pub type Exempt<'a> = (&'a str, Option<&'a [&'a str]>);

/// Sources that name paths outside the change on purpose. Each token must
/// still occur in its file, and each file must exist.
pub const EXEMPT: &[Exempt] = &[
    // This checker's own documentation and this table name examples.
    (SOURCE, None),
    // The other checks' unit tests name the files of the trees they build.
    ("rust/psiv-check/src/citations.rs", Some(&["n.md"])),
    (
        "rust/psiv-check/src/docs.rs",
        Some(&[
            "a.md",
            "b.md",
            "20b.md",
            "g.md",
            "p.md",
            "tests/a.py",
            "rust/x",
            "tools/c",
            "tools/run.sh",
            "tools/b.sh",
        ]),
    ),
    ("rust/psiv-check/src/lanes.rs", Some(&["a.rs"])),
    ("rust/psiv-check/src/markdown.rs", Some(&["b.md"])),
    (
        "rust/psiv-check/src/rom_tables.rs",
        Some(&["rust/psiv-pack/src/x.rs", "rust/psiv-core/src/x.rs"]),
    ),
    (
        "rust/psiv-check/src/size.rs",
        Some(&[
            "replay_fixtures/x.rs",
            "a/replay_fixtures/b/c.rs",
            "a.json.rs",
            "replay_fixturesx/y.rs",
        ]),
    ),
    (
        "rust/psiv-check/src/text.rs",
        Some(&[
            "docs/./a//b/../c.md",
            "docs/a/c.md",
            "../x",
            "docs/../../x",
            "docs/a.md",
            "a.md",
            "docs/a/b.md",
            "tools/run.py",
            "tools/xun.py",
        ]),
    ),
    // These build throwaway repositories and name the files they write there.
    ("rust/psiv-check/tests/docs.rs", None),
    ("rust/psiv-check/tests/docs_records.rs", None),
    ("rust/psiv-check/tests/paths.rs", None),
    ("rust/psiv-check/tests/repo_files.rs", None),
    ("rust/psiv-check/tests/size.rs", None),
    ("tests/test_repo_files.py", None),
    ("tests/test_feature_map.py", None),
    ("tests/test_gate_worktree.py", None),
    // The orphan guard's negative control builds a throwaway crate.
    (
        "rust/psiv-pack/tests/source_files.rs",
        Some(&[
            "elsewhere/pathed.rs",
            "src/plain.rs",
            "src/plain/child.rs",
            "src/dir/mod.rs",
            "src/dir/beside.rs",
            "src/elsewhere/pathed.rs",
            "src/elsewhere/under.rs",
            "src/inline/nested.rs",
            "src/after_lifetime.rs",
            "src/commented.rs",
            "src/blocked.rs",
            "src/quoted.rs",
            "src/raw.rs",
            "src/orphan.rs",
            "tests/top.rs",
            "tests/helper.rs",
            "tests/stray/inner.rs",
        ]),
    ),
    (
        "tests/test_oracle_battle_fixture_reload.py",
        Some(&["oracle/patches/probe.patch"]),
    ),
    (
        "tests/test_pr_gate.py",
        Some(&[
            "fake_gate.py",
            "summary.md",
            "second.md",
            "leave.py",
            "pr_gate-main.py",
            "argv.py",
            "caller.py",
        ]),
    ),
    // Capture-runner negative controls name a rejected path, a throwaway
    // duplicate driver, and the removed drivers whose absence they enforce.
    (
        "tests/test_oracle_capture_runner.py",
        Some(&[
            "../escape",
            "fifth_runner.py",
            "player_capture.py",
            "capture_route.py",
        ]),
    ),
    (
        "tests/test_local_inputs.py",
        Some(&[
            "oracle/fixtures/receipt.json",
            "oracle/fixtures/new.json",
            "rust/psiv-pack/lib.rs",
            "rust/psiv-data/lib.rs",
            "rust/psiv-core/lib.rs",
            "rust/psiv-pack/new.rs",
            "a.md",
            "../psiv-data",
        ]),
    ),
    // The launcher census's cases: launchers it reads from strings, not files.
    ("tests/test_run_root.py", None),
    (
        "tests/test_extract_stamp.py",
        Some(&[
            "a.py",
            "b.py",
            "unused.py",
            "sub/__init__.py",
            "sub/c.py",
            "../precious.txt",
            "../outside.json",
        ]),
    ),
    (
        "tests/test_route_abilities.py",
        Some(&["scene.md", "parent.rs", "child.rs"]),
    ),
    (
        "tests/test_oracle_host_binary.py",
        Some(&["oracle/new_launcher.py", "new_launcher.py"]),
    ),
    // Another extension's entry the test writes into a throwaway project's index.
    (
        "tests/test_godot.py",
        Some(&["res://addons/other/other.gdextension"]),
    ),
    // The stub game's script, written into a throwaway project.
    (
        "rust/psiv-native-verify/tests/temporary_palette_driver.rs",
        Some(&["res://stub_field.gd", "stub_field.gd"]),
    ),
    // Scripts and test modules the test writes and names in captured output.
    ("tests/test_certify.py", Some(&["fake_xvfb.py"])),
    (
        "tests/test_gate.py",
        Some(&[".../capture/gate_sample_fail.py", "sample_tests.py"]),
    ),
    // Scratch files a test or tool writes into its own output directory.
    ("tests/test_player_abilities.py", Some(&["ledger.md"])),
    ("tools/verify_native_route.py", Some(&["summary.md"])),
    ("docs/campaign/CAMPAIGN_RUNNER.md", Some(&["summary.md"])),
    // The house blocks' source files, in FieldmouseWorks/burrow.
    ("AGENTS.md", Some(&["house/prs.md", "house/rules.md"])),
    (
        "rust/psiv-core/src/battle/replay/stream.rs",
        Some(&["state.md"]),
    ),
    // Rust syntax quoted as an example: `#[path = "x.rs"] mod x;`.
    ("oracle/sweep/route_abilities.py", Some(&["x.rs"])),
];

const START: &str = r"(?<![\w./$~-])";
static PREFIXED_RE: LazyLock<Regex> = LazyLock::new(|| {
    let prefixes: Vec<String> = PATH_PREFIXES
        .iter()
        .map(|prefix| prefix.replace('.', r"\."))
        .collect();
    compile(&format!(
        r"{START}(?P<path>(?:{})/[\w./-]*[\w])(?P<after>[{{*<%\[$]?)(?:#(?P<anchor>[\w-]+))?",
        prefixes.join("|")
    ))
});
static BARE_RE: LazyLock<Regex> = LazyLock::new(|| {
    compile(&format!(
        r"{START}(?P<path>[\w.-]+(?:/[\w.-]+)*\.(?:md|gd|rs|py|toml))(?![\w])(?:#(?P<anchor>[\w-]+))?"
    ))
});
/// A hyphenated dotfile name, `.godot-version`: the root's pin files.
static DOTFILE_RE: LazyLock<Regex> =
    LazyLock::new(|| compile(&format!(r"{START}(?P<path>\.[a-z]\w*(?:-\w+)+)(?![\w.-])")));
/// A path that climbs first, `../battle/BATTLE_RULES.md`, `../../runtime-pack`.
static PARENT_RE: LazyLock<Regex> = LazyLock::new(|| {
    compile(&format!(
        r"{START}(?P<path>(?:\.\./)+[\w.-]+(?:/[\w.-]+)*)(?P<after>[{{*<%\[$]?)(?:#(?P<anchor>[\w-]+))?"
    ))
});
/// A Godot resource path, `res://field.tscn`; `res://` is the `godot/` directory.
static RES_RE: LazyLock<Regex> =
    LazyLock::new(|| compile(r"\bres://(?P<path>[\w./-]*[\w])(?P<after>[{*<%\[$]?)"));
/// A Rust path built on the crate's directory, on one line or several.
static MANIFEST_RE: LazyLock<Regex> = LazyLock::new(|| {
    compile(r#"env!\(\s*"CARGO_MANIFEST_DIR"\s*\)\s*\)?\s*(?:,|\.join\()\s*"(?P<path>[^"\n]*)""#)
});
/// A range of sibling files, `docs/scenes/03_A.md..11_B.md`; `../` is a parent.
static RANGE_RE: LazyLock<Regex> = LazyLock::new(|| compile(r"\.\.(?!/)"));
static QUOTED_HEADING_RE: LazyLock<Regex> = LazyLock::new(|| {
    compile(&format!(
        r#"{START}`?(?P<path>[\w./-]+\.md)`?(?:'s)?,? (?:§ ?)?\\?"(?P<heading>[^"\\]{{2,80}})\\?""#
    ))
});
/// The comment markers a wrapped citation continues behind, longest first.
static COMMENT_RE: LazyLock<Regex> = LazyLock::new(|| compile(r"^\s*(?://[/!]?|#:?)\s?"));
/// A heading slug's section number and leading "the", which a quoted name may leave out.
static SECTION_NUMBER_RE: LazyLock<Regex> = LazyLock::new(|| compile(r"^(?:\d+[a-z]?-)?(?:the-)?"));
static ESCAPED_DOT_RE: LazyLock<Regex> = LazyLock::new(|| compile(r"\\+\."));

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// A repository path.
    Path,
    /// A bare file name or a dotfile.
    Bare,
    /// A climbing path.
    Parent,
    /// A path already read from the root (`res://`, `CARGO_MANIFEST_DIR`).
    Root,
    /// A quoted section name, whose text is the anchor.
    Heading,
}

struct Reference {
    source: String,
    line: usize,
    path: String,
    anchor: Option<String>,
    kind: Kind,
}

/// The change's files and directories, and the anchors of its Markdown.
struct Tree<'a> {
    root: &'a Path,
    files: HashSet<&'a str>,
    dirs: HashSet<String>,
    crates: HashSet<String>,
    texts: HashMap<String, String>,
    slugs: HashMap<String, HashSet<String>>,
}

fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(head, _)| head)
}

impl<'a> Tree<'a> {
    fn new(root: &'a Path, files: &'a [String]) -> Self {
        let mut dirs = HashSet::new();
        for path in files {
            let mut directory = path.as_str();
            while let Some((head, _)) = directory.rsplit_once('/') {
                if !dirs.insert(head.to_owned()) {
                    break;
                }
                directory = head;
            }
        }
        let crates = files
            .iter()
            .filter_map(|path| path.strip_suffix("/Cargo.toml"))
            .map(str::to_owned)
            .collect();
        let files = files.iter().map(String::as_str).collect();
        Tree {
            root,
            files,
            dirs,
            crates,
            texts: HashMap::new(),
            slugs: HashMap::new(),
        }
    }

    fn exists(&self, path: &str) -> bool {
        self.files.contains(path) || self.dirs.contains(path)
    }

    /// The directory of the Rust crate `source` lives in, if any.
    fn crate_root<'s>(&self, source: &'s str) -> Option<&'s str> {
        let mut end = source.len();
        while let Some(at) = source[..end].rfind('/') {
            if self.crates.contains(&source[..at]) {
                return Some(&source[..at]);
            }
            end = at;
        }
        None
    }

    /// The file the bare `name` resolves to, the shortest match first.
    fn suffix_match(&self, name: &str) -> Option<String> {
        if self.files.contains(name) {
            return Some(name.to_owned());
        }
        let ending = format!("/{name}");
        self.files
            .iter()
            .filter(|path| path.ends_with(&ending))
            .min_by_key(|path| (path.len(), **path))
            .map(|path| (*path).to_owned())
    }

    fn text(&mut self, path: &str) -> &str {
        let root = self.root;
        self.texts
            .entry(path.to_owned())
            .or_insert_with(|| read_text_lossy(&root.join(path)).unwrap_or_default())
    }

    /// Whether Markdown `path` has the section `anchor` names: a `#anchor` is
    /// a heading's slug; a quoted name gives a heading's leading words (its
    /// section number and a leading "The" may be left out) or opens a bold
    /// paragraph label.
    fn names_section(&mut self, path: &str, anchor: &str, quoted: bool) -> bool {
        if !self.slugs.contains_key(path) {
            let slugs = heading_slugs(&splitlines(self.text(path)));
            self.slugs.insert(path.to_owned(), slugs);
        }
        let slugs = &self.slugs[path];
        if !quoted {
            return slugs.contains(anchor);
        }
        let slug = slugify(anchor);
        let prefix = format!("{slug}-");
        let named = slugs.iter().any(|found| {
            let bare = SECTION_NUMBER_RE.replace(found, "");
            [found.as_str(), &bare]
                .iter()
                .any(|found| *found == slug || found.starts_with(&prefix))
        });
        named || self.text(path).contains(&format!("**{anchor}"))
    }

    /// The paths `path` may name from `source`, in resolution order: beside
    /// `source`, from the root, and, inside a Rust crate, from the crate. A
    /// climbing path is read beside its file and from its crate only, and a
    /// root path is already from the root. Spellings that climb out of the
    /// repository are dropped.
    fn candidates(&self, source: &str, path: &str, kind: Kind) -> Vec<String> {
        let path = path.trim_end_matches('/');
        let mut found = Vec::new();
        if kind == Kind::Root {
            found.push(normpath(path));
        } else {
            found.push(normpath(&join(dirname(source), path)));
            if kind != Kind::Parent {
                found.push(normpath(path));
            }
            if let Some(krate) = self.crate_root(source) {
                found.push(normpath(&format!("{krate}/{path}")));
            }
        }
        let mut unique: Vec<String> = Vec::new();
        for candidate in found {
            if candidate != ".." && !candidate.starts_with("../") && !unique.contains(&candidate) {
                unique.push(candidate);
            }
        }
        unique
    }

    /// The paths whose being ignored makes `candidates` a local input: each
    /// candidate, and for one inside a crate, its crate-relative rest read
    /// from the root.
    fn ignore_spellings(&self, candidates: &[String]) -> Vec<String> {
        let mut found = candidates.to_vec();
        for candidate in candidates {
            if let Some(krate) = self.crate_root(candidate) {
                found.push(candidate[krate.len() + 1..].to_owned());
            }
        }
        found
    }
}

/// `(number, line)` to scan. In Markdown, fenced blocks and link targets are
/// the documentation check's, so they are left out here.
fn scan_lines(source: &str, text: &str) -> Vec<(usize, String)> {
    let lines = splitlines(text);
    if !source.ends_with(".md") {
        return lines
            .into_iter()
            .enumerate()
            .map(|(index, line)| (index + 1, line.to_owned()))
            .collect();
    }
    fenced_lines(&lines)
        .into_iter()
        .filter(|line| line.info.is_none())
        .map(|line| (line.index + 1, without_link_targets(line.text)))
        .collect()
}

/// `(line starts, text)` of each run a quoted section name can wrap across;
/// the starts are `(offset in text, line number)`. Consecutive comment lines
/// of code with their markers stripped, and consecutive non-blank prose lines
/// of Markdown, are one run; any other line is its own.
fn wrapped(source: &str, lines: &[(usize, String)]) -> Vec<(Vec<(usize, usize)>, String)> {
    let mut out = Vec::new();
    let mut run: Vec<(usize, String)> = Vec::new();
    let flush = |run: &mut Vec<(usize, String)>, out: &mut Vec<(Vec<(usize, usize)>, String)>| {
        if run.is_empty() {
            return;
        }
        let mut starts = Vec::new();
        let mut offset = 0;
        for (number, text) in run.iter() {
            starts.push((offset, *number));
            offset += text.len() + 1;
        }
        let joined = run
            .iter()
            .map(|(_, text)| text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        out.push((starts, joined));
        run.clear();
    };
    for (number, line) in lines {
        if source.ends_with(".md") {
            let stripped = line.trim();
            if !stripped.is_empty() {
                run.push((*number, stripped.to_owned()));
                continue;
            }
        } else if let Some(marker) = crate::regex::search(&COMMENT_RE, line) {
            run.push((*number, line[marker.end()..].trim().to_owned()));
            continue;
        }
        flush(&mut run, &mut out);
        out.push((vec![(0, *number)], line.clone()));
    }
    flush(&mut run, &mut out);
    out
}

/// The paths a range spells: `a/03_A.md..11_B.md` is `a/03_A.md` and `a/11_B.md`.
fn range_paths(path: &str) -> Vec<String> {
    let path = path.trim_end_matches('.');
    let mut pieces = Vec::new();
    let mut start = 0;
    for found in find_all(&RANGE_RE, path) {
        pieces.push(&path[start..found.start()]);
        start = found.end();
    }
    pieces.push(&path[start..]);
    let first = pieces[0];
    let mut paths = vec![first.to_owned()];
    paths.extend(
        pieces[1..]
            .iter()
            .map(|last| format!("{}/{last}", parent(first))),
    );
    paths
}

fn group<'t>(found: &fancy_regex::Captures<'t, str>, name: &str) -> Option<&'t str> {
    found.name(name).map(|matched| matched.as_str())
}

/// Every reference one source makes, and how many paths and file names it read.
fn scan_source(tree: &Tree, source: &str, exempt: &[&str]) -> (Vec<Reference>, usize) {
    let mut found = Vec::new();
    let mut count = 0;
    let Some(mut text) = read_text(&tree.root.join(source)) else {
        return (found, count);
    };
    let mut push = |line: usize, path: String, anchor: Option<&str>, kind: Kind| {
        found.push(Reference {
            source: source.to_owned(),
            line,
            path,
            anchor: anchor.map(str::to_owned),
            kind,
        });
    };
    if source.ends_with(".rs") && text.contains("CARGO_MANIFEST_DIR") {
        let krate = tree.crate_root(source);
        let original = std::mem::take(&mut text);
        let mut copied = 0;
        for manifest in captures_all(&MANIFEST_RE, &original) {
            let Some(matched) = manifest.name("path") else {
                continue;
            };
            // Read here, and blanked so the line scan does not read it again.
            let (start, end) = (matched.start(), matched.end());
            text.push_str(&original[copied..start]);
            text.push_str(&blank(matched.as_str()));
            copied = end;
            let path = matched.as_str();
            if let Some(krate) = krate
                && !path.trim_matches('/').is_empty()
                && !exempt.contains(&path)
            {
                count += 1;
                let line = original[..start].matches('\n').count() + 1;
                push(
                    line,
                    format!("{krate}/{}", path.trim_start_matches('/')),
                    None,
                    Kind::Root,
                );
            }
        }
        text.push_str(&original[copied..]);
    }
    let lines = scan_lines(source, &text);
    for (number, line) in &lines {
        let number = *number;
        let unescaped;
        let line = if source.ends_with(".py") && line.contains('\\') {
            unescaped = ESCAPED_DOT_RE.replace_all(line, ".").into_owned();
            unescaped.as_str()
        } else {
            line.as_str()
        };
        if line.contains("../") {
            for climb in captures_all(&PARENT_RE, line) {
                let path = group(&climb, "path").unwrap_or_default();
                if exempt.contains(&path) {
                    continue;
                }
                let path = if group(&climb, "after").is_some_and(|after| !after.is_empty()) {
                    parent(path)
                } else {
                    path
                };
                count += 1;
                push(
                    number,
                    path.to_owned(),
                    group(&climb, "anchor"),
                    Kind::Parent,
                );
            }
        }
        if line.contains("res://") {
            for resource in captures_all(&RES_RE, line) {
                let path = format!("godot/{}", group(&resource, "path").unwrap_or_default());
                let path = if group(&resource, "after").is_some_and(|after| !after.is_empty()) {
                    parent(&path).to_owned()
                } else {
                    path
                };
                if exempt.contains(&resource.get(0).map_or("", |whole| whole.as_str())) {
                    continue;
                }
                count += 1;
                push(number, path, None, Kind::Root);
            }
        }
        for dotfile in captures_all(&DOTFILE_RE, line) {
            let path = group(&dotfile, "path").unwrap_or_default();
            if exempt.contains(&path) {
                continue;
            }
            count += 1;
            push(number, path.to_owned(), None, Kind::Bare);
        }
        for prefixed in captures_all(&PREFIXED_RE, line) {
            let mut paths = range_paths(group(&prefixed, "path").unwrap_or_default());
            if group(&prefixed, "after").is_some_and(|after| !after.is_empty())
                && let Some(last) = paths.last_mut()
            {
                *last = parent(last).to_owned();
            }
            let last = paths.len() - 1;
            for (index, path) in paths.into_iter().enumerate() {
                if exempt.contains(&path.as_str()) {
                    continue;
                }
                count += 1;
                let anchor = if index == last {
                    group(&prefixed, "anchor")
                } else {
                    None
                };
                push(number, path, anchor, Kind::Path);
            }
        }
        for bare in captures_all(&BARE_RE, line) {
            let path = group(&bare, "path").unwrap_or_default();
            let prefixed = PATH_PREFIXES.iter().any(|prefix| {
                path.strip_prefix(prefix)
                    .is_some_and(|rest| rest.starts_with('/'))
            });
            if prefixed || path.starts_with("../") || exempt.contains(&path) {
                continue;
            }
            count += 1;
            push(number, path.to_owned(), group(&bare, "anchor"), Kind::Bare);
        }
    }
    for (starts, block) in wrapped(source, &lines) {
        if !block.contains(".md") {
            continue;
        }
        for quoted in captures_all(&QUOTED_HEADING_RE, &block) {
            let at = quoted.get(0).map_or(0, |whole| whole.start());
            let number = starts
                .iter()
                .filter(|(offset, _)| *offset <= at)
                .map(|(_, line)| *line)
                .max()
                .unwrap_or(0);
            let path = group(&quoted, "path").unwrap_or_default().to_owned();
            push(number, path, group(&quoted, "heading"), Kind::Heading);
        }
    }
    (found, count)
}

/// The problems `EXEMPT` itself has in the tree: a missing file, or a token
/// its file no longer holds.
fn stale_exemptions(tree: &mut Tree, table: &[Exempt]) -> Vec<String> {
    let mut problems = Vec::new();
    let mut entries: Vec<&Exempt> = table.iter().collect();
    entries.sort_by_key(|(source, _)| *source);
    for (source, tokens) in entries {
        if !tree.files.contains(source) {
            problems.push(format!("{SOURCE}: EXEMPT names a missing file: {source}"));
            continue;
        }
        let tokens: BTreeSet<&str> = tokens.unwrap_or_default().iter().copied().collect();
        for token in tokens {
            if !tree.text(source).contains(token) {
                problems.push(format!("{SOURCE}: EXEMPT token not in {source}: {token}"));
            }
        }
    }
    problems
}

/// Every problem in the change at `root`, and the number of paths read.
/// `table` replaces `EXEMPT`, and is always checked against the tree;
/// `EXEMPT` itself describes this repository, so it is checked only when
/// `verify` says the tree is this one.
pub fn check(
    root: &Path,
    files: &[String],
    table: Option<&[Exempt]>,
    verify: bool,
) -> (Vec<String>, usize) {
    let mut tree = Tree::new(root, files);
    let verify = table.is_some() || verify;
    let table = table.unwrap_or(EXEMPT);
    let exempt: HashMap<&str, Option<&[&str]>> = table.iter().copied().collect();
    let sources: Vec<String> = select(files, &SOURCE_PATTERNS)
        .into_iter()
        .filter(|source| !matches!(exempt.get(source.as_str()), Some(None)))
        .collect();
    let scanned = parallel::map(&sources, |source| {
        let tokens = exempt
            .get(source.as_str())
            .copied()
            .flatten()
            .unwrap_or_default();
        scan_source(&tree, source, tokens)
    });
    let count = scanned.iter().map(|(_, count)| count).sum();

    let mut problems = if verify {
        stale_exemptions(&mut tree, table)
    } else {
        Vec::new()
    };
    let mut unresolved = Vec::new();
    for reference in scanned.into_iter().flat_map(|(references, _)| references) {
        let candidates = tree.candidates(&reference.source, &reference.path, reference.kind);
        if candidates.is_empty() {
            continue; // it climbs out of the repository
        }
        let mut target = candidates
            .iter()
            .find(|path| *path == "." || tree.exists(path))
            .cloned();
        if target.is_none() && matches!(reference.kind, Kind::Bare | Kind::Heading) {
            target = tree.suffix_match(&reference.path);
        }
        let Some(target) = target else {
            if reference.kind != Kind::Heading {
                let spellings = tree.ignore_spellings(&candidates);
                unresolved.push((reference, spellings));
            }
            continue; // a quoted section's missing file is reported by its path
        };
        if let Some(anchor) = &reference.anchor
            && target.ends_with(".md")
        {
            let quoted = reference.kind == Kind::Heading;
            if !tree.names_section(&target, anchor, quoted) {
                let shown = if quoted {
                    format!("\"{anchor}\"")
                } else {
                    format!("#{anchor}")
                };
                problems.push(format!(
                    "{}:{}: missing heading anchor: {target} {shown}",
                    reference.source, reference.line
                ));
            }
        }
    }
    let ignored = ignored_paths(
        unresolved
            .iter()
            .flat_map(|(_, spellings)| spellings.iter().map(String::as_str)),
        root,
    );
    for (reference, spellings) in unresolved {
        if spellings.iter().any(|spelling| ignored.contains(spelling)) {
            continue;
        }
        let what = if reference.kind == Kind::Bare {
            "file name matches no file"
        } else {
            "path not found"
        };
        problems.push(format!(
            "{}:{}: {what}: {}",
            reference.source, reference.line, reference.path
        ));
    }
    (problems, count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_spell_both_ends() {
        assert_eq!(
            range_paths("docs/scenes/03_A.md..11_B.md"),
            ["docs/scenes/03_A.md", "docs/scenes/11_B.md"]
        );
        assert_eq!(range_paths("docs/a.md"), ["docs/a.md"]);
    }

    #[test]
    fn quoted_sections_wrap_across_comment_lines() {
        let lines = vec![
            (
                1,
                "/// The rule is `docs/a.md` \"Post-Rika northern".to_owned(),
            ),
            (2, "/// crossing\".".to_owned()),
        ];
        let runs = wrapped("lib.rs", &lines);
        assert_eq!(runs.len(), 1);
        assert_eq!(
            runs[0].1,
            "The rule is `docs/a.md` \"Post-Rika northern crossing\"."
        );
    }
}
