//! The documentation check, `psiv-check docs`: the gate's first command.
//!
//! Links, heading anchors and the paths inside shell command blocks drift as
//! the tree moves; the check turns that drift into a red gate instead of a
//! broken link a reader finds. Every case runs the binary in a throwaway
//! repository built for it and reads the `path:line: message` lines it
//! prints: negative controls for each rule, named by file and line, and the
//! shapes the check deliberately lets through.
//! The record, lane-name and pin rules have their own file, docs_records.rs.

mod common;

use std::fs;

use common::{Repo, docs, lines, own_checkout, run_own};

/// A file of this repository, which a case copies.
fn own(name: &str) -> String {
    let path = psiv_testkit::repo_root().join(name);
    fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()))
}

/// How many closed `yaml`/`yml` fenced blocks `texts` hold, counted here
/// rather than by the check's own reader: a fence opens with three or more
/// backticks or tildes behind at most three spaces (a backtick fence's info
/// holds no backtick) and closes on a line of at least as many of the same
/// character. A block left open at the end of a file is never checked.
fn yaml_block_count(texts: &[String]) -> usize {
    let mut count = 0;
    for text in texts {
        let mut fence: Option<(char, usize, bool)> = None;
        for line in text.lines() {
            let body = line.trim_start_matches(' ');
            if line.len() - body.len() > 3 {
                continue;
            }
            match fence {
                None => {
                    let Some(mark) = body.chars().next().filter(|c| matches!(c, '`' | '~')) else {
                        continue;
                    };
                    let run = body.len() - body.trim_start_matches(mark).len();
                    let info = body[run..].trim();
                    if run >= 3 && !(mark == '`' && info.contains('`')) {
                        let yaml = info.split_whitespace().next().is_some_and(|word| {
                            matches!(word.to_lowercase().as_str(), "yaml" | "yml")
                        });
                        fence = Some((mark, run, yaml));
                    }
                }
                Some((mark, run, yaml)) => {
                    let closing = body.trim_end();
                    if !closing.is_empty()
                        && closing.chars().all(|c| c == mark)
                        && closing.len() >= run
                    {
                        count += usize::from(yaml);
                        fence = None;
                    }
                }
            }
        }
    }
    count
}

#[test]
fn the_repository_tree_passes() {
    let Some(root) = own_checkout() else { return };
    let run = run_own(&root, &["docs"]);
    assert_eq!(run.code, 0, "{}", run.out);
    // A vacuous pass would report nothing inspected: the scan sees the tree.
    assert!(run.count("files") > 50, "{}", run.out);
    assert!(run.count("links") > 100, "{}", run.out);
    assert!(run.count("anchors") > 10, "{}", run.out);
    assert!(run.count("command") > 10, "{}", run.out);
    assert!(run.count("code") > 100, "{}", run.out);
    // The tree may hold no yaml block at all, so the count is checked
    // against an independent tally of the same files rather than a floor.
    let markdown = psiv_check::repo_files::repo_files(&root, &["*.md"]).unwrap_or_default();
    let texts: Vec<String> = markdown
        .iter()
        .filter_map(|name| fs::read_to_string(root.join(name)).ok())
        .collect();
    assert_eq!(run.count("yaml"), yaml_block_count(&texts), "{}", run.out);
    assert_eq!(run.count("problem(s)"), 0, "{}", run.out);
}

#[test]
fn a_yaml_block_appended_to_a_copy_is_counted() {
    let original = own("docs/ROADMAP.md");
    let before = yaml_block_count(std::slice::from_ref(&original));
    let appended = original + &lines(&["", "```yaml", "added: [one]", "```"]);
    assert_eq!(
        yaml_block_count(std::slice::from_ref(&appended)),
        before + 1
    );
    let run = docs(&[("docs/ROADMAP.md", &appended)]);
    assert_eq!(run.count("yaml"), before + 1, "{}", run.out);
}

#[test]
fn a_missing_link_in_a_copy_is_rejected() {
    let original = own("docs/README.md");
    let broken = original.replace("(DEVELOPMENT.md)", "(DEVELOPMENT-moved.md)");
    assert_ne!(broken, original);
    let run = docs(&[
        ("docs/README.md", &broken),
        ("docs/DEVELOPMENT.md", &own("docs/DEVELOPMENT.md")),
    ]);
    assert_eq!(run.code, 1, "{}", run.out);
    let line = broken
        .lines()
        .position(|text| text.contains("DEVELOPMENT-moved.md"))
        .map_or(0, |index| index + 1);
    assert!(
        run.has(&format!(
            "docs/README.md:{line}: broken link target: DEVELOPMENT-moved.md"
        )),
        "{}",
        run.out
    );
}

#[test]
fn a_missing_link_target() {
    let run = docs(&[
        (
            "docs/report.md",
            &lines(&["", "# Report", "", "[gone](missing.md)"]),
        ),
        ("docs/other.md", &lines(&["# Other"])),
    ]);
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(
        run.has("docs/report.md:4: broken link target: missing.md"),
        "{}",
        run.out
    );
    assert!(run.has("; 1 problem(s)"), "{}", run.out);
}

/// A reference definition no link uses still names a target a reader may
/// follow; the parser yields no event for it, so its target went unchecked.
#[test]
fn an_unused_reference_definition() {
    let run = docs(&[
        (
            "docs/report.md",
            &lines(&[
                "# Report",
                "",
                "See [the other][o].",
                "",
                "[O]: other.md",
                "[u]: gone-unused891.md",
            ]),
        ),
        ("docs/other.md", &lines(&["# Other"])),
    ]);
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(
        run.has("docs/report.md:6: broken link target: gone-unused891.md"),
        "{}",
        run.out
    );
    assert!(run.has("; 1 problem(s)"), "{}", run.out);
}

/// Issue #888: the line scanner missed a link whose text wraps, so its
/// target went unchecked as a link and was read as a bare file name instead.
#[test]
fn a_link_that_wraps_is_a_link() {
    let run = docs(&[(
        "docs/report.md",
        &lines(&["# Report", "", "A [wrapped", "link](gone.md) here."]),
    )]);
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(
        run.has("docs/report.md:3: broken link target: gone.md"),
        "{}",
        run.out
    );
    assert!(run.has("; 1 problem(s)"), "{}", run.out);
}

#[test]
fn a_missing_anchor_in_another_file() {
    let run = docs(&[
        (
            "docs/report.md",
            &lines(&["", "# Report", "", "[there](other.md#no-such-heading)"]),
        ),
        ("docs/other.md", &lines(&["# Other", "", "## Present"])),
    ]);
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(
        run.has("docs/report.md:4: broken anchor: docs/other.md#no-such-heading"),
        "{}",
        run.out
    );
}

#[test]
fn a_missing_anchor_in_the_same_file() {
    let run = docs(&[(
        "docs/report.md",
        &lines(&["", "# Report", "", "[up](#no-such-heading)"]),
    )]);
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(
        run.has("docs/report.md:4: broken anchor: #no-such-heading"),
        "{}",
        run.out
    );
}

#[test]
fn a_missing_command_path() {
    let run = docs(&[
        (
            "docs/report.md",
            &lines(&["# Report", "", "```sh", "python3 tools/missing.py", "```"]),
        ),
        ("tools/present.py", &lines(&["# a tool"])),
    ]);
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(
        run.has("docs/report.md:4: command path not found: tools/missing.py"),
        "{}",
        run.out
    );
}

#[test]
fn a_yaml_block_that_does_not_parse_is_named_where_the_quote_opens() {
    let run = docs(&[(
        "docs/graph.md",
        &lines(&[
            "# Graph",
            "",
            "```yaml",
            "outcome: \"a route\"",
            "nodes:",
            "  - id: C",
            "    evidence: [\"one\", \"two]",
            "    state: ready",
            "```",
        ]),
    )]);
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(
        run.has("docs/graph.md:7: yaml block does not parse: "),
        "{}",
        run.out
    );
}

#[test]
fn a_host_absolute_home_path() {
    let run = docs(&[(
        "docs/report.md",
        &lines(&[
            "# Report",
            "",
            "Set TOOL=/home/alice/.local/bin/tool first.",
            "```sh",
            "/Users/bob/bin/godot --path godot",
            "```",
        ]),
    )]);
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(
        run.has("docs/report.md:3: host-absolute home path: /home/alice"),
        "{}",
        run.out
    );
    assert!(
        run.has("docs/report.md:5: host-absolute home path: /Users/bob"),
        "{}",
        run.out
    );
    assert!(run.has("; 2 problem(s)"), "{}", run.out);
}

#[test]
fn a_home_path_in_a_file_url_or_without_a_trailing_slash() {
    let run = docs(&[(
        "docs/report.md",
        &lines(&[
            "# Report",
            "",
            "The capture is file:///home/carol/frames/f.png here.",
            "Saves went to /home/dave.",
            "Or `/Users/erin`",
        ]),
    )]);
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(
        run.has("docs/report.md:3: host-absolute home path: /home/carol"),
        "{}",
        run.out
    );
    assert!(
        run.has("docs/report.md:4: host-absolute home path: /home/dave"),
        "{}",
        run.out
    );
    assert!(
        run.has("docs/report.md:5: host-absolute home path: /Users/erin"),
        "{}",
        run.out
    );
    assert!(run.has("; 3 problem(s)"), "{}", run.out);
}

#[test]
fn an_unmatched_glob() {
    let run = docs(&[
        (
            "docs/report.md",
            &lines(&["# Report", "", "```bash", "ls tools/absent_*.py", "```"]),
        ),
        ("tools/present.py", &lines(&["# a tool"])),
    ]);
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(
        run.has("docs/report.md:4: command glob matches no tracked file: tools/absent_*.py"),
        "{}",
        run.out
    );
}

#[test]
fn a_parent_relative_link_is_reported_as_written() {
    let run = docs(&[(
        "docs/report.md",
        &lines(&["# Report", "", "[up](../notes/gone.md)"]),
    )]);
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(
        run.has("docs/report.md:3: broken link target: ../notes/gone.md"),
        "{}",
        run.out
    );
}

#[test]
fn a_link_that_leaves_the_repository_is_refused_even_when_it_resolves() {
    // Out through the parent and back in by the checkout's own directory
    // name: the file exists from here, but no other checkout has it there.
    let repo = Repo::new("docs");
    let escape = "../../repo/docs/other.md";
    let run = repo.check(
        &[
            (
                "docs/report.md",
                &lines(&["# Report", "", &format!("[out]({escape})")]),
            ),
            ("docs/other.md", &lines(&["# Other"])),
        ],
        &["docs"],
    );
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(
        run.has(&format!(
            "docs/report.md:3: link climbs out of the repository: {escape}"
        )),
        "{}",
        run.out
    );
}

#[test]
fn a_duplicate_heading_gets_a_numbered_anchor() {
    let run = docs(&[
        (
            "docs/report.md",
            &lines(&[
                "# Report",
                "",
                "[second](notes.md#notes-1)",
                "[first](notes.md#notes)",
            ]),
        ),
        (
            "docs/notes.md",
            &lines(&["# Notes", "", "## Notes", "", "## Notes"]),
        ),
    ]);
    assert_eq!(run.code, 0, "{}", run.out);
    assert_eq!(run.count("anchors"), 2, "{}", run.out);
}

#[test]
fn a_link_inside_a_fence_or_inline_code_is_not_a_link() {
    let run = docs(&[(
        "docs/report.md",
        &lines(&[
            "# Report",
            "",
            "Fenced, and so is the one below:",
            "",
            "```text",
            "[gone](missing.md)",
            "```",
            "",
            "Inline: `[gone](missing.md)` stays text.",
        ]),
    )]);
    assert_eq!(run.count("links"), 0, "{}", run.out);
    assert!(!run.has("broken link"), "{}", run.out);
    // Issue #888: a code span is read the way the code-path check reads
    // every other code span, so the file name in it is checked; the line
    // scanner skipped it only because it took the span for a link.
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(
        run.has("docs/report.md:9: file name matches no file: missing.md"),
        "{}",
        run.out
    );
    assert!(run.has("; 1 problem(s)"), "{}", run.out);
}

#[test]
fn external_targets_are_skipped() {
    let run = docs(&[(
        "docs/report.md",
        &lines(&[
            "# Report",
            "",
            "[site](https://example.invalid/page#anchor)",
            "[mail](mailto:nobody@example.invalid)",
            "[host relative](//example.invalid/page)",
        ]),
    )]);
    assert_eq!(run.code, 0, "{}", run.out);
    assert_eq!(run.count("links"), 0, "{}", run.out);
}

#[test]
fn ignored_paths_are_local_inputs() {
    let run = docs(&[
        (".gitignore", &lines(&["generated/", "docs/local/"])),
        (
            "docs/report.md",
            &lines(&[
                "# Report",
                "",
                "[local capture](local/frame_1.png)",
                "",
                "```sh",
                "oracle_dump docs/local/frame_1.png",
                "oracle_dump docs/local",
                "oracle_dump generated/rom.bin",
                "```",
            ]),
        ),
        ("oracle_dump", &lines(&["# a local tool"])),
    ]);
    assert_eq!(run.code, 0, "{}", run.out);
}

#[cfg(unix)]
#[test]
fn a_path_beyond_an_ignored_symbolic_link_is_a_local_input() {
    // `git check-ignore` refuses a whole batch holding a path beyond a
    // symbolic link; the check still finds the link's directory ignored.
    let repo = Repo::new("docs");
    repo.write_all(&[
        (".gitignore", "oracle/states\n"),
        ("oracle/kept.py", "# kept\n"),
    ]);
    fs::create_dir_all(repo.scratch.path.join("states-target")).unwrap_or_default();
    std::os::unix::fs::symlink(
        repo.scratch.path.join("states-target"),
        repo.path("oracle/states"),
    )
    .unwrap_or_default();
    let report = lines(&[
        "# Report",
        "",
        "[beach](../oracle/states/beach.json)",
        "[gone](../oracle/missing.py)",
    ]);
    let run = repo.check(&[("docs/report.md", &report)], &["docs"]);
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(
        run.has("docs/report.md:4: broken link target: ../oracle/missing.py"),
        "{}",
        run.out
    );
    assert!(!run.has("beach"), "{}", run.out);
}

#[test]
fn a_tracked_path_beside_an_ignored_one_still_fails() {
    let run = docs(&[
        (".gitignore", &lines(&["docs/local/"])),
        (
            "docs/report.md",
            &lines(&["# Report", "", "```sh", "ls docs/local docs/absent", "```"]),
        ),
    ]);
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(
        run.has("docs/report.md:4: command path not found: docs/absent"),
        "{}",
        run.out
    );
    assert!(!run.has("docs/local"), "{}", run.out);
}

#[test]
fn home_relative_paths_and_urls_pass() {
    let run = docs(&[(
        "docs/report.md",
        &lines(&[
            "# Report",
            "",
            "The default is `~/.local/bin/psiv-tool`, or $HOME/.local/bin.",
            "[site](https://example.invalid/home/alice/page)",
            "See https://example.com/home/x for the page, and ~/home/a/b.",
        ]),
    )]);
    assert_eq!(run.code, 0, "{}", run.out);
}

#[test]
fn a_matched_glob_and_existing_paths_pass() {
    let run = docs(&[
        (
            "docs/report.md",
            &lines(&[
                "# Report",
                "",
                "[index](../README.md)",
                "",
                "```console",
                "./tools/run.sh docs/*.md tools/*.py",
                "\"$PWD/tools/run.sh\"",
                "```",
            ]),
        ),
        ("README.md", &lines(&["# Root"])),
        ("docs/notes.md", &lines(&["# Notes"])),
        ("tools/run.sh", &lines(&["# a tool"])),
        ("tools/helper.py", &lines(&["# another"])),
    ]);
    assert_eq!(run.code, 0, "{}", run.out);
    // ./tools/run.sh, docs/*.md, tools/*.py and "$PWD/tools/run.sh"
    assert_eq!(run.count("command"), 4, "{}", run.out);
}

#[test]
fn a_new_unstaged_file_is_checked() {
    // What a `git add -A` commit would hold, not just the index (issue #30).
    let repo = Repo::new("docs");
    repo.check(&[("docs/kept.md", "# Kept\n")], &["docs"]);
    repo.write("docs/new.md", lines(&["# New", "", "[gone](missing.md)"]));
    let index = repo.git(&["ls-files"]);
    assert!(!index.contains("docs/new.md"), "{index}");
    let run = repo.run(&["docs"]);
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(
        run.has("docs/new.md:3: broken link target: missing.md"),
        "{}",
        run.out
    );
    assert_eq!(run.count("files"), 2, "{}", run.out);
}

#[test]
fn the_summary_counts_what_was_inspected() {
    let run = docs(&[
        (
            "docs/report.md",
            &lines(&[
                "# Report",
                "",
                "[page](https://example.invalid)",
                "[note](notes.md#notes)",
                "",
                "```bash",
                "ls tests/",
                "```",
            ]),
        ),
        (
            "docs/notes.md",
            &lines(&[
                "# Notes",
                "## Notes",
                "",
                "```yaml",
                "note: \"a quoted: colon\"",
                "evidence: [\"a\", \"b\"]",
                "```",
                "",
                "```yml",
                "also: [checked]",
                "```",
            ]),
        ),
        ("tests/test_one.py", &lines(&["# a test"])),
    ]);
    assert_eq!(run.code, 0, "{}", run.out);
    let counts: Vec<usize> = ["files", "links", "anchors", "command", "yaml", "problem(s)"]
        .iter()
        .map(|field| run.count(field))
        .collect();
    assert_eq!(counts, [2, 1, 1, 1, 2, 0], "{}", run.out);
    assert!(
        run.has("citations: skipped (no reference/ps4disasm/ps4.asm)"),
        "{}",
        run.out
    );
    assert!(run.has("rom tables: removed copies and tiles checked; records skipped (no runtime-pack/battle/enemies.json)"), "{}", run.out);
}

#[test]
fn running_outside_the_repository_root_is_refused() {
    let repo = Repo::new("docs");
    repo.check(&[("docs/report.md", "# Report\n")], &["docs"]);
    let run = repo.run_in(&repo.path("docs"), &["docs"]);
    assert_eq!(run.code, 2, "{}", run.out);
    assert!(run.has("run from the repository root"), "{}", run.out);
}

#[test]
fn a_directory_without_git_is_refused() {
    let repo = Repo::plain("docs");
    let run = repo.run(&["docs"]);
    assert_eq!(run.code, 2, "{}", run.out);
    assert!(run.has("psiv-check: not a git repository"), "{}", run.out);
}

#[test]
fn all_runs_the_size_rule_after_the_documentation() {
    let repo = Repo::new("docs");
    let run = repo.check(
        &[
            ("docs/report.md", "# Report\n"),
            ("tools/big.py", &common::text_lines(1001, "line")),
        ],
        &["all"],
    );
    assert_eq!(run.code, 1, "{}", run.out);
    let checked = run
        .out
        .find("checked 1 files")
        .unwrap_or_else(|| panic!("{}", run.out));
    let size = run
        .out
        .find("tools/big.py: 1001 lines (limit 1000)")
        .unwrap_or_else(|| panic!("{}", run.out));
    assert!(checked < size, "{}", run.out);
    assert!(run.has("; 0 problem(s)\n"), "{}", run.out);
    assert!(run.has("1 over the limit; 1 problem(s)\n"), "{}", run.out);
    assert!(
        run.out
            .ends_with("float guard: skipped (no retail crates)\n"),
        "{}",
        run.out
    );
}

#[test]
fn an_argument_a_command_does_not_take_is_refused() {
    let repo = Repo::new("docs");
    for args in [
        &["docs", "--force"][..],
        &["size", "--pack", "x"][..],
        &["lint"][..],
        &[][..],
    ] {
        let run = repo.run(args);
        assert_eq!(run.code, 2, "{args:?}: {}", run.out);
        assert!(run.has("usage: psiv-check"), "{}", run.out);
    }
    let help = repo.run(&["docs", "--help"]);
    assert_eq!(help.code, 0, "{}", help.out);
}
