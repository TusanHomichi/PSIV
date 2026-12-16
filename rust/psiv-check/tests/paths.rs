//! The code-path check (issue #114), `psiv-check paths`, also run inside
//! `psiv-check docs`.
//!
//! A tracked source that names a deleted doc, a retired driver or a renamed
//! section reads as a pointer to nothing. The cases build a throwaway
//! repository with one doc, `docs/a.md`, run the check the way the gate does
//! and read the `path:line: message` lines it prints. The negative controls
//! are the three the issue names (a deleted file, a renamed anchor, a path
//! inside a JSON route's note string) and the forms around them; the accepted
//! cases pin what the check lets through on purpose.

mod common;

use common::{Repo, own_checkout, run_own};
use psiv_check::paths::{EXEMPT, Exempt, SOURCE, check};

const DOC: &str =
    "# A\n\n## The northern bridge after Rika joins\n\n**Fade correction:** sixteen frames.\n";

fn repo() -> Repo {
    let repo = Repo::new("paths");
    repo.write_all(&[("docs/a.md", DOC), (".gitignore", "/home\n/runtime-pack\n")]);
    repo
}

fn assert_fails(files: &[(&str, &str)], messages: &[&str]) {
    let run = repo().check(files, &["paths"]);
    assert_eq!(run.code, 1, "{}", run.out);
    for message in messages {
        assert!(run.has(message), "{message}: {}", run.out);
    }
}

fn assert_passes(files: &[(&str, &str)]) {
    let run = repo().check(files, &["paths"]);
    assert_eq!(run.code, 0, "{}", run.out);
    assert!(run.has("; 0 problem(s)"), "{}", run.out);
}

#[test]
fn the_repository_tree_passes() {
    let Some(root) = own_checkout() else { return };
    let run = run_own(&root, &["paths"]);
    assert_eq!(run.code, 0, "{}", run.out);
    assert!(run.count("code") >= 100, "{}", run.out);
}

#[test]
fn every_exempt_entry_names_a_file_of_this_crate_s_repository() {
    let root = psiv_testkit::repo_root();
    for (source, _) in EXEMPT {
        assert!(root.join(source).is_file(), "{source}");
    }
}

#[test]
fn a_deleted_file() {
    let repo = repo();
    let run = repo.check(
        &[
            ("docs/b.md", "# B\n"),
            ("src/lib.rs", "//! See `docs/b.md`.\n"),
        ],
        &["paths"],
    );
    assert_eq!(run.code, 0, "{}", run.out);
    repo.remove("docs/b.md");
    repo.add();
    let run = repo.run(&["paths"]);
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(
        run.has("src/lib.rs:1: path not found: docs/b.md"),
        "{}",
        run.out
    );
}

#[test]
fn a_renamed_anchor() {
    assert_fails(
        &[(
            "tool.py",
            "# docs/a.md#post-rika-northern-crossing is the rule\n",
        )],
        &["tool.py:1: missing heading anchor: docs/a.md #post-rika-northern-crossing"],
    );
}

#[test]
fn a_renamed_quoted_section() {
    assert_fails(
        &[(
            "lib.rs",
            "/// (`docs/a.md`, \"Post-Rika northern crossing\")\n",
        )],
        &["lib.rs:1: missing heading anchor: docs/a.md \"Post-Rika northern crossing\""],
    );
}

#[test]
fn a_path_inside_a_json_note_string() {
    let route = "{\"chapters\": [{\"objectives\": [{\"do\": \"talk\", \"note\": \"played (docs/campaign/RUNNER_LOG.md H12)\"}]}]}\n";
    assert_fails(
        &[("rust/psiv-campaign/routes/main.json", route)],
        &["rust/psiv-campaign/routes/main.json:1: path not found: docs/campaign/RUNNER_LOG.md"],
    );
}

#[test]
fn a_quoted_section_wrapped_across_comment_lines() {
    assert_fails(
        &[(
            "lib.rs",
            "/// The rule is `docs/a.md` \"Post-Rika northern\n/// crossing\".\n",
        )],
        &["lib.rs:1: missing heading anchor: docs/a.md \"Post-Rika northern crossing\""],
    );
    assert_fails(
        &[(
            "tool.py",
            "# see `docs/a.md`,\n# \"Post-Rika crossing\"\nX = 1\n",
        )],
        &["tool.py:1: missing heading anchor: docs/a.md \"Post-Rika crossing\""],
    );
}

#[test]
fn a_json_escaped_quoted_section() {
    let route = "{\"source\": \"docs/a.md \\\"Post-Rika northern crossing\\\"\"}\n";
    assert_fails(
        &[("rust/psiv-campaign/routes/main.json", route)],
        &["missing heading anchor: docs/a.md \"Post-Rika northern crossing\""],
    );
}

#[test]
fn a_bare_retired_file_name() {
    assert_fails(
        &[(
            "mod.rs",
            "/// the drivers' loops (`native_alshline.gd`) read it\n",
        )],
        &["mod.rs:1: file name matches no file: native_alshline.gd"],
    );
}

#[test]
fn the_far_end_of_a_range() {
    assert_fails(
        &[
            ("docs/scenes/03_A.md", "# A\n"),
            ("lib.rs", "// docs/scenes/03_A.md..11_B.md\n"),
        ],
        &["lib.rs:1: path not found: docs/scenes/11_B.md"],
    );
}

#[test]
fn a_shell_or_c_source() {
    assert_fails(
        &[
            ("oracle/verify.sh", "# see docs/gone.md\n"),
            ("oracle/host/rng.c", "/* docs/gone.md */\n"),
        ],
        &[
            "oracle/verify.sh:1: path not found: docs/gone.md",
            "oracle/host/rng.c:1: path not found: docs/gone.md",
        ],
    );
}

#[test]
fn a_path_in_markdown_prose_or_inline_code() {
    assert_fails(
        &[("docs/b.md", "# B\n\nsee docs/gone.md and `tests/old.rs`\n")],
        &[
            "docs/b.md:3: path not found: docs/gone.md",
            "docs/b.md:3: path not found: tests/old.rs",
        ],
    );
}

#[test]
fn the_documentation_check_carries_the_check() {
    let run = repo().check(&[("lib.rs", "// docs/gone.md\n")], &["docs"]);
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(
        run.has("lib.rs:1: path not found: docs/gone.md"),
        "{}",
        run.out
    );
    assert!(run.has("1 code paths; 1 problem(s)"), "{}", run.out);
}

#[test]
fn a_climbing_path() {
    assert_fails(
        &[
            ("docs/battle/b.md", "# B\n\nsee `../gone.md`\n"),
            ("rust/c/Cargo.toml", "[package]\n"),
            (
                "rust/c/tests/t.rs",
                "const TAPES: &str = \"../../oracle/tapes\";\n",
            ),
        ],
        &[
            "docs/battle/b.md:3: path not found: ../gone.md",
            "rust/c/tests/t.rs:1: path not found: ../../oracle/tapes",
        ],
    );
}

#[test]
fn a_path_on_the_crate_directory() {
    let test = concat!(
        "const R: &str = concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/routes/gone.json\");\n",
        "fn f() {\n    let p = PathBuf::from(env!(\"CARGO_MANIFEST_DIR\"))\n        .join(\"../../docs/gone.md\");\n}\n",
    );
    assert_fails(
        &[
            ("rust/c/Cargo.toml", "[package]\n"),
            ("rust/c/tests/t.rs", test),
        ],
        &[
            "rust/c/tests/t.rs:1: path not found: rust/c/routes/gone.json",
            "rust/c/tests/t.rs:4: path not found: rust/c/../../docs/gone.md",
        ],
    );
}

#[test]
fn a_godot_resource_path() {
    assert_fails(
        &[("godot/field.gd", "const S = preload(\"res://gone.tscn\")\n")],
        &["godot/field.gd:1: path not found: godot/gone.tscn"],
    );
}

#[test]
fn a_missing_root_file() {
    assert_fails(
        &[(
            "lib.rs",
            "// pinned in .python-version and pyproject.toml\n",
        )],
        &[
            "lib.rs:1: file name matches no file: .python-version",
            "lib.rs:1: file name matches no file: pyproject.toml",
        ],
    );
}

#[test]
fn an_escaped_dot_path_to_a_missing_file() {
    assert_fails(
        &[(
            "tools/t.py",
            "PATTERN = re.compile(r\"python3 tools/gone\\.py run\")\n",
        )],
        &["tools/t.py:1: path not found: tools/gone.py"],
    );
}

#[test]
fn a_stale_exempt_entry() {
    let repo = repo();
    repo.write("tests/test_x.py", "# writes scratch.md\n");
    repo.add();
    let table: [Exempt; 2] = [
        ("tests/test_x.py", Some(&["scratch.md", "gone.md"])),
        ("tests/test_removed.py", None),
    ];
    let (problems, _) = check(&repo.root, &repo.files(), Some(&table[..]), false);
    assert_eq!(
        problems,
        [
            format!("{SOURCE}: EXEMPT names a missing file: tests/test_removed.py"),
            format!("{SOURCE}: EXEMPT token not in tests/test_x.py: gone.md"),
        ]
    );
}

/// A token still in its file is stale too once it suppresses no problem:
/// the path it covered resolves, or the file no longer names it.
#[test]
fn an_exempt_token_that_suppresses_nothing() {
    let repo = repo();
    repo.write(
        "tests/test_x.py",
        "# writes scratch.md\n# reads docs/a.md\n",
    );
    repo.add();
    let table: [Exempt; 1] = [("tests/test_x.py", Some(&["scratch.md", "docs/a.md"]))];
    let (problems, _) = check(&repo.root, &repo.files(), Some(&table[..]), false);
    assert_eq!(
        problems,
        [format!(
            "{SOURCE}: EXEMPT token suppresses no problem in tests/test_x.py: docs/a.md"
        )]
    );
}

#[test]
fn existing_files_directories_and_crate_relative_paths() {
    assert_passes(&[
        ("rust/c/Cargo.toml", "[package]\n"),
        (
            "rust/c/tests/runner.rs",
            "// tests/runner.rs and rust/c/tests/ and docs/a.md\n",
        ),
    ]);
}

#[test]
fn templates_check_their_directory() {
    assert_passes(&[("tool.py", "OUT = 'docs/{name}.md'  # and docs/*.md\n")]);
}

/// Issue #888: the line scanner read a name-prefix glob as the missing path
/// `rust/kit`, in a doc comment, in Markdown prose and in a code span alike,
/// whether or not a crate the glob names exists yet.
#[test]
fn a_name_prefix_glob_checks_its_directory() {
    assert_passes(&[
        ("rust/kit-a/Cargo.toml", "[package]\n"),
        (
            "rust/kit-a/src/lib.rs",
            "//! One of the rust/kit-* crates; see `rust/kit-*`.\n",
        ),
        (
            "docs/kit.md",
            "# Kit\n\nThe rust/kit-* crates and `rust/kit-*/src/` share one seam.\n",
        ),
    ]);
    assert_passes(&[
        ("rust/core/Cargo.toml", "[package]\n"),
        (
            "rust/core/src/lib.rs",
            "//! Future rust/kit-* crates join here.\n",
        ),
    ]);
}

/// A whole file name before a template or a trailing `-` is checked as
/// written: the template grammar read these as their directory, or dropped
/// a bare name or dotfile, so each passed whatever it named.
#[test]
fn a_whole_file_name_before_a_template_or_dash() {
    let lib = concat!(
        "// gone891.gd[1]\n",
        "// gone891.rs*\n",
        "// gone891.rs?x\n",
        "// gone891.rs{x}\n",
        "// .gone-version[1]\n",
        "// docs/gone891.md?plain=1\n",
        "// docs/gone891.md?x\n",
        "// docs/gone891.md-\n",
        "// res://gone891.tscn?x\n",
        "// rust/gone891-\n",
        "// gone891.rs$x gone891.rs%s gone891.rs<x>\n",
        "// **docs/gone891.md.** **gone891.rs-**\n",
    );
    let mut messages = vec![
        "lib.rs:1: file name matches no file: gone891.gd",
        "lib.rs:2: file name matches no file: gone891.rs",
        "lib.rs:3: file name matches no file: gone891.rs",
        "lib.rs:4: file name matches no file: gone891.rs",
        "lib.rs:5: file name matches no file: .gone-version",
        "lib.rs:6: path not found: docs/gone891.md",
        "lib.rs:7: path not found: docs/gone891.md",
        "lib.rs:8: path not found: docs/gone891.md",
        "lib.rs:9: path not found: godot/gone891.tscn",
        "lib.rs:10: path not found: rust/gone891-",
    ];
    let run = repo().check(&[("lib.rs", lib)], &["paths"]);
    assert_eq!(run.code, 1, "{}", run.out);
    for message in &messages {
        assert!(run.has(message), "{message}: {}", run.out);
    }
    messages.extend(["lib.rs:11: file name matches no file: gone891.rs"; 3]);
    messages.push("lib.rs:12: path not found: docs/gone891.md");
    messages.push("lib.rs:12: file name matches no file: gone891.rs");
    for extra in &messages[messages.len() - 2..] {
        assert!(run.has(extra), "{extra}: {}", run.out);
    }
    assert!(
        run.has(&format!("; {} problem(s)", messages.len())),
        "{}",
        run.out
    );
    // The globs and templates around them still read to their directory.
    assert_passes(&[
        ("rust/kit-a/Cargo.toml", "[package]\n"),
        ("tools/native/a.gd", "extends Node\n"),
        (
            "lib.rs",
            "// rust/kit-* and tools/native/*.gd and docs/{name}.md and tools/godot-4.7* and .x-y/*\n",
        ),
    ]);
}

/// An inline HTML tag parts the text around it, as a blank would: a table
/// cell's `<br>` merged its neighbours into one dropped template token.
#[test]
fn inline_html_parts_the_paths_beside_it() {
    assert_fails(
        &[(
            "docs/b.md",
            "# B\n\n| What | Where |\n| --- | --- |\n| GONE_LOG891.md<br>tools/x | a |\n| <span>docs/gone891.md</span><br/>b | c |\n",
        )],
        &[
            "docs/b.md:5: file name matches no file: GONE_LOG891.md",
            "docs/b.md:5: path not found: tools/x",
            "docs/b.md:6: path not found: docs/gone891.md",
            "; 3 problem(s)",
        ],
    );
}

#[test]
fn a_glob_under_a_missing_directory() {
    assert_fails(
        &[("src/lib.rs", "//! See rust/nokit/x-* for the crates.\n")],
        &["src/lib.rs:1: path not found: rust/nokit"],
    );
}

/// Issue #888: a field access in code and a file name with more after its
/// suffix are not references; the line scanner flagged `self.md`, `foo.rs`
/// and `x.rs`. A name that ends a sentence still is one.
#[test]
fn code_and_longer_names_are_not_file_names() {
    let lib = "pub struct S { md: u8 }\n\
               impl S { pub fn f(&self) -> u8 { self.md } }\n\
               // a foo.rs-like name and the x.rs.bak copy\n";
    assert_passes(&[("src/lib.rs", lib)]);
    assert_fails(
        &[("src/lib.rs", &format!("{lib}// see gone.rs.\n"))],
        &["src/lib.rs:4: file name matches no file: gone.rs"],
    );
}

#[test]
fn a_source_that_does_not_lex_fails() {
    assert_fails(
        &[("src/lib.rs", "pub const P: &str = \"docs/a.md;\n")],
        &["src/lib.rs: does not lex, so its paths are unread"],
    );
}

#[test]
fn ignored_local_inputs() {
    assert_passes(&[("tool.py", "PACK = 'runtime-pack/battle/enemies.json'\n")]);
}

#[test]
fn a_wrapped_section_that_exists() {
    assert_passes(&[(
        "lib.rs",
        "//! See `docs/a.md`'s \"The northern\n//! bridge after Rika joins\".\n",
    )]);
}

#[test]
fn a_section_without_its_number_or_leading_the() {
    assert_passes(&[
        (
            "docs/b.md",
            "# B\n\n## 2. How a shop opens\n\n## The per-frame tick structure\n",
        ),
        (
            "lib.rs",
            "// `docs/b.md` \"How a shop opens\", `docs/b.md` \"per-frame tick structure\"\n",
        ),
    ]);
}

#[test]
fn a_section_by_heading_prefix_or_bold_label() {
    assert_passes(&[(
        "lib.rs",
        "// `docs/a.md` \"The northern bridge\"\n// `docs/a.md`'s \"Fade correction\"\n// docs/a.md#the-northern-bridge-after-rika-joins\n",
    )]);
}

#[test]
fn a_bare_name_that_some_file_ends_with() {
    assert_passes(&[("lib.rs", "// `a.md` and `docs/a.md` and lib.rs\n")]);
}

#[test]
fn a_retired_file_cited_by_commit() {
    assert_passes(&[("lib.rs", "// RUNNER_LOG (commit 0faa91b^) H16\n")]);
}

#[test]
fn an_exempt_file_is_skipped() {
    // The launcher test corpus embeds deliberate invalid source paths.
    // The exemption itself is checked in the repository's own tree.
    assert_passes(&[(
        "rust/psiv-check/src/godot_launch/tests.rs",
        "const EXAMPLE: &str = \"docs/gone.md\";\n",
    )]);
}

#[test]
fn climbing_crate_resource_and_root_paths_that_exist() {
    let test = concat!(
        "const R: &str = concat!(\n    env!(\"CARGO_MANIFEST_DIR\"),\n    \"/routes/main.json\"\n);\n",
        "const P: &str = \"../../runtime-pack/battle\";\n",
        "const D: &str = concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/../../docs/a.md\");\n",
        "// .godot-version and rust-toolchain.toml\n",
    );
    assert_passes(&[
        (".godot-version", "4.7.1\n"),
        ("rust-toolchain.toml", "[toolchain]\n"),
        ("tools/t.gd", "extends Node\n"),
        ("godot/field.tscn", "[gd_scene]\n"),
        (
            "godot/main.gd",
            "const A = \"res://field.tscn\"\nconst B = \"res://../tools/t.gd\"\n",
        ),
        ("rust/c/Cargo.toml", "[package]\n"),
        ("rust/c/routes/main.json", "{}\n"),
        ("rust/c/tests/t.rs", test),
        ("tool.py", "OUTSIDE = '../outside-the-repository'\n"),
    ]);
}

#[test]
fn a_crate_relative_spelling_of_an_ignored_output() {
    let repo = repo();
    let run = repo.check(
        &[
            (".gitignore", "/home\n/build\n"),
            ("rust/c/Cargo.toml", "[package]\n"),
            (
                "rust/c/src/lib.rs",
                "// leaves the dump under `rust/c/build/`\n",
            ),
        ],
        &["paths"],
    );
    assert_eq!(run.code, 0, "{}", run.out);
}

#[test]
fn a_crate_relative_output_the_root_does_not_ignore() {
    assert_fails(
        &[
            ("rust/c/Cargo.toml", "[package]\n"),
            (
                "rust/c/src/lib.rs",
                "// leaves the dump under `rust/c/build/`\n",
            ),
        ],
        &["rust/c/src/lib.rs:1: path not found: rust/c/build"],
    );
}

#[test]
fn an_escaped_dot_path_to_a_file_that_exists() {
    assert_passes(&[
        ("tools/godot.py", "# the resolver\n"),
        (
            "tools/t.py",
            "PATTERN = re.compile(r\"python3 tools/godot\\.py prepare\")\nPLAIN = \"tools/godot\\\\.py\"\n",
        ),
    ]);
}

#[test]
fn a_path_resolves_beside_the_file_that_names_it() {
    assert_passes(&[
        ("docs/battle/b.md", "# B\n\nsee `../a.md` and `c.md`\n"),
        ("docs/battle/c.md", "# C\n"),
    ]);
}

#[test]
fn a_manifest_path_with_wide_characters_keeps_its_line() {
    // The blanked path must not shift what the line scan reads after it.
    let test = "const R: &str = concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/données/été.json\"); // docs/gone.md\n";
    assert_fails(
        &[
            ("rust/c/Cargo.toml", "[package]\n"),
            ("rust/c/tests/t.rs", test),
        ],
        &[
            "rust/c/tests/t.rs:1: path not found: rust/c/données/été.json",
            "rust/c/tests/t.rs:1: path not found: docs/gone.md",
        ],
    );
}
