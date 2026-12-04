//! The file-size rule, `psiv-check size`: the 1,000-line rule as a gate
//! check (issue #11).
//!
//! Every case runs the binary the gate runs, in a throwaway repository built
//! for it. The failure cases are negative controls naming their path: a
//! 1,001-line file fails while 1,000 lines passes, and a second offender is
//! named too. The positive cases pin what the rule passes over: an exempt
//! `*.json`, `**/replay_fixtures/**` at any depth, a binary file (and a NUL
//! past the 8 KiB sniff window, which is text), and an ignored file. The
//! documentation case pins docs/DEVELOPMENT.md's globs to the rule's own.

mod common;

use common::{Repo, own_checkout, run_own, text_lines};
use psiv_check::size::{EXEMPT, MAX_LINES};

fn size(files: &[(&str, &str)]) -> common::Run {
    Repo::new("size").check(files, &["size"])
}

#[test]
fn the_repository_tree_passes_with_nothing_over_the_limit() {
    let Some(root) = own_checkout() else { return };
    let run = run_own(&root, &["size"]);
    assert_eq!(run.code, 0, "{}", run.out);
    let words: Vec<&str> = run.out.split_whitespace().collect();
    assert_eq!(words.first(), Some(&"scanned"), "{}", run.out);
    let scanned: usize = words[1].parse().unwrap_or_default();
    let exempt: usize = words[3].trim_start_matches('(').parse().unwrap_or_default();
    assert!(scanned > 500, "a vacuous pass scans nothing: {}", run.out);
    assert!(
        exempt > 0,
        "generated data is really passed over: {}",
        run.out
    );
    assert!(run.has(", 0 over the limit; 0 problem(s)"), "{}", run.out);
}

#[test]
fn a_tracked_file_one_line_over_the_limit_fails() {
    let run = size(&[("src/big.py", &text_lines(1001, "line"))]);
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(
        run.has("src/big.py: 1001 lines (limit 1000)"),
        "{}",
        run.out
    );
    assert!(run.has("; 1 problem(s)"), "{}", run.out);
}

#[test]
fn a_new_unstaged_file_over_the_limit_fails() {
    // What a `git add -A` commit would hold, not just what is tracked.
    let repo = Repo::new("size");
    repo.check(&[("src/kept.py", &text_lines(5, "line"))], &["size"]);
    repo.write("src/new.py", text_lines(1200, "line"));
    let run = repo.run(&["size"]);
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(
        run.has("src/new.py: 1200 lines (limit 1000)"),
        "{}",
        run.out
    );
}

#[test]
fn every_offender_is_named() {
    let run = size(&[
        ("src/big.py", &text_lines(1001, "line")),
        ("src/bigger.py", &text_lines(2000, "line")),
    ]);
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(
        run.has("src/big.py: 1001 lines (limit 1000)\nsrc/bigger.py: 2000 lines (limit 1000)\n"),
        "{}",
        run.out
    );
    assert!(run.has("2 over the limit; 2 problem(s)"), "{}", run.out);
}

#[test]
fn a_last_line_without_a_newline_still_counts() {
    let run = size(&[(
        "src/big.py",
        text_lines(1001, "line").trim_end_matches('\n'),
    )]);
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(
        run.has("src/big.py: 1001 lines (limit 1000)"),
        "{}",
        run.out
    );
}

#[test]
fn every_line_break_an_editor_shows_counts() {
    // A carriage return alone ends a line as `\r\n` does; a form feed does not.
    let lines = text_lines(1001, "line");
    let repo = Repo::new("size");
    repo.write("src/cr.py", lines.replace('\n', "\r"));
    repo.write("src/crlf.py", lines.replace('\n', "\r\n"));
    repo.write("src/feed.py", lines.replace('\n', "\x0c"));
    repo.add();
    let run = repo.run(&["size"]);
    assert!(
        run.has(
            "src/cr.py: 1001 lines (limit 1000)\nsrc/crlf.py: 1001 lines (limit 1000)\nscanned"
        ),
        "{}",
        run.out
    );
}

#[test]
fn a_file_at_exactly_the_limit_passes() {
    let run = size(&[("src/exact.py", &text_lines(MAX_LINES, "line"))]);
    assert_eq!(run.code, 0, "{}", run.out);
    assert!(run.has("0 over the limit"), "{}", run.out);
}

#[test]
fn exempt_json_over_the_limit_passes() {
    let run = size(&[("data/rows.json", &text_lines(2000, "row"))]);
    assert_eq!(run.code, 0, "{}", run.out);
    assert!(run.has("1 exempt"), "{}", run.out);
}

#[test]
fn a_binary_file_is_skipped_and_a_late_nul_is_not() {
    // The sniff is 8 KiB: a NUL inside it is a blob, a NUL past it is text.
    let repo = Repo::new("size");
    repo.write("data/blob.dat", vec![b"chunk".as_slice(); 2000].join(&0));
    let mut late = vec![b'x'; 8192];
    late.extend_from_slice(b"\0\n");
    late.extend_from_slice(text_lines(1500, "line").as_bytes());
    repo.write("data/late-nul.txt", late);
    repo.add();
    let run = repo.run(&["size"]);
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(
        run.has("data/late-nul.txt: 1501 lines (limit 1000)"),
        "{}",
        run.out
    );
    assert!(!run.has("data/blob.dat"), "{}", run.out);
    assert!(run.has("1 binary or missing"), "{}", run.out);
}

#[test]
fn replay_fixtures_globs_exempt_paths_at_any_depth() {
    // `**/replay_fixtures/**` reaches nested directories, and `**/` also
    // matches no directory at all.
    let fixtures = [
        "tests/replay_fixtures/tape.txt",
        "tests/replay_fixtures/run-1/deep/tape.txt",
        "replay_fixtures/tape.txt",
    ];
    let long = text_lines(1500, "line");
    let mut files: Vec<(&str, &str)> = fixtures.iter().map(|path| (*path, long.as_str())).collect();
    files.push(("tests/tape.txt", &long)); // beside them, and not exempt
    let run = size(&files);
    assert_eq!(run.code, 1, "{}", run.out);
    assert!(
        run.has("tests/tape.txt: 1500 lines (limit 1000)"),
        "{}",
        run.out
    );
    for path in fixtures {
        assert!(!run.has(&format!("{path}: ")), "{path}: {}", run.out);
    }
    assert!(run.has("3 exempt"), "{}", run.out);
}

#[test]
fn an_ignored_file_is_not_scanned() {
    let repo = Repo::new("size");
    repo.check(
        &[
            (".gitignore", "local/\n"),
            ("src/keep.py", &text_lines(5, "line")),
        ],
        &["size"],
    );
    repo.write("local/rom.bin", text_lines(2000, "line"));
    let run = repo.run(&["size"]);
    assert_eq!(run.code, 0, "{}", run.out);
    assert!(!run.has("local/rom.bin"), "{}", run.out);
}

#[cfg(unix)]
#[test]
fn a_dangling_link_and_a_link_to_a_directory_are_missing() {
    let repo = Repo::new("size");
    repo.write("src/keep.py", "x\n");
    std::os::unix::fs::symlink("no/such/target", repo.path("dangling")).unwrap_or_default();
    std::os::unix::fs::symlink("src", repo.path("dirlink")).unwrap_or_default();
    repo.add();
    let run = repo.run(&["size"]);
    assert_eq!(run.code, 0, "{}", run.out);
    assert!(
        run.has("scanned 3 files (0 exempt, 2 binary or missing)"),
        "{}",
        run.out
    );
}

#[test]
fn not_a_repository_refuses() {
    let run = Repo::plain("size").run(&["size"]);
    assert_eq!(run.code, 2, "{}", run.out);
    assert!(run.has("psiv-check: not a git repository"), "{}", run.out);
}

#[test]
fn a_subdirectory_is_refused() {
    let repo = Repo::new("size");
    repo.check(&[("src/small.py", &text_lines(5, "line"))], &["size"]);
    let run = repo.run_in(&repo.path("src"), &["size"]);
    assert_eq!(run.code, 2, "{}", run.out);
    assert!(
        run.has("psiv-check: run from the repository root"),
        "{}",
        run.out
    );
}

#[test]
fn an_argument_the_rule_does_not_take_is_refused() {
    // There is nothing to configure: no option can exempt a file.
    let repo = Repo::new("size");
    let run = repo.check(
        &[("src/small.py", &text_lines(5, "line"))],
        &["size", "--force"],
    );
    assert_eq!(run.code, 2, "{}", run.out);
    assert!(run.has("size takes no argument --force"), "{}", run.out);
}

/// docs/DEVELOPMENT.md's `### File size` section, up to the next heading.
fn size_section(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines
        .iter()
        .position(|line| line.trim() == "### File size")
        .expect("docs/DEVELOPMENT.md has a `### File size` heading");
    lines[start + 1..]
        .iter()
        .take_while(|line| !line.starts_with('#'))
        .copied()
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn the_documented_exempt_globs_are_the_rule_s() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/DEVELOPMENT.md");
    let section = size_section(&std::fs::read_to_string(path).unwrap_or_default());
    let mut documented: Vec<&str> = section
        .split('`')
        .skip(1)
        .step_by(2)
        .filter(|span| span.contains('*'))
        .collect();
    documented.sort_unstable();
    documented.dedup();
    let mut owned = EXEMPT.to_vec();
    owned.sort_unstable();
    assert_eq!(documented, owned);
    assert!(section.contains("psiv-check size"), "{section}");
    assert!(section.contains("rust/psiv-check/src/size.rs"), "{section}");
    assert!(section.contains("no exceptions list"), "{section}");
    assert!(!section.contains("issues/"), "{section}");
}
