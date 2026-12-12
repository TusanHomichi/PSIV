//! Godot's pinned downloads cover the version `.godot-version` pins, the
//! pins file is what `python3 tools/godot.py pin` writes, and `flake.nix`
//! takes its Godot from it (`psiv_check::godot_pins`).
//!
//! The committed pins and flake have no problems; a bumped version, a broken
//! or reformatted pins file, and a flake that keeps its own sums are each
//! named by the check, on files written here or on a changed copy of the
//! committed flake.

use std::fs;
use std::path::Path;

use psiv_check::godot_pins::{self, EDITOR_SUM, FLAKE, OWN_SUMS, flake_problems, pinned_text};
use psiv_release::godot::{
    DOWNLOAD_KINDS, DOWNLOADS_FILE, Download, VERSION_FILE, download, required_version,
};

/// A well-formed SHA-512 for a pin written here.
fn sum(digit: char) -> String {
    digit.to_string().repeat(128)
}

/// A flake that reads the pins as this repository's does, and nothing else.
const FLAKE_READING_THE_PINS: &str = "{\n  outputs = { self }:\n    let\n      godotDownloads = (builtins.fromJSON (builtins.readFile ./tools/godot-downloads.json)).\"4.7.1\";\n    in { sha512 = godotDownloads.editor.sha512; };\n}\n";

/// A throwaway tree holding `version`, the pins `document` and `flake`.
struct Tree {
    dir: psiv_testkit::TempDir,
}

impl Tree {
    fn new(version: &str, document: &str, flake: &str) -> Self {
        let dir = psiv_testkit::scratch_dir("godot-pins");
        let tree = Tree { dir };
        tree.write(VERSION_FILE, version);
        tree.write(DOWNLOADS_FILE, document);
        tree.write(FLAKE, flake);
        tree
    }

    fn root(&self) -> &Path {
        &self.dir
    }

    fn write(&self, name: &str, text: &str) {
        let path = self.root().join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .unwrap_or_else(|error| panic!("cannot make {}: {error}", parent.display()));
        }
        fs::write(&path, text)
            .unwrap_or_else(|error| panic!("cannot write {}: {error}", path.display()));
    }

    fn problems(&self) -> Vec<String> {
        godot_pins::report(self.root(), false).problems
    }
}

fn committed(name: &str) -> String {
    let path = psiv_testkit::repo_root().join(name);
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// The pins file as `pin` writes it for `version`, each kind with a file
/// and a sum.
fn written(version: &str, pins: &[(&str, &str, String)]) -> String {
    let downloads: Vec<(&str, Download)> = pins
        .iter()
        .map(|(kind, file, sha512)| {
            let pinned = Download {
                url: String::new(),
                file: (*file).to_owned(),
                sha512: sha512.clone(),
            };
            (*kind, pinned)
        })
        .collect();
    let downloads: Vec<(&str, &Download)> = downloads
        .iter()
        .map(|(kind, pinned)| (*kind, pinned))
        .collect();
    pinned_text(version, &downloads).unwrap_or_else(|error| panic!("{error}"))
}

fn both_kinds(version: &str) -> String {
    written(
        version,
        &[
            ("editor", "e.zip", sum('a')),
            ("templates", "t.tpz", sum('c')),
        ],
    )
}

// --------------------------------------------------------- the committed pins

#[test]
fn the_committed_pins_and_flake_have_no_problems() {
    let root = psiv_testkit::repo_root();
    let report = godot_pins::report(&root, true);
    assert!(report.problems.is_empty(), "{}", report.problems.join("\n"));
}

#[test]
fn the_pinned_version_has_every_download() {
    let root = psiv_testkit::repo_root();
    let version =
        required_version(&root.join(VERSION_FILE)).unwrap_or_else(|error| panic!("{error}"));
    for kind in DOWNLOAD_KINDS {
        let pinned = download(kind, &version, &root.join(DOWNLOADS_FILE))
            .unwrap_or_else(|error| panic!("{kind}: {error}"));
        assert!(
            pinned
                .url
                .ends_with(&format!("/{version}-stable/{}", pinned.file)),
            "{kind}: {}",
            pinned.url
        );
    }
}

#[test]
fn the_pins_file_is_what_pin_writes() {
    let root = psiv_testkit::repo_root();
    let version =
        required_version(&root.join(VERSION_FILE)).unwrap_or_else(|error| panic!("{error}"));
    let downloads: Vec<(&str, Download)> = DOWNLOAD_KINDS
        .iter()
        .map(|kind| {
            let pinned = download(kind, &version, &root.join(DOWNLOADS_FILE))
                .unwrap_or_else(|error| panic!("{kind}: {error}"));
            (*kind, pinned)
        })
        .collect();
    let downloads: Vec<(&str, &Download)> = downloads
        .iter()
        .map(|(kind, pinned)| (*kind, pinned))
        .collect();
    assert_eq!(
        committed(DOWNLOADS_FILE),
        pinned_text(&version, &downloads).unwrap_or_else(|error| panic!("{error}"))
    );
}

#[test]
fn the_flake_reads_the_pins_rather_than_its_own() {
    let flake = committed(FLAKE);
    assert_eq!(flake_problems(&flake), Vec::<String>::new());
    let pins = format!("./{DOWNLOADS_FILE}");
    let editor_sum = EDITOR_SUM.join(".");
    for (label, from, to, expected) in [
        (
            "no read",
            pins.as_str(),
            "./elsewhere.json",
            "reads no ./tools/godot-downloads.json",
        ),
        (
            "the editor's sum from elsewhere",
            editor_sum.as_str(),
            "godotDownloads.templates.sha512",
            "takes no godotDownloads.editor.sha512",
        ),
        (
            "its own sums",
            "godotDownloads = (",
            "godotHashes = { };\n      godotDownloads = (",
            "godotHashes: the flake keeps no Godot sums of its own",
        ),
        (
            "its own sums in an interpolation",
            "godotDownloads = (",
            "x = \"${godotHashes}\";\n      godotDownloads = (",
            "godotHashes: the flake keeps no Godot sums of its own",
        ),
        (
            "its own sums under a longer name",
            "godotDownloads = (",
            "godotHashesOld = { };\n      godotDownloads = (",
            "godotHashes: the flake keeps no Godot sums of its own",
        ),
        (
            "its own sums in a string",
            "godotDownloads = (",
            "x = throw \"no godotHashes\";\n      godotDownloads = (",
            "godotHashes: the flake keeps no Godot sums of its own",
        ),
        (
            "its own sums as a quoted name",
            "godotDownloads = (",
            "\"godotHashes\" = { };\n      godotDownloads = (",
            "godotHashes: the flake keeps no Godot sums of its own",
        ),
    ] {
        let changed = flake.replacen(from, to, 1);
        assert_ne!(
            changed, flake,
            "{label}: the flake no longer holds {from:?}"
        );
        let problems = flake_problems(&changed);
        assert_eq!(problems.len(), 1, "{label}: {problems:?}");
        assert!(problems[0].contains(expected), "{label}: {problems:?}");
    }
}

#[test]
fn a_comment_neither_reads_the_pins_nor_keeps_sums() {
    let flake = committed(FLAKE);
    let pins = format!("./{DOWNLOADS_FILE}");
    let commented = flake.replacen(
        "godotDownloads = (",
        &format!("# {OWN_SUMS} were the flake's own sums.\n      godotDownloads = ("),
        1,
    );
    assert_eq!(flake_problems(&commented), Vec::<String>::new());
    let read_elsewhere = flake.replacen(&pins, "./elsewhere.json", 1).replacen(
        "godotDownloads = (",
        &format!("# reads {pins}\n      godotDownloads = ("),
        1,
    );
    assert_eq!(
        flake_problems(&read_elsewhere),
        [format!(
            "{FLAKE}: reads no {pins}: the Nix shell's Godot must come from the pins"
        )]
    );
}

#[test]
fn interpolated_comments_do_not_count_as_string_content() {
    for expr in [
        r#""${ /* godotHashes */ godotDownloads.editor.sha512 }""#,
        "''${ # godotHashes\n godotDownloads.editor.sha512 }''",
        r#""${ "${ /* godotHashes */ godotDownloads.editor.sha512 }" }""#,
    ] {
        let text = FLAKE_READING_THE_PINS.replace("godotDownloads.editor.sha512", expr);
        assert_eq!(flake_problems(&text), Vec::<String>::new(), "{expr}");
    }
    let text = FLAKE_READING_THE_PINS.replace(
        "godotDownloads.editor.sha512",
        "''${godotDownloads.editor.sha512}\n${ /* godotHashes */ godotHashes }\ngodotHashes''",
    );
    let problems = flake_problems(&text);
    assert_eq!(problems.len(), 2, "{problems:?}");
    for (index, problem) in problems.iter().enumerate() {
        assert!(
            problem.starts_with(&format!("{FLAKE}:{}:", 6 + index)),
            "{problem}"
        );
    }
}

#[test]
fn an_interpolated_path_does_not_read_the_literal_pins_file() {
    let pins = format!("./{DOWNLOADS_FILE}");
    let text = FLAKE_READING_THE_PINS.replace(&pins, &format!("{pins}${{\".old\"}}"));
    let problems = flake_problems(&text);
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].contains("reads no"));
}

#[test]
fn the_editor_sum_may_be_taken_inside_an_interpolation() {
    let flake = committed(FLAKE);
    let selection = EDITOR_SUM.join(".");
    let changed = flake.replacen(
        &format!("sha512 = {selection};"),
        &format!("sha512 = \"${{{selection}}}\";"),
        1,
    );
    assert_ne!(changed, flake);
    assert_eq!(flake_problems(&changed), Vec::<String>::new());
}

#[test]
fn the_editor_sum_may_be_selected_with_spaces() {
    let flake = committed(FLAKE);
    let selection = EDITOR_SUM.join(".");
    let changed = flake.replacen(
        &format!("sha512 = {selection};"),
        &format!("sha512 = {};", EDITOR_SUM.join(" . ")),
        1,
    );
    assert_ne!(changed, flake);
    assert_eq!(flake_problems(&changed), Vec::<String>::new());
}

#[test]
fn a_flake_that_does_not_lex_is_a_problem() {
    let problems = flake_problems("{ x = \"open; }");
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(
        problems[0].starts_with("flake.nix: does not lex:"),
        "{problems:?}"
    );
}

// ------------------------------------------------------- negative controls

#[test]
fn negative_control_a_bumped_pin_without_downloads_fails_against_the_real_pins() {
    let tree = Tree::new("99.0.0\n", &committed(DOWNLOADS_FILE), &committed(FLAKE));
    let problems = tree.problems();
    for kind in DOWNLOAD_KINDS {
        assert!(
            problems.iter().any(|problem| problem.contains(&format!(
                "pins no {kind} download with a SHA-512 for Godot 99.0.0"
            ))),
            "{kind}: {problems:?}"
        );
    }
    assert_eq!(problems.len(), DOWNLOAD_KINDS.len(), "{problems:?}");
}

#[test]
fn negative_control_a_missing_kind_or_malformed_sum_is_no_pin() {
    let full = sum('0');
    for document in [
        format!("{{\"4.7.1\": {{\"editor\": {{\"file\": \"e.zip\", \"sha512\": \"{full}\"}}}}}}"),
        format!(
            "{{\"4.7.1\": {{\"editor\": {{\"file\": \"e.zip\", \"sha512\": \"short\"}}, \"templates\": {{\"file\": \"t.tpz\", \"sha512\": \"{full}\"}}}}}}"
        ),
        format!(
            "{{\"4.7.1\": {{\"editor\": {{\"file\": \"e.zip\"}}, \"templates\": {{\"file\": \"t.tpz\", \"sha512\": \"{full}\"}}}}}}"
        ),
        "[\"4.7.1\"]".to_owned(),
        "{\"4.7.1\": ".to_owned(),
    ] {
        let tree = Tree::new("4.7.1\n", &document, FLAKE_READING_THE_PINS);
        let problems = tree.problems();
        assert!(!problems.is_empty(), "{document}");
        assert!(
            problems
                .iter()
                .all(|problem| problem.starts_with("tools/godot-downloads.json: ")),
            "{document}: {problems:?}"
        );
    }
}

#[test]
fn a_well_formed_pin_resolves() {
    let tree = Tree::new(
        "4.7.1\n",
        &format!(
            "{{\"4.7.1\": {{\"editor\": {{\"file\": \"e.zip\", \"sha512\": \"{}\"}}}}}}",
            sum('0')
        ),
        FLAKE_READING_THE_PINS,
    );
    let pinned = download("editor", "4.7.1", &tree.root().join(DOWNLOADS_FILE))
        .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(pinned.sha512, sum('0'));
    let whole = Tree::new("4.7.1\n", &both_kinds("4.7.1"), FLAKE_READING_THE_PINS);
    assert_eq!(whole.problems(), Vec::<String>::new());
}

#[test]
fn a_pin_written_as_pin_writes_it_resolves() {
    let text = both_kinds("9.9.9");
    let tree = Tree::new("9.9.9\n", &text, FLAKE_READING_THE_PINS);
    let templates = download("templates", "9.9.9", &tree.root().join(DOWNLOADS_FILE))
        .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(
        (templates.file.as_str(), templates.sha512),
        ("t.tpz", sum('c'))
    );
    assert_eq!(
        text,
        format!(
            "{{\n  \"9.9.9\": {{\n    \"editor\": {{\n      \"file\": \"e.zip\",\n      \"sha512\": \"{}\"\n    }},\n    \"templates\": {{\n      \"file\": \"t.tpz\",\n      \"sha512\": \"{}\"\n    }}\n  }}\n}}\n",
            sum('a'),
            sum('c')
        )
    );
}

#[test]
fn negative_control_pins_not_as_pin_writes_them_are_a_problem() {
    let text = both_kinds("4.7.1");
    let second_version = text.replacen(
        "{\n  \"4.7.1\"",
        &format!(
            "{{\n  \"4.6.1\": {{\n    \"editor\": {{\n      \"file\": \"e.zip\",\n      \"sha512\": \"{}\"\n    }}\n  }},\n  \"4.7.1\"",
            sum('b')
        ),
        1,
    );
    let extra_key = text.replacen(
        "\"file\": \"e.zip\",",
        "\"file\": \"e.zip\",\n      \"url\": \"u\",",
        1,
    );
    let reordered = text.replacen(
        &format!("\"file\": \"e.zip\",\n      \"sha512\": \"{}\"", sum('a')),
        &format!("\"sha512\": \"{}\",\n      \"file\": \"e.zip\"", sum('a')),
        1,
    );
    let compact: String = text.split_whitespace().collect::<Vec<_>>().join(" ") + "\n";
    let indented = text.replace("  ", "    ");
    let no_newline = text.trim_end().to_owned();
    let raw_accent = text.replacen("e.zip", "\u{e9}.zip", 1);
    for (label, document, line) in [
        ("a second version", second_version, 2),
        ("an extra key", extra_key, 5),
        ("keys reordered", reordered, 4),
        ("compact", compact, 1),
        ("four-space indent", indented, 2),
        ("no final newline", no_newline, 12),
        ("a character past ~ written raw", raw_accent, 4),
    ] {
        assert_ne!(document, text, "{label}");
        let tree = Tree::new("4.7.1\n", &document, FLAKE_READING_THE_PINS);
        assert_eq!(
            tree.problems(),
            [format!(
                "tools/godot-downloads.json:{line}: not what `python3 tools/godot.py pin` writes for Godot 4.7.1; run it"
            )],
            "{label}"
        );
    }
    let escaped = text.replacen("e.zip", "\\u00e9.zip", 1);
    let tree = Tree::new("4.7.1\n", &escaped, FLAKE_READING_THE_PINS);
    assert_eq!(tree.problems(), Vec::<String>::new());
}

#[test]
fn a_malformed_version_file_is_a_problem() {
    let tree = Tree::new("4.7.1 beta\n", &both_kinds("4.7.1"), FLAKE_READING_THE_PINS);
    let problems = tree.problems();
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(
        problems[0].starts_with(".godot-version:1: "),
        "{problems:?}"
    );
    assert!(
        problems[0].contains("must hold one version"),
        "{problems:?}"
    );
}

// ------------------------------------------------------------ which trees

#[test]
fn a_tree_without_the_pins_skips_unless_it_is_this_repository() {
    let dir = psiv_testkit::scratch_dir("godot-pins");
    fs::write(dir.join(VERSION_FILE), "4.7.1\n").unwrap_or_else(|error| panic!("{error}"));
    let skipped = godot_pins::report(&dir, false);
    assert!(skipped.problems.is_empty(), "{:?}", skipped.problems);
    assert_eq!(
        skipped.summary,
        ["godot pins: skipped (no tools/godot-downloads.json)"]
    );
    let required = godot_pins::report(&dir, true);
    assert!(
        required
            .problems
            .iter()
            .any(|problem| problem.starts_with("tools/godot-downloads.json: ")),
        "{:?}",
        required.problems
    );
    assert!(
        required
            .problems
            .iter()
            .any(|problem| problem.starts_with("flake.nix: cannot read")),
        "{:?}",
        required.problems
    );
}
