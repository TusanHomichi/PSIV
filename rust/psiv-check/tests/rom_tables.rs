//! The copied-table check (issue #149) on a synthetic pack, and on the real
//! one.
//!
//! The synthetic enemies have made-up names and values, so nothing here is
//! the cartridge's. The real-pack case writes its table to a temporary
//! directory only, and passes without a pack.

mod common;

use std::fs;

use common::{Scratch, own_checkout};
use psiv_check::rom_tables::{
    RECORD_STATS, RECORD_WINDOW, REMOVED_BLOBS, STATS, SYNTHETIC_TILES, TABLE_RECORDS, blob_id,
    rom_signatures_in, run, tile_digest, tiles_in,
};

/// A synthetic record: a distinct name and distinct values.
struct Enemy {
    id: usize,
    symbol: String,
    display_name: String,
    hp: usize,
    stats: Vec<usize>,
}

fn enemy(index: usize) -> Enemy {
    let letter = char::from(b'A' + u8::try_from(index).unwrap_or_default());
    Enemy {
        id: index,
        symbol: format!("Quorbix{letter}"),
        display_name: format!("QUORBIX {letter}"),
        hp: 9000 + index,
        stats: (0..STATS.len())
            .map(|slot| 300 + 10 * index + slot)
            .collect(),
    }
}

fn enemies() -> Vec<Enemy> {
    (0..TABLE_RECORDS + 4).map(enemy).collect()
}

fn stat_fields(record: &Enemy) -> Vec<String> {
    STATS
        .iter()
        .zip(&record.stats)
        .map(|(stat, value)| format!("\"{stat}\": {value}"))
        .collect()
}

/// The pack's own shape.
fn pack_json(records: &[Enemy]) -> String {
    let rows: Vec<String> = records
        .iter()
        .map(|r| {
            format!(
                "{{\"id\": {}, \"symbol\": \"{}\", \"display_name\": \"{}\", \"hp\": {}, \"stats\": {{{}}}}}",
                r.id,
                r.symbol,
                r.display_name,
                r.hp,
                stat_fields(r).join(", ")
            )
        })
        .collect();
    format!("{{\"enemies\": [{}]}}", rows.join(", "))
}

/// The removed replay pack's shape: one object per enemy.
fn as_json(records: &[Enemy]) -> String {
    let rows: Vec<String> = records
        .iter()
        .map(|r| {
            format!(
                "{{\"id\": {}, \"name\": \"{}\", \"hp\": {}, {}}}",
                r.id,
                r.symbol.to_uppercase(),
                r.hp,
                stat_fields(r).join(", ")
            )
        })
        .collect();
    format!("{{\"enemies\": [{}]}}", rows.join(", "))
}

fn values(record: &Enemy, keep: usize) -> String {
    record.stats[..keep]
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(" ")
}

struct Guard {
    scratch: Scratch,
}

impl Guard {
    fn new() -> Self {
        let scratch = Scratch::new("rom tables");
        fs::create_dir_all(scratch.path.join("pack/battle")).unwrap_or_default();
        fs::write(
            scratch.path.join("pack/battle/enemies.json"),
            pack_json(&enemies()),
        )
        .unwrap_or_default();
        Guard { scratch }
    }

    fn check_in(&self, text: &str, pack: &str) -> (Vec<String>, String) {
        fs::write(self.scratch.path.join("file.txt"), text).unwrap_or_default();
        run(
            &self.scratch.path,
            Some(&self.scratch.path.join(pack)),
            &["file.txt".to_owned()],
        )
        .unwrap_or_else(|error| panic!("{error}"))
    }

    fn check(&self, text: &str) -> (Vec<String>, String) {
        self.check_in(text, "pack")
    }
}

#[test]
fn a_table_of_records_fails() {
    let (problems, _) = Guard::new().check(&as_json(&enemies()[..TABLE_RECORDS]));
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(
        problems[0].contains(&format!("{TABLE_RECORDS} enemy records")),
        "{problems:?}"
    );
}

#[test]
fn a_markdown_table_fails_too() {
    let rows: Vec<String> = enemies()
        .iter()
        .map(|r| {
            format!(
                "| {} | {} | {} |",
                r.display_name,
                r.hp,
                values(r, STATS.len()).replace(' ', " | ")
            )
        })
        .collect();
    assert_eq!(Guard::new().check(&rows.join("\n")).0.len(), 1);
}

#[test]
fn fewer_records_than_a_table_pass() {
    let (problems, summary) = Guard::new().check(&as_json(&enemies()[..TABLE_RECORDS - 1]));
    assert!(problems.is_empty(), "{problems:?}");
    assert!(summary.contains("1 file(s) scanned"), "{summary}");
}

#[test]
fn names_alone_pass() {
    let names: Vec<String> = enemies().into_iter().map(|r| r.display_name).collect();
    assert!(Guard::new().check(&names.join(" ")).0.is_empty());
}

#[test]
fn a_record_needs_its_hp_and_enough_stats() {
    let guard = Guard::new();
    let with = |keep: usize| {
        enemies()
            .iter()
            .map(|r| format!("{} {} {}", r.symbol, r.hp, values(r, keep)))
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert!(guard.check(&with(RECORD_STATS - 1)).0.is_empty());
    let no_hp = enemies()
        .iter()
        .map(|r| format!("{} {}", r.symbol, values(r, STATS.len())))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(guard.check(&no_hp).0.is_empty());
    assert_eq!(guard.check(&with(RECORD_STATS)).0.len(), 1);
}

#[test]
fn values_past_the_window_are_not_the_record() {
    let far: Vec<String> = enemies()
        .iter()
        .map(|r| {
            format!(
                "{}{}{} {}",
                r.symbol,
                " ".repeat(RECORD_WINDOW),
                r.hp,
                values(r, STATS.len())
            )
        })
        .collect();
    assert!(Guard::new().check(&far.join("\n")).0.is_empty());
}

#[test]
fn the_window_counts_characters_not_bytes() {
    // An accented separator is two bytes and one character.
    let near: Vec<String> = enemies()
        .iter()
        .map(|r| {
            format!(
                "{}{}{} {}",
                r.symbol,
                "é".repeat(RECORD_WINDOW - 30),
                r.hp,
                values(r, STATS.len())
            )
        })
        .collect();
    assert_eq!(Guard::new().check(&near.join("\n")).0.len(), 1);
}

#[test]
fn without_a_pack_the_scan_is_skipped() {
    let guard = Guard::new();
    let (problems, summary) = guard.check_in(&as_json(&enemies()), "none");
    assert!(problems.is_empty(), "{problems:?}");
    assert!(summary.contains("records skipped"), "{summary}");
}

#[test]
fn blob_ids_are_gits() {
    // `git hash-object` of an empty file and of "hello\n".
    assert_eq!(blob_id(b""), "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391");
    assert_eq!(
        blob_id(b"hello\n"),
        "ce013625030ba8dba906f756967f9e9ca394464a"
    );
    assert!(REMOVED_BLOBS.iter().all(|blob| blob.len() == 40));
}

/// A synthetic 8x8 pattern, one row per literal.
fn rows() -> Vec<String> {
    "KKKKKKKK KQQQQQQK KQZZZZQK KQZKKZQK KQZKKZQK KQZZZZQK KQQQQQQK KKKKKKKK"
        .split(' ')
        .map(str::to_owned)
        .collect()
}

fn literal_block(rows: &[String], quote: char, per_line: usize) -> String {
    let lines: Vec<String> = rows
        .chunks(per_line)
        .map(|chunk| {
            chunk
                .iter()
                .map(|row| format!("{quote}{row}{quote}"))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .collect();
    format!(
        "let rows = [\n{},\n];\n",
        lines
            .iter()
            .map(|line| format!("    {line}"))
            .collect::<Vec<_>>()
            .join(",\n")
    )
}

fn block(rows: &[String]) -> String {
    literal_block(rows, '"', 1)
}

fn concat(parts: &[&[String]]) -> Vec<String> {
    parts.concat()
}

fn changed() -> Vec<String> {
    let mut rows = rows();
    rows[7] = "KKKKKKKQ".to_owned();
    rows
}

fn names(count: usize) -> Vec<String> {
    (1..=count).map(|n| format!("SYMBOL{n:02}")).collect()
}

#[test]
fn a_pixel_string_tile_fails() {
    for (quote, per_line) in [('"', 1), ('"', 7), ('\'', 4)] {
        assert_eq!(
            tiles_in(&literal_block(&rows(), quote, per_line), &[]),
            [2],
            "{quote} {per_line}"
        );
    }
}

#[test]
fn nine_tiles_are_nine_problems() {
    assert_eq!(tiles_in(&block(&rows()).repeat(9), &[]).len(), 9);
}

#[test]
fn a_listed_picture_passes_and_only_it() {
    let digest = tile_digest(&rows().iter().map(String::as_str).collect::<Vec<_>>());
    let listed = [digest.as_str()];
    assert!(tiles_in(&block(&rows()), &listed).is_empty());
    assert_eq!(
        tiles_in(&block(&changed()), &listed).len(),
        1,
        "one pixel changed"
    );
    let reordered = concat(&[&rows()[1..], &rows()[..1]]);
    assert_eq!(
        tiles_in(&block(&reordered), &listed).len(),
        1,
        "rows reordered"
    );
}

#[test]
fn a_listed_picture_exempts_itself_alone() {
    let digest = tile_digest(&rows().iter().map(String::as_str).collect::<Vec<_>>());
    let listed = [digest.as_str()];
    let both = concat(&[&rows(), &changed()]);
    assert_eq!(tiles_in(&block(&both), &listed), [10], "nested");
    assert_eq!(
        tiles_in(&literal_block(&both, '"', 16), &listed),
        [2],
        "flat"
    );
    assert!(
        tiles_in(&block(&concat(&[&rows(), &rows()])), &listed).is_empty(),
        "listed twice"
    );
}

#[test]
fn rows_after_an_exemption_are_still_read() {
    assert_eq!(
        tiles_in(&block(&concat(&[&names(8), &rows()])), &[]).len(),
        1,
        "after a list"
    );
    assert_eq!(
        tiles_in(&block(&concat(&[&names(8), &names(8), &rows()])), &[]).len(),
        1,
        "after two"
    );
    assert_eq!(
        tiles_in(&block(&concat(&[&rows(), &names(8)])), &[]).len(),
        1,
        "before a list"
    );
    let digest = tile_digest(&rows().iter().map(String::as_str).collect::<Vec<_>>());
    let found = tiles_in(
        &block(&concat(&[&rows(), &names(8), &changed()])),
        &[digest.as_str()],
    );
    assert_eq!(
        found,
        [18],
        "listed tile, names, then a tile that is not listed"
    );
}

#[test]
fn no_text_in_the_file_exempts_a_tile() {
    let tile = block(&rows());
    let digest = tile_digest(&rows().iter().map(String::as_str).collect::<Vec<_>>());
    for above in [
        "// A synthetic map.",
        "/* synthetic */",
        "# synthetic",
        "let label = \"// synthetic\";",
        "const L: &'static str = \"'// synthetic\";",
        "`// synthetic`",
        &digest,
    ] {
        assert_eq!(
            tiles_in(&format!("{above}\n{tile}"), &[]).len(),
            1,
            "{above}"
        );
    }
}

#[test]
fn the_listed_pictures_are_digests() {
    for digest in SYNTHETIC_TILES {
        assert!(
            digest.len() == 64
                && digest
                    .bytes()
                    .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')),
            "{digest}"
        );
    }
}

#[test]
fn a_numbered_name_list_is_not_a_tile() {
    assert!(tiles_in(&block(&names(8)), &[]).is_empty());
    assert!(
        tiles_in(&block(&names(12)), &[]).is_empty(),
        "past eight names"
    );
}

#[test]
fn a_list_of_offsets_is_not_a_tile() {
    let offsets: Vec<String> = (0..8)
        .map(|n| format!("0x{:06X}", 0xD526 + n * 16))
        .collect();
    assert!(tiles_in(&block(&offsets), &[]).is_empty());
    let mut one = offsets.clone();
    one[7] = "KKKKKKKK".to_owned();
    assert_eq!(
        tiles_in(&block(&one), &[]).len(),
        1,
        "one row that is no number"
    );
    assert_eq!(
        tiles_in(&block(&concat(&[&offsets, &rows()])), &[]).len(),
        1,
        "a tile after them"
    );
}

#[test]
fn a_tile_that_only_looks_numbered_still_fails() {
    let repeated = vec![names(1)[0].clone(); 8];
    assert_eq!(tiles_in(&block(&repeated), &[]).len(), 1, "a repeated row");
    let prefixes: Vec<String> = "ABABABAB"
        .chars()
        .enumerate()
        .map(|(n, letter)| format!("{}{n:02}", letter.to_string().repeat(6)))
        .collect();
    assert_eq!(
        tiles_in(&block(&prefixes), &[]).len(),
        1,
        "letters that change"
    );
    assert_eq!(
        tiles_in(&block(&concat(&[&names(8), &rows()])), &[]).len(),
        1,
        "a tile right after a list"
    );
}

#[test]
fn shapes_that_are_not_a_tile_pass() {
    assert!(tiles_in(&block(&rows()[..7]), &[]).is_empty(), "seven rows");
    let spaced: Vec<String> = rows()
        .iter()
        .map(|row| format!("{} {}", &row[..3], &row[4..]))
        .collect();
    assert!(tiles_in(&block(&spaced), &[]).is_empty(), "a space is text");
    let apart: Vec<String> = rows()
        .iter()
        .map(|row| format!("check(\"{row}\");"))
        .collect();
    assert!(
        tiles_in(&apart.join("\n"), &[]).is_empty(),
        "rows separated by code"
    );
    let long: Vec<String> = rows().iter().map(|row| format!("{row}K")).collect();
    assert!(tiles_in(&block(&long), &[]).is_empty(), "nine columns");
}

#[test]
fn the_tree_scan_reports_the_line() {
    let scratch = Scratch::new("rom tables");
    fs::write(
        scratch.path.join("art.rs"),
        format!("fn f() {{}}\n{}", block(&rows())),
    )
    .unwrap_or_default();
    let (problems, _) = run(
        &scratch.path,
        Some(&scratch.path.join("none")),
        &["art.rs".to_owned()],
    )
    .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(
        problems[0].starts_with("art.rs:3: an 8x8 tile"),
        "{problems:?}"
    );
}

// Committed ROM byte signatures fail in extractor source (#461).

#[test]
fn raw_signature_constants_fail() {
    let rust_const = "const SETUP_SIGNATURE: [u8; 4] = [0x01, 0x02, 0x03, 0x04];\n";
    assert_eq!(
        rom_signatures_in("rust/psiv-pack/src/rom.rs", rust_const).len(),
        1
    );
    for raw_byte in [
        "const B_SIGNATURE: &[u8] = br\"NuNq\";\n",
        "const C_SIGNATURE: &[u8] = br#\"NuNq\"#;\n",
    ] {
        assert_eq!(
            rom_signatures_in("rust/psiv-pack/src/rom.rs", raw_byte).len(),
            1,
            "{raw_byte}"
        );
    }
    for sample in [
        "FOO_SIGNATURE = bytes.fromhex(\"deadbeef\")\n",
        "FOO_SIGNATURE = bytes([0x01, 0x02, 0x03, 0x04])\n",
        "FOO_SIGNATURE = [0x01, 0x02, 0x03, 0x04]\n",
        "FOO_SIGNATURE = (0x01, 0x02, 0x03, 0x04)\n",
        "FOO_SIGNATURE = bytearray([0x01, 0x02, 0x03, 0x04])\n",
    ] {
        assert_eq!(
            rom_signatures_in("rust/psiv-pack/src/m68k.rs", sample).len(),
            1,
            "{sample}"
        );
    }
}

#[test]
fn find_exactly_and_hex_literals_fail() {
    let search = "let hits = find_exactly(rom, \"deadbeefcafe\", 1, \"x\");\n";
    assert_eq!(
        rom_signatures_in("rust/psiv-pack/src/rom.rs", search).len(),
        2
    );
    assert_eq!(
        rom_signatures_in(
            "rust/psiv-pack/src/m68k.rs",
            "ANCHOR = \"DE AD BE EF CA FE\"\n"
        )
        .len(),
        1
    );
}

/// Issue #888: a call is read from code, so the name in a comment or a
/// string is no call, and a source the lexer cannot read fails instead of
/// passing unread.
#[test]
fn find_exactly_named_in_a_comment_or_string_is_no_call() {
    let text =
        "// never find_exactly(rom, ..) here\nconst NOTE: &str = \"no find_exactly( calls\";\n";
    assert!(rom_signatures_in("rust/psiv-pack/src/rom.rs", text).is_empty());
    let open = "let hits = find_exactly(rom, \"open, 1);\n";
    let found = rom_signatures_in("rust/psiv-pack/src/rom.rs", open);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found
            .iter()
            .all(|(_, reason)| reason.starts_with("does not lex")),
        "{found:?}"
    );
}

/// Only a Rust source lexes as Rust: any other file under the guarded tree
/// uses the whole-text typed scanner, so quotes or `//` cannot hide a
/// `SIGNATURE` constant or `find_exactly(` call, and prose is never rejected
/// as Rust that does not lex.
#[test]
fn a_file_that_is_not_rust_is_not_lexed_as_rust() {
    let notes = "An \"open quote and a 'tick.\n";
    assert!(rom_signatures_in("rust/psiv-pack/src/notes.md", notes).is_empty());
    let found = rom_signatures_in(
        "rust/psiv-pack/src/notes.md",
        &format!("{notes}ANCHOR = \"DE AD BE EF CA FE\"\n"),
    );
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found
            .iter()
            .all(|(line, reason)| *line == 2 && reason.contains("hex literal")),
        "{found:?}"
    );
    let sneaky =
        "# it's an \"open quote\nROM_SIGNATURE = [0x4E, 0x75]\nhit = find_exactly(rom, sig)\n";
    let same_line_python = "\
log('two words', find_exactly(rom, sig))
print(n // 2, find_exactly(rom, sig))
x = {'k v': find_exactly(rom, sig)}
";
    for path in ["rust/psiv-pack/src/notes.md", "rust/psiv-pack/src/notes.py"] {
        let caught = rom_signatures_in(path, sneaky);
        assert_eq!(caught.len(), 2, "{path}: {caught:?}");
        assert!(
            caught
                .iter()
                .any(|(line, reason)| *line == 2 && reason.contains("SIGNATURE")),
            "{path}: {caught:?}"
        );
        assert!(
            caught
                .iter()
                .any(|(line, reason)| *line == 3 && reason.contains("find_exactly")),
            "{path}: {caught:?}"
        );
        let calls = rom_signatures_in(path, same_line_python);
        assert_eq!(calls.len(), 3, "{path}: {calls:?}");
        for expected_line in 1..=3 {
            assert!(
                calls
                    .iter()
                    .any(|(line, reason)| *line == expected_line && reason.contains("find_exactly")),
                "{path} line {expected_line}: {calls:?}"
            );
        }
    }
    for sig_line in [
        "FOO_SIGNATURE = b'\\xde\\xad'\n",
        "FOO_SIGNATURE: bytes = bytes.fromhex(\"deadbeef\")\n",
        "FOO_SIGNATURE = bytearray([1, 2])\n",
        "FOO_SIGNATURE = 'DE AD'\n",
        "const B_SIGNATURE: &[u8] = br#\"NuNq\"#;\n",
        "const B_SIGNATURE: &[u8] =\n    &[0x4E, 0x75];\n",
        "const B_SIGNATURE: [u8; 2] =\n    [0x4E, 0x75];\n",
        "const B_SIGNATURE /* c */ = [1];\n",
        "FOO_SIGNATURE =\n    [0x4E, 0x75]\n",
        "\x0cFOO_SIGNATURE = [0x4E, 0x75]\n",
        "const\nX_SIGNATURE: &[u8] = &[1];\n",
        "pub const\nX_SIGNATURE: &[u8] = &[0x4E, 0x75];\n",
        "pub(crate) const\n    X_SIGNATURE: &[u8] =\n    &[0x4E, 0x75];\n",
        "pub\nconst\n\nX_SIGNATURE: &[u8] = &[1];\n",
        "const\nX_SIGNATURE = [0x4E, 0x75];\n",
    ] {
        for path in ["rust/psiv-pack/src/notes.md", "rust/psiv-pack/src/notes.py"] {
            let caught = rom_signatures_in(path, sig_line);
            assert_eq!(caught.len(), 1, "{path} / {sig_line:?}: {caught:?}");
            assert!(
                caught
                    .iter()
                    .any(|(line, reason)| *line == 1 && reason.contains("SIGNATURE")),
                "{path} / {sig_line:?}: {caught:?}"
            );
        }
    }
    let clean = "\
my_find_exactly(rom, sig)
find_exactly_one(rom, sig)
SIGNATURE_PIN = [1, 2]
FOO_SIGNATURE = \"not hex\"
FOO_SIGNATURE == [1, 2]
";
    assert!(
        rom_signatures_in("rust/psiv-pack/src/notes.py", clean).is_empty(),
        "non-matching forms must stay clean"
    );
    assert!(!rom_signatures_in("rust/psiv-pack/src/rom.rs", notes).is_empty());
}

#[test]
fn digests_png_magic_and_short_opcodes_pass() {
    let pin = format!(
        "const SIGNATURE_PIN: (usize, &str) = (12, \"{}\");\n",
        "a".repeat(64)
    );
    assert!(rom_signatures_in("rust/psiv-pack/src/rom.rs", &pin).is_empty());
    assert!(
        rom_signatures_in(
            "rust/psiv-pack/src/png.rs",
            "const SIGNATURE: &[u8; 8] = b\"\\x89PNG\\r\\n\\x1a\\n\";\n"
        )
        .is_empty()
    );
    assert!(
        rom_signatures_in(
            "rust/psiv-pack/src/m68k.rs",
            "if rom[at:at + 4] == bytes.fromhex(\"70004e75\"):\n"
        )
        .is_empty()
    );
    assert!(
        rom_signatures_in(
            "rust/psiv-pack/src/decode/enigma.rs",
            "let bits = \"1000001010110100\";\n"
        )
        .is_empty()
    );
}

#[test]
fn the_tree_has_no_committed_rom_signatures() {
    let Some(root) = own_checkout() else { return };
    let files =
        psiv_check::repo_files::repo_files(&root, &[]).unwrap_or_else(|error| panic!("{error}"));
    let (problems, _) = run(
        &root,
        Some(&root.join("nonexistent-pack-for-static-check")),
        &files,
    )
    .unwrap_or_else(|error| panic!("{error}"));
    let signatures: Vec<&String> = problems
        .iter()
        .filter(|problem| problem.contains("#461"))
        .collect();
    assert!(signatures.is_empty(), "{signatures:?}");
}

#[test]
fn the_real_enemy_table_fails() {
    // The pack's own enemy table, written out, is caught.
    let pack = psiv_testkit::runtime_pack_dir();
    let Ok(text) = fs::read_to_string(pack.join("battle/enemies.json")) else {
        return;
    };
    let data: serde_json::Value =
        serde_json::from_str(&text).unwrap_or_else(|error| panic!("{error}"));
    let records: Vec<Enemy> = data["enemies"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|e| Enemy {
            id: e["id"].as_u64().unwrap_or_default() as usize,
            symbol: e["symbol"].as_str().unwrap_or_default().to_owned(),
            display_name: String::new(),
            hp: e["hp"].as_u64().unwrap_or_default() as usize,
            stats: STATS
                .iter()
                .map(|stat| e["stats"][stat].as_u64().unwrap_or_default() as usize)
                .collect(),
        })
        .collect();
    let scratch = Scratch::new("rom tables");
    fs::write(scratch.path.join("copy.json"), as_json(&records)).unwrap_or_default();
    let (problems, _) = run(&scratch.path, Some(&pack), &["copy.json".to_owned()])
        .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(problems.len(), 1, "{problems:?}");
}
