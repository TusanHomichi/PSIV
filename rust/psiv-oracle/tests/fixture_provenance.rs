//! A fixture names files, never directories.
//!
//! Ported from the retired Python oracle provenance suite, exercising the real
//! `psiv-oracle fixture` binary via `CARGO_BIN_EXE_psiv-oracle`.
#![forbid(unsafe_code)]

#[path = "fixture_support/mod.rs"]
mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use psiv_oracle::fixture::{portable_basename, provenance_lines};
use psiv_oracle::text_decode::{WINDOW_CHARSET, decode_name};
use psiv_testkit::scratch_dir;
use support::{
    CAPTURE_HEADER, FRAME_COUNT, HV, LogBuilder, SEED, TRACE_HEADER, cartridge_roll,
    forced_map_fields, ram_map_json, trace_row, write_csv,
};

fn read_lines(label: &str, lines: &[&str]) -> Vec<String> {
    let dir = scratch_dir(label);
    let path = dir.path().join("header.csv");
    fs::write(&path, format!("{}\n", lines.join("\n"))).unwrap();
    provenance_lines(&path).unwrap()
}

fn write_capture(dir: &Path) -> (PathBuf, PathBuf, PathBuf) {
    fs::create_dir_all(dir).unwrap();
    let mut b = LogBuilder::forced();
    b.frame(20, &[("enemy_count", "0")]);
    b.frame(
        21,
        &[
            ("enemy_count", "1"),
            ("e1_id", "81"),
            ("e1_hp", "1040"),
            ("e1_maxhp", "1040"),
        ],
    );
    b.frame(22, &[("turn_00", "6"), ("turn_01", "20")]);
    b.frame(
        23,
        &[
            ("battle_actor", "6"),
            ("hit_00", "00"),
            ("dmg_00", "57"),
            ("alys_hp", "683"),
            ("e1_hp", "1040"),
        ],
    );
    let fields = forced_map_fields();
    let header: Vec<String> = fields.iter().map(|f| f.name.clone()).collect();
    let log_path = dir.join("capture.csv");
    write_csv(&log_path, CAPTURE_HEADER, &header, &b.rows);

    let trace_path = dir.join("rolls.csv");
    let mut trace = String::new();
    trace.push_str("# PSIV rolls\n");
    trace.push_str(TRACE_HEADER);
    trace.push('\n');
    let cols = [
        "frame",
        "call_index_in_frame",
        "pc",
        "hv",
        "frame_count",
        "seed_before",
        "roll",
        "seed_after",
    ];
    for (frame, count) in [(20, 1), (21, 1), (22, 13), (23, 17)] {
        for index in 0..count {
            let hv = HV + frame as u32;
            let row = trace_row(
                frame,
                index,
                hv,
                FRAME_COUNT,
                SEED,
                cartridge_roll(hv, FRAME_COUNT, SEED),
            );
            let line: Vec<&str> = cols.iter().map(|c| row[*c].as_str()).collect();
            trace.push_str(&line.join(","));
            trace.push('\n');
        }
    }
    fs::write(&trace_path, trace).unwrap();

    let ram_map_path = dir.join("ram_map.json");
    fs::write(&ram_map_path, ram_map_json(&fields)).unwrap();
    (log_path, trace_path, ram_map_path)
}

fn extract_via_cli(out: &Path, tape: &str, capture: &(PathBuf, PathBuf, PathBuf)) -> Vec<u8> {
    let (log_path, trace_path, ram_map_path) = capture;
    let output = Command::new(env!("CARGO_BIN_EXE_psiv-oracle"))
        .args([
            "fixture",
            "--trace",
            trace_path.to_str().unwrap(),
            "--log",
            log_path.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            "--ram-map",
            ram_map_path.to_str().unwrap(),
            "--tape",
            tape,
            "--battle-first",
            "20",
            "--battle-last",
            "23",
            "--minified",
            "--core",
            "c",
            "--patch",
            "p",
        ])
        .output()
        .expect("spawn psiv-oracle fixture");
    assert!(
        output.status.success(),
        "psiv-oracle fixture failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    fs::read(out).unwrap()
}

#[test]
fn a_rom_path_with_spaces_is_cut_to_its_name() {
    assert_eq!(
        read_lines("psiv-prov-rom", &[CAPTURE_HEADER[1]]),
        vec!["# rom=Phantasy Star IV (USA).md size=3145728"]
    );
}

#[test]
fn the_tape_keeps_its_own_fields() {
    assert_eq!(
        read_lines("psiv-prov-tape", &[CAPTURE_HEADER[2]]),
        vec!["# tape=forced_5E_attack.tape steps=2412 frames=26612"]
    );
}

#[test]
fn the_roll_trace_is_cut_to_its_name() {
    assert_eq!(
        read_lines("psiv-prov-trace", &[CAPTURE_HEADER[3]]),
        vec!["# rng-trace=forced_5E_attack_rolls.csv"]
    );
}

#[test]
fn windows_and_posix_separators_produce_identical_basenames() {
    let lines = read_lines(
        "psiv-prov-win",
        &[
            "# rom=C:\\sweeps\\PSIV\\Phantasy Star IV (USA).md size=3145728",
            "# tape=C:\\sweeps\\lane-evidence\\forced_5E_attack.tape steps=2412 frames=26612",
            "# rng-trace=C:\\sweeps\\capture\\forced_5E_attack_rolls.csv",
        ],
    );
    assert_eq!(lines, read_lines("psiv-prov-posix", &CAPTURE_HEADER[1..]));
    assert_eq!(
        portable_basename(r"C:\a\b\forced_5E_attack.tape"),
        portable_basename("/a/b/forced_5E_attack.tape")
    );
}

#[test]
fn a_line_that_names_no_path_is_untouched() {
    assert_eq!(
        read_lines("psiv-prov-note", &[CAPTURE_HEADER[0], "# a note", "#  "]),
        vec![CAPTURE_HEADER[0], "# a note", "#  "]
    );
}

#[test]
fn a_header_the_host_already_wrote_path_free_reads_the_same() {
    let once = read_lines("psiv-prov-once", CAPTURE_HEADER);
    let dir = scratch_dir("psiv-prov-again");
    let path = dir.path().join("again.csv");
    fs::write(&path, format!("{}\n", once.join("\n"))).unwrap();
    assert_eq!(provenance_lines(&path).unwrap(), once);
}

#[test]
fn two_directories_and_two_tape_spellings_are_one_fixture() {
    let first = scratch_dir("psiv-sweep-a");
    let second = scratch_dir("psiv-sweep-b");
    let one = extract_via_cli(
        &first.path().join("fixture.json"),
        "/sweeps/one/forced_5E_attack.tape",
        &write_capture(first.path()),
    );
    let two = extract_via_cli(
        &second.path().join("fixture.json"),
        r"sweeps\two\forced_5E_attack.tape",
        &write_capture(second.path()),
    );
    assert_eq!(one, two, "the same capture is one fixture");

    let fixture: serde_json::Value = serde_json::from_slice(&one).unwrap();
    let provenance = &fixture["provenance"];
    assert_eq!(provenance["tape"], "forced_5E_attack.tape");
    assert_eq!(provenance["trace"], "rolls.csv");
    for key in ["log_header", "trace_header"] {
        for line in provenance[key].as_array().unwrap() {
            let text = line.as_str().unwrap();
            assert!(!text.contains("lane-evidence"), "{text}");
            assert!(!text.contains("/sweeps"), "{text}");
        }
    }
}

#[test]
fn cli_rejects_start_ram_sha256_without_start_ram_and_supports_event_battle() {
    let dir = scratch_dir("psiv-cli-flags");
    let capture = write_capture(dir.path());
    let (log_path, trace_path, ram_map_path) = &capture;
    let out_bad = dir.path().join("bad.json");
    let bad = Command::new(env!("CARGO_BIN_EXE_psiv-oracle"))
        .args([
            "fixture",
            "--trace",
            trace_path.to_str().unwrap(),
            "--log",
            log_path.to_str().unwrap(),
            "--out",
            out_bad.to_str().unwrap(),
            "--ram-map",
            ram_map_path.to_str().unwrap(),
            "--battle-first",
            "20",
            "--battle-last",
            "23",
            "--start-ram-sha256",
            "deadbeef",
        ])
        .output()
        .expect("spawn psiv-oracle fixture");
    assert!(!bad.status.success());
    assert!(
        String::from_utf8_lossy(&bad.stderr).contains("--start-ram-sha256 requires --start-ram")
    );

    let out_ok = dir.path().join("event.json");
    let ok = Command::new(env!("CARGO_BIN_EXE_psiv-oracle"))
        .args([
            "fixture",
            "--trace",
            trace_path.to_str().unwrap(),
            "--log",
            log_path.to_str().unwrap(),
            "--out",
            out_ok.to_str().unwrap(),
            "--ram-map",
            ram_map_path.to_str().unwrap(),
            "--battle-first",
            "20",
            "--battle-last",
            "23",
            "--event-battle",
            "6",
        ])
        .output()
        .expect("spawn psiv-oracle fixture");
    assert!(
        ok.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&ok.stderr)
    );
    let stdout = String::from_utf8_lossy(&ok.stdout);
    assert!(stdout.contains("wrote "), "{stdout}");
    assert!(stdout.contains("battle frames   [20, 23]"), "{stdout}");
    let doc: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&out_ok).unwrap()).unwrap();
    assert_eq!(doc["formation"]["event_battle_index"], 6);
}

#[test]
fn window_charset_and_decode_name_match_retail_table() {
    assert!(WINDOW_CHARSET.contains(&(0x00, ' ')));
    assert!(WINDOW_CHARSET.contains(&(0x56, '·')));
    assert_eq!(decode_name(&[0x03, 0x40, 0x39, 0x52]).unwrap(), "Chaz");
    assert!(decode_name(&[0xFF]).is_err());
}
