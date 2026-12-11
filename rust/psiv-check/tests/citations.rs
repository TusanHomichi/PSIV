//! The retail citation check (issue #158) on a tiny disassembly.
//!
//! The fixture citations are written `{asm}:N` and filled in at run time, so
//! the real check, which reads this file too, finds no citation in it.

mod common;

use std::fs;
use std::path::Path;

use common::Scratch;
use psiv_check::citations::run;

/// `text` with `{asm}` spelled as the disassembly's file name.
fn fill(text: &str) -> String {
    text.replace("{asm}", concat!("ps4", ".asm"))
}

// Routine spans 1-3; Other spans 4-5 and Routine's body calls it (line 2).
const DISASM: &str = "Routine:\n\tjsr Other\n\trts\nOther:\n\trts\n";
const DOC: &str = "`Routine`, {asm}:2\n`Other`, {asm}:5\n`Other` (`{asm}:5`)\n{asm}:5 (Other)\n{asm}:2 (Other)\n`Other`, {asm}:3\n{asm}:99\n{asm}:4\n";

// A routine with a branch target and a named loop inside it, then a separator
// and a second routine; then a named routine right after a branch target.
const ROUTINES: &str = "Main:\n\tmoveq #0, d0\nloc_1A2B:\n\tmoveq #1, d0\nMain_FillLoop:\n\tdbf d7, Main_FillLoop\n\trts\n\
; -----------------------------------------------------------------\n\
Next:\n\trts\nloc_2C3D:\n\trts\nNamed:\n\trts\n";

struct Case {
    scratch: Scratch,
}

impl Case {
    fn new() -> Self {
        let scratch = Scratch::new("citations");
        fs::create_dir_all(scratch.path.join("reference/ps4disasm")).unwrap_or_default();
        Case { scratch }
    }

    fn root(&self) -> &Path {
        &self.scratch.path
    }

    fn check_with(&self, doc: &str, disasm: &str) -> (Vec<String>, String) {
        fs::write(self.root().join("README.md"), fill(doc)).unwrap_or_default();
        fs::write(
            self.root().join("reference/ps4disasm").join(fill("{asm}")),
            disasm,
        )
        .unwrap_or_default();
        run(self.root(), None, &["README.md".to_owned()])
    }
}

fn check_with(doc: &str, disasm: &str) -> (Vec<String>, String) {
    Case::new().check_with(doc, disasm)
}

fn check(doc: &str) -> (Vec<String>, String) {
    check_with(doc, DISASM)
}

fn summary(
    citations: usize,
    verified: usize,
    use_sites: usize,
    unverified: usize,
    mismatches: usize,
) -> String {
    format!(
        "citations: {citations} citation(s), {verified} label-verified, {use_sites} use-site, {unverified} unverified, {mismatches} mismatch(es)"
    )
}

/// Each mismatch after its `path:line: ` prefix.
fn reasons(mismatches: &[String]) -> Vec<String> {
    mismatches
        .iter()
        .map(|line| {
            line.split_once(": ")
                .map_or_else(|| line.clone(), |(_, rest)| rest.to_owned())
        })
        .collect()
}

#[test]
fn the_forms_agree_with_the_label_bodies() {
    let (mismatches, found) = check(DOC);
    assert_eq!(found, summary(8, 4, 1, 1, 2));
    assert!(
        mismatches[0].contains(&fill("Other is at line 4-5, not {asm}:3-3")),
        "{mismatches:?}"
    );
    assert!(
        mismatches[1].contains("past the disassembly's 5 lines"),
        "{mismatches:?}"
    );
}

#[test]
fn a_range_within_the_body_passes_and_an_off_by_one_label_fails() {
    let (mismatches, found) = check("`Routine`, {asm}:1-3\n`Other`, {asm}:3\n");
    assert_eq!(found, summary(2, 1, 0, 0, 1));
    assert!(
        mismatches[0].contains(&fill("Other is at line 4-5, not {asm}:3-3")),
        "{mismatches:?}"
    );
}

#[test]
fn a_reference_the_body_does_not_cover_but_the_lines_use_passes() {
    assert_eq!(check("`Other`, {asm}:2\n").1, summary(1, 0, 1, 0, 0));
}

#[test]
fn a_bare_citation_is_unverified_not_failed() {
    let (mismatches, found) = check("{asm}:4\n");
    assert!(mismatches.is_empty(), "{mismatches:?}");
    assert!(found.contains("1 unverified"), "{found}");
}

#[test]
fn a_label_the_disassembly_does_not_define_is_unverified() {
    let (mismatches, found) = check("`NotThere`, {asm}:4\n");
    assert!(mismatches.is_empty(), "{mismatches:?}");
    assert!(found.contains("1 unverified"), "{found}");
}

#[test]
fn an_absent_disassembly_is_skipped() {
    let case = Case::new();
    fs::write(case.root().join("README.md"), fill(DOC)).unwrap_or_default();
    assert_eq!(
        run(case.root(), None, &["README.md".to_owned()]),
        (
            Vec::new(),
            fill("citations: skipped (no reference/ps4disasm/{asm})")
        )
    );
}

#[test]
fn a_disassembly_named_on_the_command_line_is_read() {
    let case = Case::new();
    fs::write(case.root().join("README.md"), fill("`Other`, {asm}:3\n")).unwrap_or_default();
    fs::write(case.root().join("elsewhere.asm"), DISASM).unwrap_or_default();
    let (mismatches, found) = run(
        case.root(),
        Some(&case.root().join("elsewhere.asm")),
        &["README.md".to_owned()],
    );
    assert_eq!(found, summary(1, 0, 0, 0, 1));
    assert_eq!(mismatches.len(), 1);
}

#[test]
fn a_routine_runs_past_its_branch_targets_and_loops() {
    // Line 6 sits past `loc_1A2B` and `Main_FillLoop`, both inside Main.
    let (mismatches, found) = check_with("`Main`, {asm}:6\n`Main` ({asm}:1-7)\n", ROUTINES);
    assert!(mismatches.is_empty(), "{mismatches:?}");
    assert!(found.contains("2 label-verified"), "{found}");
}

#[test]
fn a_routine_ends_at_the_separator() {
    // Line 9 is `Next`, past the separator at line 8 that closes Main.
    let (mismatches, _) = check_with("`Main`, {asm}:9\n", ROUTINES);
    assert_eq!(mismatches.len(), 1, "{mismatches:?}");
    assert!(
        mismatches[0].contains(&fill("Main is at line 1-7, not {asm}:9-9")),
        "{mismatches:?}"
    );
}

#[test]
fn a_routine_ends_at_the_next_named_label() {
    // `loc_2C3D` stays inside Next; `Named` opens a routine of its own.
    let (mismatches, _) = check_with("`Next`, {asm}:12\n`Next`, {asm}:13\n", ROUTINES);
    assert_eq!(mismatches.len(), 1, "{mismatches:?}");
    assert!(
        mismatches[0].contains(&fill("Next is at line 9-12, not {asm}:13-13")),
        "{mismatches:?}"
    );
}

#[test]
fn the_label_beside_a_citation_is_the_one_read() {
    // Two labels then two lines read the second label against the first
    // line: the form the audit rewrote as one label per citation.
    let (mismatches, _) = check("`Routine` and `Other` (`{asm}:1`, `{asm}:4`)\n");
    assert_eq!(mismatches.len(), 1, "{mismatches:?}");
    assert!(
        mismatches[0].contains(&fill("Other is at line 4-5, not {asm}:1-1")),
        "{mismatches:?}"
    );
    assert!(
        check("`Routine` (`{asm}:1`) and `Other` (`{asm}:4`)\n")
            .0
            .is_empty()
    );
}

#[test]
fn a_citation_with_the_disassembly_path_is_paired() {
    let (mismatches, found) =
        check("`Other` (`reference/ps4disasm/{asm}:5`)\n`Other`, reference/ps4disasm/{asm}:3\n");
    assert!(found.contains("1 label-verified"), "{found}");
    assert_eq!(mismatches.len(), 1, "{mismatches:?}");
    assert!(
        mismatches[0].contains(&fill("Other is at line 4-5, not {asm}:3-3")),
        "{mismatches:?}"
    );
}

#[test]
fn a_compact_citation_after_a_full_one_is_read() {
    // `:N` follows a full citation in the same file and pairs like one; a
    // `:N` in a file with no full citation is not a citation.
    let (mismatches, found) =
        check("`Routine` ({asm}:1) and `Other` (`:3`)\n| `Other`, `:4-5` |\n");
    assert_eq!(found, summary(3, 2, 0, 0, 1));
    assert!(
        mismatches[0].contains(&fill("Other is at line 4-5, not {asm}:3-3")),
        "{mismatches:?}"
    );
    assert_eq!(check("`Other` (`:3`) at 12:30\n").1, summary(0, 0, 0, 0, 0));
}

#[test]
fn a_bare_offset_continuing_a_list_is_read() {
    // The list's later items are lines too; a count or a value after a
    // citation is not.
    let big = format!("{DISASM}{}", "\trts\n".repeat(200));
    let (mismatches, found) = check_with(
        "`Routine` ({asm}:1-3,105, `106`, 999)\n({asm}:4, 153 entries)\n(`:5`, 0)\n",
        &big,
    );
    assert_eq!(found, summary(6, 1, 0, 4, 1));
    assert!(
        mismatches[0].contains(&fill("{asm}:999-999 is past the disassembly's 205 lines")),
        "{mismatches:?}"
    );
}

#[test]
fn every_separator_in_use_is_read_and_an_address_fails() {
    // An en dash range, a slash list and grep's trailing colon are read; a
    // ROM address after the file name is not a line and fails.
    let big = format!("{DISASM}{}", "\trts\n".repeat(200));
    let (mismatches, found) = check_with(
        "`Other` ({asm}:4\u{2013}5)\n{asm}:101/999\n{asm}:3: rts\n{asm}:5D48\n",
        &big,
    );
    assert_eq!(found, summary(4, 1, 0, 2, 2));
    assert!(
        mismatches[0].contains(&fill("{asm}:999-999 is past")),
        "{mismatches:?}"
    );
    assert!(
        mismatches[1].contains(&fill("{asm}:5D48 is not a line citation")),
        "{mismatches:?}"
    );
}

#[test]
fn a_malformed_range_end_fails_and_a_trailing_label_reads_a_dash() {
    // The range end is part of the citation: a typo in it is not passed over
    // as the bare start, and `N–M (Label)` pairs like `N-M (Label)`.
    let (mismatches, found) = check("{asm}:4-999oops\n{asm}:4\u{2013}5 (Routine)\n");
    assert_eq!(found, summary(1, 0, 0, 0, 2));
    assert!(
        mismatches[0].contains(&fill("{asm}:4-999oops is not a line citation")),
        "{mismatches:?}"
    );
    assert!(
        mismatches[1].contains(&fill("Routine is at line 1-3, not {asm}:4-5")),
        "{mismatches:?}"
    );
}

#[test]
fn a_citation_must_be_its_whole_token() {
    // Every malformed tail fails, compact ones included; a range split across
    // lines fails; an open end and a full stop are read.
    let (mismatches, _) = check(
        "{asm}:4,999oops and {asm}:4, `101-9x`\n{asm}:4,999- and {asm}:4 / 999oops\n{asm}:1,99oops and {asm}:1,99\n",
    );
    let mut expected: Vec<String> = ["999oops", "101-9x", "999-", "999oops", "99oops"]
        .iter()
        .map(|tail| format!("{tail} is not a line citation"))
        .collect();
    expected.push(fill("{asm}:99-99 is past the disassembly's 5 lines"));
    assert_eq!(reasons(&mismatches), expected);
    let bad = ["4-abc", "4..abc", "4/999oops", "4-"];
    let mut doc: String = bad.iter().map(|tail| format!("{{asm}}:{tail}\n")).collect();
    doc.push_str("{asm}:4+ and `:999oops`.\nSee {asm}:4.\n");
    let (mismatches, found) = check(&doc);
    let mut expected: Vec<String> = bad
        .iter()
        .map(|tail| fill(&format!("{{asm}}:{tail} is not a line citation")))
        .collect();
    expected.push(":999oops is not a line citation".to_owned());
    assert_eq!(reasons(&mismatches), expected);
    assert!(found.contains("5 mismatch(es)"), "{found}");
}

#[test]
fn a_dotted_range_is_read_whole() {
    let (mismatches, _) = check("`Other` ({asm}:4..6)\n`Routine`, {asm}:1..3\n");
    assert_eq!(mismatches.len(), 1, "{mismatches:?}");
    assert!(
        mismatches[0].contains(&fill("{asm}:4-6 is past the disassembly's 5 lines")),
        "{mismatches:?}"
    );
}

#[test]
fn the_asm_of_a_citation_is_not_its_label() {
    // Without a label beside it the citation is unverified, not read against
    // a routine named `asm`.
    let (mismatches, found) = check_with("see ({asm}:1)\n", &format!("{DISASM}asm:\n\trts\n"));
    assert!(mismatches.is_empty(), "{mismatches:?}");
    assert!(found.contains("1 unverified"), "{found}");
}

/// Issue #888: the line scanner read the first word of a path before the
/// disassembly's name as the citation's label.
#[test]
fn a_path_before_the_disassembly_is_not_a_label() {
    let (mismatches, found) = check_with("my-dir/{asm}:4\n", &format!("{DISASM}my:\n\trts\n"));
    assert!(mismatches.is_empty(), "{mismatches:?}");
    assert!(found.contains("1 unverified"), "{found}");
}

/// A digit of another script is no line number: the grammar reads its
/// token as malformed rather than skipping it.
#[test]
fn a_numeral_of_another_script_fails() {
    let (mismatches, _) = check("`Other`, {asm}:\u{665}\n");
    assert_eq!(
        reasons(&mismatches),
        [fill("{asm}:\u{665} is not a line citation")]
    );
}

#[test]
fn every_text_file_is_read_whatever_its_suffix() {
    // A C comment and a tape comment are citations too; a binary file and a
    // dangling link are passed over, not a crash.
    let case = Case::new();
    case.check_with("", DISASM);
    let root = case.root();
    fs::write(root.join("trace.c"), fill("/* Other, {asm}:3 */\n")).unwrap_or_default();
    fs::write(root.join("run.tape"), fill("# Other ({asm}:3)\n")).unwrap_or_default();
    fs::write(root.join("art.bin"), fill("\0Other, {asm}:3")).unwrap_or_default();
    let mut files = vec![
        "trace.c".to_owned(),
        "run.tape".to_owned(),
        "art.bin".to_owned(),
    ];
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(root.join("SECURITY.md"), root.join("AGENTS.md"))
            .unwrap_or_default();
        files.push("AGENTS.md".to_owned());
    }
    let (mismatches, found) = run(root, None, &files);
    assert_eq!(mismatches.len(), 2, "{mismatches:?}");
    assert!(found.contains("2 citation(s)"), "{found}");
}

#[test]
fn line_breaks_are_read_the_way_text_is_split() {
    // A carriage return ends a line as a newline does, and so do the other
    // breaks text splitting knows, so the cited file's line numbers count them.
    let (mismatches, _) = check("`Other`, {asm}:5\r`Other`, {asm}:3\r\n\x0c`Other`, {asm}:2\n");
    assert_eq!(
        reasons(&mismatches),
        [fill("Other is at line 4-5, not {asm}:3-3")]
    );
    assert!(mismatches[0].starts_with("README.md:2: "), "{mismatches:?}");
}
