//! The code-path check (issue #114): tracked code names only repository
//! paths that exist.
//!
//! It reads every Rust, GDScript, Python, shell, C and Markdown file of the
//! change and the campaign's JSON routes (`SOURCE_PATTERNS`), comments,
//! string literals, prose and inline code alike (in Markdown, fenced blocks
//! and link targets are the documentation check's), and fails on:
//!
//! - a repository path (`docs/...`, `godot/...`, `oracle/...`,
//!   `rust/...`, `tests/...`, `tools/...`, `.github/...`)
//!   that names neither a file nor a directory of the change. A path resolves
//!   beside the file that names it first (a Markdown link's way), then from
//!   the repository root, then, inside a Rust crate, from that crate
//!   (`tests/runner.rs`). A template (`oracle/states/{name}.json`,
//!   `tools/native/*.gd`, `rust/kit-*`) is checked up to its last whole
//!   directory, unless a whole file name comes before it
//!   (`docs/a.md?plain=1`, read as `docs/a.md`); a range of siblings
//!   (`docs/scenes/03_A.md..11_B.md`) is checked at both ends;
//! - a climbing path (`../battle/BATTLE_RULES.md`), read beside its file and
//!   from its crate; one that climbs out of the repository is not checked;
//! - a path built on a crate's directory (`concat!(env!("CARGO_MANIFEST_DIR"),
//!   "/routes/main.json")` or `...).join("../x")`, on one line or several),
//!   and a Godot `res://` path, read from `godot/`;
//! - a bare file name (`native_alshline.gd`, `RUNNER_LOG.md`,
//!   `rust-toolchain.toml`) ending in `.md`, `.gd`, `.rs`, `.py` or `.toml`,
//!   or a hyphenated dotfile name (`.godot-version`), that resolves nowhere
//!   and that no file of the change ends with, a template after it read
//!   back to the name (`x.gd[1]` is `x.gd`);
//! - a section of a Markdown file the file does not have: `path.md#anchor`
//!   must be a heading's slug, and a quoted name after the path
//!   (`` `path.md` "Heading" ``, `` `path.md`'s "Heading" ``, `path.md,
//!   "Heading"`, JSON's `path.md \"Heading\"`) must give a heading's leading
//!   words (its section number and a leading "The" may be left out) or open
//!   a bold paragraph label (`**Heading`). The quoted form is matched across
//!   consecutive comment lines (`//`, `///`, `//!`, `#`, `#:`) and
//!   consecutive prose lines of Markdown.
//!
//! Each source is read by its grammar (`sources`): Markdown's prose, the
//! comments and string literals of code, and a shell script's code, so an
//! identifier, a field or a lookalike in code is never read as a path; the
//! token grammar is `grammar`'s. In Python, a regular expression's escaped
//! dot is read as a dot, so `r"tools/godot\.py"` names `tools/godot.py`. A file that no longer exists
//! is cited by its commit instead: `RUNNER_LOG (commit 0faa91b^)`. A path Git
//! ignores is a local input and passes; so does a crate-relative spelling of
//! an ignored root path (`rust/psiv-core/build/x`).
//!
//! Not read, so a stale reference there passes: a section cited without
//! quotes, JSON outside the campaign routes, configuration files as sources,
//! a path assembled at run time from pieces, a quoted section name wrapped
//! across lines of a string literal, and a path inside a Markdown HTML block
//! that touches a tag (`<td>tools/x</td>` reads as the template `tools`; an
//! inline tag in a paragraph or table cell parts the text like a blank). Sources that name paths outside
//! the change on purpose are listed in `EXEMPT`, with the reason; an entry
//! that no longer matches its file is itself a problem, so the list cannot
//! rot.

mod grammar;
mod sources;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

use crate::markdown::{heading_slugs, slugify};
use crate::parallel;
use crate::repo_files::{ignored_paths, select};
use crate::text::{dirname, join, normpath, read_text, read_text_lossy};
use grammar::{quoted_heading, references};

/// This file, which owns `EXEMPT`: the name its own problems are reported under.
pub const SOURCE: &str = "rust/psiv-check/src/paths/mod.rs";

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
const PATH_PREFIXES: [&str; 7] = [
    ".github", "docs", "godot", "oracle", "rust", "tests", "tools",
];

/// One source's exemption: every path in it (None), or these exact tokens.
pub type Exempt<'a> = (&'a str, Option<&'a [&'a str]>);

/// Sources that name paths outside the change on purpose. Each token must
/// still occur in its file, and each file must exist.
pub const EXEMPT: &[Exempt] = &[
    // This checker's own documentation names examples, and this table names
    // every token it lets fail.
    (SOURCE, None),
    // The grammar's and the reader's documentation and tests name examples.
    (
        "rust/psiv-check/src/paths/grammar.rs",
        Some(&[
            "../x",
            "../b.md",
            "../x/y.md",
            "res://x",
            "a/03_A.md..11_B.md",
            "a/03_A.md",
            "a/11_B.md",
            "docs/a.md",
            "docs/b.md",
            "docs/scenes/03_A.md",
            "docs/scenes/11_B.md",
            "godot/f.tscn",
            "godot/ui",
            "rust/kit-",
            "tools/run.py",
            "b.md",
            "c.md",
            "x.gd",
            "x.rs",
            "y.rs",
            "RUNNER_LOG.md",
            ".godot-version-x",
            ".z-version",
        ]),
    ),
    (
        "rust/psiv-check/src/paths/sources.rs",
        Some(&["../x", "docs/a.md", "tools/godot", "a.py"]),
    ),
    // The other checks' unit tests name the files of the trees they build.
    ("rust/psiv-check/src/citations/mod.rs", Some(&["n.md"])),
    (
        "rust/psiv-check/src/docs.rs",
        Some(&[
            "a.md",
            "b.md",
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
    // The signature guard reads files it is only told the names of.
    (
        "rust/psiv-check/tests/rom_tables.rs",
        Some(&["rust/psiv-pack/src/notes.md", "rust/psiv-pack/src/notes.py"]),
    ),
    (
        "rust/psiv-check/src/markdown.rs",
        Some(&[
            "b.md",
            "x.md",
            "f.md",
            "ref.md",
            "docs/a.md",
            "t.md",
            "house/x.md",
            "d.md",
            "e.md",
        ]),
    ),
    // The focused-test reader's documentation names the shape of a module
    // path and of a test module, not files.
    (
        "rust/psiv-check/src/feature_map/command.rs",
        Some(&["a/b.rs", "a/b/mod.rs", "tests/test_x.py"]),
    ),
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
    ("rust/psiv-check/tests/feature_map.rs", None),
    ("rust/psiv-check/tests/paths.rs", None),
    ("rust/psiv-check/tests/repo_files.rs", None),
    ("rust/psiv-check/tests/size.rs", None),
    ("tests/test_repo_files.py", None),
    // The standalone host creates private temporary siblings at run time.
    // Its isolation tests also pass deliberate traversal attempts.
    ("bevy/src/isolation.rs", Some(&[".psiv-tmp", "../escape"])),
    ("bevy/src/isolation/boundary/tests.rs", Some(&["../escape"])),
    ("bevy/src/capture/tests/paths.rs", Some(&[".psiv-tmp"])),
    ("bevy/tests/capture_cli.rs", Some(&[".psiv-tmp"])),
    ("rust/psiv-gate/tests/worktree.rs", None),
    ("rust/psiv-gate/tests/local_inputs/support.rs", None),
    ("rust/psiv-gate/tests/local_inputs/cache_and_links.rs", None),
    ("rust/psiv-gate/tests/local_inputs/build_and_embed.rs", None),
    ("rust/psiv-gate/tests/local_inputs/cli_binary.rs", None),
    (
        "rust/psiv-gate/tests/local_inputs/production_embeds.rs",
        None,
    ),
    // Relative lock normalization and traversal refusal use synthetic names.
    (
        "rust/psiv-gate/src/local_inputs/fs_ops/tests.rs",
        Some(&["../other/./a.lock", "../escape"]),
    ),
    (
        "rust/psiv-gate/tests/local_inputs/safety_and_parity.rs",
        Some(&["../victim"]),
    ),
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
        "tests/pr_gate_support.py",
        Some(&["fake_gate.py", "summary.md", "pr_gate-main.py"]),
    ),
    (
        "tests/test_pr_gate_steps.py",
        Some(&["second.md", "leave.py", "argv.py"]),
    ),
    ("tests/test_pr_gate_scope.py", Some(&["caller.py"])),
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
    // Snapshot staging folders and the throwaway projects built in tests.
    (
        "rust/psiv-native-verify/src/run_root/snapshot.rs",
        Some(&[".run-root-stage"]),
    ),
    (
        "rust/psiv-native-verify/tests/run_root.rs",
        Some(&[
            ".run-root-stage",
            "res://addons/other/other.gdextension",
            "res://psiv.gdextension.bak",
        ]),
    ),
    (
        "rust/psiv-native-verify/tests/run_root_safety.rs",
        Some(&[
            "godot/tracked.gd",
            "godot/deleted.gd",
            "godot/sub/unstaged.gd",
            "godot/scratch.tmp",
            "tracked.gd",
            "sub/unstaged.gd",
            "deleted.gd",
            "godot/subrun",
            "godot/escape.gd",
            "godot/keep.txt",
            "rust/owned-by-other",
        ]),
    ),
    // The launcher census's cases: launchers it reads from strings, not files.
    ("tests/test_run_root.py", None),
    ("tests/test_route_abilities.py", Some(&["scene.md"])),
    // Another extension's entry the test writes into a throwaway project's index.
    (
        "tests/test_godot.py",
        Some(&["res://addons/other/other.gdextension"]),
    ),
    // The stub game's script, written into a throwaway project.
    (
        "rust/psiv-native-verify/tests/support/palette_driver.rs",
        Some(&["res://stub_field.gd", "stub_field.gd"]),
    ),
    // Scripts and test modules the test writes and names in captured output.
    ("tests/test_certify.py", Some(&["fake_xvfb.py"])),
    // The test rejects this chapter ID before resolving any save path.
    (
        "rust/psiv-native-verify/tests/route_command/unit_and_receipts.rs",
        Some(&["../escape"]),
    ),
    // Both the parser and the command reject traversal in flash case names.
    (
        "rust/psiv-native-verify/tests/flash_attack_verdict.rs",
        Some(&["../escape"]),
    ),
    (
        "rust/psiv-native-verify/tests/flash_attack/command_and_controls.rs",
        Some(&["../escape"]),
    ),
    // The test starts in a sibling of the checkout in its temporary directory.
    (
        "rust/psiv-native-verify/tests/flash_attack/signals.rs",
        Some(&["../checkout"]),
    ),
    (
        "rust/psiv-native-verify/tests/ending/signals.rs",
        Some(&["../checkout"]),
    ),
    // Scratch files a test or tool writes into its own output directory.
    ("tests/test_player_abilities.py", Some(&["ledger.md"])),
    (
        "rust/psiv-native-verify/src/route/runner.rs",
        Some(&["summary.md"]),
    ),
    (
        "rust/psiv-native-verify/tests/route_command/cli_and_replay.rs",
        Some(&["summary.md"]),
    ),
    ("docs/campaign/CAMPAIGN_RUNNER.md", Some(&["summary.md"])),
    // The house blocks' source files, in FieldmouseWorks/burrow.
    ("AGENTS.md", Some(&["house/prs.md", "house/rules.md"])),
];

#[derive(Clone, Copy, Debug, PartialEq)]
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
    /// The `EXEMPT` token that lets this reference fail, if one does.
    exempt: Option<String>,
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
            let slugs = heading_slugs(self.text(path));
            self.slugs.insert(path.to_owned(), slugs);
        }
        let slugs = &self.slugs[path];
        if !quoted {
            return slugs.contains(anchor);
        }
        let slug = slugify(anchor);
        let prefix = format!("{slug}-");
        let named = slugs.iter().any(|found| {
            let bare = without_section_number(found);
            [found.as_str(), bare]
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

/// A heading slug without its section number and leading "the", which a
/// quoted name may leave out: `3a-the-runner` is `runner`.
fn without_section_number(slug: &str) -> &str {
    let digits = slug.bytes().take_while(u8::is_ascii_digit).count();
    let mut rest = slug;
    if digits > 0 {
        let after = &slug[digits..];
        let after = after
            .strip_prefix(|c: char| c.is_ascii_lowercase())
            .filter(|after| after.starts_with('-'))
            .unwrap_or(after);
        if let Some(after) = after.strip_prefix('-') {
            rest = after;
        }
    }
    rest.strip_prefix("the-").unwrap_or(rest)
}

/// Every reference one source makes, and how many paths and file names it
/// read; an error when the source does not lex.
fn scan_source(
    tree: &Tree,
    source: &str,
    exempt: &[&str],
) -> Result<(Vec<Reference>, usize), String> {
    let mut found = Vec::new();
    let mut count = 0;
    let Some(text) = read_text(&tree.root.join(source)) else {
        return Ok((found, count));
    };
    let mut push =
        |line: usize, path: String, anchor: Option<&str>, kind: Kind, token: Option<&str>| {
            found.push(Reference {
                source: source.to_owned(),
                line,
                path,
                anchor: anchor.map(str::to_owned),
                kind,
                exempt: token.map(str::to_owned),
            });
        };
    let exempted = |token: &str| exempt.iter().copied().find(|exempt| *exempt == token);
    let manifest = if source.ends_with(".rs") && text.contains("CARGO_MANIFEST_DIR") {
        sources::manifest_paths(&text)
    } else {
        Vec::new()
    };
    let krate = tree.crate_root(source);
    for (line, _, path) in &manifest {
        if let Some(krate) = krate
            && !path.trim_matches('/').is_empty()
        {
            let token = exempted(path);
            count += usize::from(token.is_none());
            push(
                *line,
                format!("{krate}/{}", path.trim_start_matches('/')),
                None,
                Kind::Root,
                token,
            );
        }
    }
    let skip: Vec<usize> = manifest.iter().map(|(_, offset, _)| *offset).collect();
    for piece in sources::pieces(source, &text, &skip)? {
        for reference in references(&piece.text) {
            let line = piece.line_at(reference.at);
            if reference.kind != Kind::Root
                && let Some(heading) = quoted_heading(&piece.text, reference.end)
                && reference.token.ends_with(".md")
            {
                let path = reference.token.to_owned();
                push(line, path, Some(heading), Kind::Heading, None);
            }
            let last = reference.paths.len() - 1;
            for (index, path) in reference.paths.into_iter().enumerate() {
                let token = exempted(reference.token).or_else(|| exempted(&path));
                count += usize::from(token.is_none());
                let anchor = if index == last {
                    reference.anchor
                } else {
                    None
                };
                push(line, path, anchor, reference.kind, token);
            }
        }
    }
    Ok((found, count))
}

/// The problems `EXEMPT` itself has in the tree: a missing file, a token its
/// file no longer holds, or one that lets no reference of its file fail
/// (`used` holds those that do).
fn stale_exemptions(
    tree: &mut Tree,
    table: &[Exempt],
    used: &HashSet<(String, String)>,
) -> Vec<String> {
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
            } else if !used.contains(&((*source).to_owned(), token.to_owned())) {
                problems.push(format!(
                    "{SOURCE}: EXEMPT token suppresses no problem in {source}: {token}"
                ));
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
    let results = parallel::map(&sources, |source| {
        let tokens = exempt
            .get(source.as_str())
            .copied()
            .flatten()
            .unwrap_or_default();
        scan_source(&tree, source, tokens)
            .map_err(|error| format!("{source}: does not lex, so its paths are unread: {error}"))
    });
    let mut problems = Vec::new();
    let mut scanned = Vec::new();
    for result in results {
        match result {
            Ok(found) => scanned.push(found),
            Err(problem) => problems.push(problem),
        }
    }
    let count = scanned.iter().map(|(_, count)| count).sum();
    let mut unresolved = Vec::new();
    let mut found = Vec::new(); // (reference, problem), unresolved paths aside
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
                let problem = format!(
                    "{}:{}: missing heading anchor: {target} {shown}",
                    reference.source, reference.line
                );
                found.push((reference, problem));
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
        let problem = format!(
            "{}:{}: {what}: {}",
            reference.source, reference.line, reference.path
        );
        found.push((reference, problem));
    }
    let mut used = HashSet::new();
    let mut failed = Vec::new();
    for (reference, problem) in found {
        match reference.exempt {
            Some(token) => {
                used.insert((reference.source, token));
            }
            None => failed.push(problem),
        }
    }
    if verify {
        problems.splice(0..0, stale_exemptions(&mut tree, table, &used));
    }
    problems.extend(failed);
    (problems, count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn section_numbers_and_a_leading_the_may_be_left_out() {
        assert_eq!(without_section_number("3a-the-runner"), "runner");
        assert_eq!(without_section_number("12-moves"), "moves");
        assert_eq!(without_section_number("the-end"), "end");
        assert_eq!(without_section_number("2026-plan"), "plan");
        assert_eq!(without_section_number("x-1"), "x-1");
    }
}
