//! Ported from the retired Python RNG trace test suite.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use psiv_oracle::checks::update_rng_seed;
use psiv_oracle::rng_trace::{check, check_with, roll_for, rotate_seed};
use psiv_testkit::{TempDir, scratch_dir};

const HEADER: &str = "frame,call_index_in_frame,pc,hv,frame_count,seed_before,roll,seed_after";
const COLUMNS: &[&str] = &[
    "frame",
    "call_index_in_frame",
    "pc",
    "hv",
    "frame_count",
    "seed_before",
    "roll",
    "seed_after",
];

fn repo_root() -> PathBuf {
    fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")).expect("workspace root")
}

/// `UpdateRNGSeed` (`ps4.asm:86070`) written independently.
fn cartridge_multiply(seed: u32) -> u32 {
    let mut d1 = if (seed & 0xFFFF) == 0 {
        0x2A6D_365B
    } else {
        seed
    };
    d1 = d1.wrapping_mul(41);
    let lo = d1 & 0xFFFF;
    let hi = (d1 >> 16) & 0xFFFF;
    ((lo.wrapping_add(hi) & 0xFFFF) << 16) | lo
}

/// `ror RNG_Seed.w` written independently.
fn ror_high(seed: u32) -> u32 {
    let hi = (seed >> 16) & 0xFFFF;
    let lo = seed & 0xFFFF;
    (((hi >> 1) | ((hi & 1) << 15)) << 16) | lo
}

/// `sub.w (RNG_Seed).w, d0` reads the high half at `$FFFFEF0C`.
fn cartridge_roll(hv: u16, frame_count: u16, seed: u32) -> u16 {
    hv.wrapping_add(frame_count)
        .wrapping_sub((seed >> 16) as u16)
}

/// Pre-fix low-half subtraction at `$FFFFEF0E`.
fn low_word_roll(hv: u16, frame_count: u16, seed: u32) -> u16 {
    hv.wrapping_add(frame_count).wrapping_sub(seed as u16)
}

struct LogEntry {
    frame: i64,
    seed: u32,
    main_frame_count: u16,
}

struct Fixture {
    dir: PathBuf,
    start: u16,
    rows: Vec<HashMap<String, String>>,
    log: Vec<LogEntry>,
}

impl Fixture {
    fn new(dir: &Path) -> Self {
        Self {
            dir: dir.to_path_buf(),
            start: 5000,
            rows: Vec::new(),
            log: Vec::new(),
        }
    }

    fn base_fixture(dir: &Path) -> Self {
        Self::new(dir)
            .frame(50, &[0x1000], 0xAABB_CCDD, false)
            .frame(51, &[0x1100, 0x1110, 0x1120], 0, true)
            .frame(52, &[0x1200, 0x1210], 0, false)
    }

    fn frame(mut self, number: i64, calls: &[u16], initial_seed: u32, stepped: bool) -> Self {
        let (opened, prev_count) = if let Some(last) = self.log.last() {
            (last.seed, last.main_frame_count)
        } else {
            self.log.push(LogEntry {
                frame: number - 1,
                seed: initial_seed,
                main_frame_count: self.start,
            });
            (initial_seed, self.start)
        };
        let mut seed = if stepped {
            cartridge_multiply(opened)
        } else {
            opened
        };
        let count = if stepped {
            prev_count.wrapping_add(1)
        } else {
            prev_count
        };
        for (index, &hv) in calls.iter().enumerate() {
            self.rows
                .push(build_row(number, index, hv, count, seed, "0423A2"));
            seed = ror_high(seed);
        }
        self.log.push(LogEntry {
            frame: number,
            seed,
            main_frame_count: count,
        });
        self
    }

    fn find_mut(&mut self, frame: i64, index: usize) -> &mut HashMap<String, String> {
        let fs = frame.to_string();
        let is = index.to_string();
        self.rows
            .iter_mut()
            .find(|e| e["frame"] == fs && e["call_index_in_frame"] == is)
            .unwrap_or_else(|| panic!("no row f{frame} call {index}"))
    }

    fn edit(mut self, frame: i64, index: usize, key: &str, value: &str) -> Self {
        self.find_mut(frame, index)
            .insert(key.to_owned(), value.to_owned());
        self
    }

    fn restart(mut self, frame: i64, index: usize, seed: u32) -> Self {
        let entry = self.find_mut(frame, index);
        let hv = u16::from_str_radix(&entry["hv"], 16).unwrap();
        let count = entry["frame_count"].parse::<u16>().unwrap();
        entry.insert("seed_before".to_owned(), format!("{seed:08X}"));
        entry.insert(
            "roll".to_owned(),
            format!("{:04X}", cartridge_roll(hv, count, seed)),
        );
        entry.insert("seed_after".to_owned(), format!("{:08X}", ror_high(seed)));
        self
    }

    fn count_of(&self, frame: i64) -> u16 {
        self.log
            .iter()
            .find(|e| e.frame == frame)
            .unwrap_or_else(|| panic!("the log has no frame {frame}"))
            .main_frame_count
    }

    fn set_count(mut self, frame: i64, count: u16) -> Self {
        let fs = frame.to_string();
        for entry in &mut self.rows {
            if entry["frame"] == fs {
                let hv = u16::from_str_radix(&entry["hv"], 16).unwrap();
                let seed = u32::from_str_radix(&entry["seed_before"], 16).unwrap();
                entry.insert("frame_count".to_owned(), count.to_string());
                entry.insert(
                    "roll".to_owned(),
                    format!("{:04X}", cartridge_roll(hv, count, seed)),
                );
            }
        }
        for entry in &mut self.log {
            if entry.frame == frame {
                entry.main_frame_count = count;
            }
        }
        self
    }

    fn low_word_rolls(mut self) -> Self {
        for entry in &mut self.rows {
            let hv = u16::from_str_radix(&entry["hv"], 16).unwrap();
            let count = entry["frame_count"].parse::<u16>().unwrap();
            let seed = u32::from_str_radix(&entry["seed_before"], 16).unwrap();
            entry.insert(
                "roll".to_owned(),
                format!("{:04X}", low_word_roll(hv, count, seed)),
            );
        }
        self
    }

    fn drop_log_frame(mut self, frame: i64) -> Self {
        self.log.retain(|e| e.frame != frame);
        self
    }

    fn write(&self, name: &str) -> (PathBuf, PathBuf) {
        let trace = self.dir.join(format!("{name}.csv"));
        let log = self.dir.join(format!("{name}-log.csv"));
        let mut trace_text = format!("# hand-built\n{HEADER}\n");
        for entry in &self.rows {
            let line: Vec<&str> = COLUMNS.iter().map(|c| entry[*c].as_str()).collect();
            trace_text.push_str(&line.join(","));
            trace_text.push('\n');
        }
        fs::write(&trace, trace_text).unwrap();

        let mut log_text = "# hand-built\nframe,mark,rng_seed,main_frame_count\n".to_owned();
        for entry in &self.log {
            log_text.push_str(&format!(
                "{},.,{:08X},{}\n",
                entry.frame, entry.seed, entry.main_frame_count
            ));
        }
        fs::write(&log, log_text).unwrap();
        (trace, log)
    }
}

fn build_row(
    frame: i64,
    index: usize,
    hv: u16,
    frame_count: u16,
    seed: u32,
    pc: &str,
) -> HashMap<String, String> {
    let mut m = HashMap::new();
    m.insert("frame".to_owned(), frame.to_string());
    m.insert("call_index_in_frame".to_owned(), index.to_string());
    m.insert("pc".to_owned(), pc.to_owned());
    m.insert("hv".to_owned(), format!("{hv:04X}"));
    m.insert("frame_count".to_owned(), frame_count.to_string());
    m.insert("seed_before".to_owned(), format!("{seed:08X}"));
    m.insert(
        "roll".to_owned(),
        format!("{:04X}", cartridge_roll(hv, frame_count, seed)),
    );
    m.insert("seed_after".to_owned(), format!("{:08X}", ror_high(seed)));
    m
}

fn run_check(fixture: &Fixture, name: &str) -> (i32, String) {
    let (trace, log) = fixture.write(name);
    let mut out = Vec::new();
    let status = check(&trace, &log, &mut out);
    (status, String::from_utf8(out).unwrap())
}

// --- TestArithmetic ---

#[test]
fn rotate_is_a_one_bit_right_rotation_of_the_high_word() {
    assert_eq!(rotate_seed(0xAABB_CCDD), 0xD55D_CCDD);
    assert_eq!(rotate_seed(0x0001_CCDD), 0x8000_CCDD);
    assert_eq!(rotate_seed(0x0000_CCDD), 0x0000_CCDD);
}

#[test]
fn rotating_sixteen_times_returns_the_seed() {
    let mut seed = 0x9E37_79B9;
    for _ in 0..16 {
        seed = rotate_seed(seed);
    }
    assert_eq!(seed, 0x9E37_79B9);
}

#[test]
fn roll_is_the_three_instructions_written_out() {
    assert_eq!(roll_for(0x293E, 23931, 0x6EA5_6A13), 0x1814);
    assert_eq!(roll_for(0x0000, 0, 0x0000_0000), 0x0000);
    assert_eq!(roll_for(0x0000, 0, 0x0001_0000), 0xFFFF);
}

#[test]
fn the_subtrahend_is_the_seeds_high_half_not_its_low_half() {
    assert_eq!(roll_for(0x1000, 0x0010, 0x0001_0000), 0x100F);
    assert_eq!(low_word_roll(0x1000, 0x0010, 0x0001_0000), 0x1010);
    assert_eq!(roll_for(0x1000, 0x0010, 0x0000_FFFF), 0x1010);
    assert_eq!(low_word_roll(0x1000, 0x0010, 0x0000_FFFF), 0x1011);
    assert_ne!(
        roll_for(0x1000, 0x0010, 0x0001_0000),
        low_word_roll(0x1000, 0x0010, 0x0001_0000)
    );
}

#[test]
fn the_traces_own_first_row_derives_to_the_cartridges_roll() {
    assert_eq!(roll_for(0x2292, 28815, 0x21E8_17F3), 0x7139);
    assert_eq!(low_word_roll(0x2292, 28815, 0x21E8_17F3), 0x7B2E);
}

#[test]
fn the_multiply_matches_checks() {
    for seed in [
        0x0000_0000,
        0x0001_0000,
        0x1234_5678,
        0x6EA5_6A13,
        0xFFFF_FFFF,
        0xDEAD_BEEF,
    ] {
        assert_eq!(
            cartridge_multiply(seed),
            update_rng_seed(seed),
            "seed {seed:08X}"
        );
    }
}

// --- TestCheckAccepts ---

#[test]
fn a_chain_across_frames_is_accepted() {
    let tmp = scratch_dir("psiv_rng_trace_chain");
    let fixture = Fixture::new(tmp.path())
        .frame(100, &[0x1234], 0xAABB_CCDD, false)
        .frame(101, &[0x2000, 0x2010], 0, true)
        .frame(102, &[0x3000], 0, false);
    let (status, out) = run_check(&fixture, "trace");
    assert_eq!(status, 0, "{out}");
    assert!(
        out.contains("3 frame(s) chain to the log's rng_seed"),
        "{out}"
    );
}

#[test]
fn a_multiplied_frame_and_a_kept_frame_both_pass() {
    let tmp = scratch_dir("psiv_rng_trace_both");
    let fixture = Fixture::new(tmp.path())
        .frame(10, &[0x0F00], 0x1122_3344, false)
        .frame(11, &[0x0F10], 0, true)
        .frame(12, &[0x0F20], 0, false)
        .frame(13, &[0x0F30], 0, true);
    let (status, out) = run_check(&fixture, "trace");
    assert_eq!(status, 0, "{out}");
    assert!(out.contains("4 frame(s) chain"), "{out}");
}

#[test]
fn frames_the_log_lacks_are_counted_and_skipped() {
    let tmp = scratch_dir("psiv_rng_trace_skip");
    let fixture = Fixture::new(tmp.path())
        .frame(20, &[0x0A00], 0x0102_0304, false)
        .frame(21, &[0x0A10], 0, true)
        .frame(22, &[0x0A20], 0, false)
        .drop_log_frame(22);
    let (status, out) = run_check(&fixture, "trace");
    assert_eq!(status, 0, "{out}");
    assert!(out.contains("1 frame(s) skipped"), "{out}");
}

#[test]
fn a_multiply_that_leaves_the_seed_alone_is_not_a_mismatch() {
    let tmp = scratch_dir("psiv_rng_trace_ambig");
    let fixture = Fixture::new(tmp.path()).frame(30, &[0x0B00], 0x1122_3344, false);
    let (trace, log) = fixture.write("trace");
    let mut out = Vec::new();
    let status = check_with(&trace, &log, &mut out, |seed| seed);
    let text = String::from_utf8(out).unwrap();
    assert_eq!(status, 0, "{text}");
    assert!(
        text.contains("where the frame's seed and its UpdateRNGSeed are the same"),
        "{text}"
    );
}

#[test]
fn the_pc_column_is_reported() {
    let tmp = scratch_dir("psiv_rng_trace_pc");
    let fixture = Fixture::new(tmp.path()).frame(40, &[0x0C00], 0x0BAD_CAFE, true);
    let (status, out) = run_check(&fixture, "trace");
    assert_eq!(status, 0, "{out}");
    assert!(out.contains("$0423A2"), "{out}");
}

// --- TestCheckRejects ---

#[test]
fn a_wrong_roll_is_rejected() {
    let tmp = scratch_dir("psiv_rng_trace_bad_roll");
    let fixture = Fixture::base_fixture(tmp.path());
    let (status, out) = run_check(&fixture, "trace");
    assert_eq!(status, 0, "{out}");
    let fixture = fixture.edit(51, 1, "roll", "0001");
    let (status, out) = run_check(&fixture, "trace-b");
    assert_eq!(status, 1);
    assert!(out.contains("f51 call 1: roll 0001 is not"), "{out}");
}

#[test]
fn a_seed_after_that_is_not_the_rotation_is_rejected() {
    let tmp = scratch_dir("psiv_rng_trace_bad_after");
    let fixture = Fixture::base_fixture(tmp.path()).edit(50, 0, "seed_after", "12345678");
    let (status, out) = run_check(&fixture, "trace");
    assert_eq!(status, 1);
    assert!(out.contains("is not ror16 of seed_before"), "{out}");
}

#[test]
fn a_broken_chain_between_calls_is_rejected() {
    let tmp = scratch_dir("psiv_rng_trace_broken_chain");
    let fixture = Fixture::base_fixture(tmp.path()).restart(51, 2, 0x0BAD_F00D);
    let (status, out) = run_check(&fixture, "trace");
    assert_eq!(status, 1);
    assert!(out.contains("the previous call left"), "{out}");
}

#[test]
fn a_frame_that_ends_on_the_wrong_seed_is_rejected() {
    let tmp = scratch_dir("psiv_rng_trace_bad_end");
    let mut fixture = Fixture::base_fixture(tmp.path());
    fixture.log.last_mut().unwrap().seed ^= 0x0001_0000;
    let (status, out) = run_check(&fixture, "trace");
    assert_eq!(status, 1);
    assert!(out.contains("the log's rng_seed for the frame is"), "{out}");
}

#[test]
fn a_call_that_starts_from_neither_seed_is_rejected() {
    let tmp = scratch_dir("psiv_rng_trace_bad_start");
    let fixture = Fixture::base_fixture(tmp.path()).restart(50, 0, 0x0F0F_0F0F);
    let (status, out) = run_check(&fixture, "trace");
    assert_eq!(status, 1);
    assert!(out.contains("neither the frame's seed"), "{out}");
}

#[test]
fn a_frame_count_the_log_does_not_have_is_rejected() {
    let tmp = scratch_dir("psiv_rng_trace_bad_count");
    let fixture = Fixture::base_fixture(tmp.path()).edit(52, 0, "frame_count", "999");
    let (status, out) = run_check(&fixture, "trace");
    assert_eq!(status, 1);
    assert!(out.contains("is not the log's Main_Frame_Count"), "{out}");
}

#[test]
fn a_multiplied_anchor_without_a_counter_step_is_rejected() {
    let tmp = scratch_dir("psiv_rng_trace_mult_no_step");
    let fixture = Fixture::base_fixture(tmp.path()).frame(53, &[0x1300, 0x1310], 0, true);
    let c52 = fixture.count_of(52);
    let fixture = fixture.set_count(53, c52);
    let (status, out) = run_check(&fixture, "trace");
    assert_eq!(status, 1);
    assert!(out.contains("but Main_Frame_Count did not step"), "{out}");
}

#[test]
fn a_kept_anchor_with_a_counter_step_is_rejected() {
    let tmp = scratch_dir("psiv_rng_trace_kept_step");
    let fixture = Fixture::base_fixture(tmp.path()).frame(53, &[0x1300], 0, false);
    let c52 = fixture.count_of(52);
    let fixture = fixture.set_count(53, c52 + 1);
    let (status, out) = run_check(&fixture, "trace");
    assert_eq!(status, 1);
    assert!(out.contains("but Main_Frame_Count stepped"), "{out}");
}

#[test]
fn rows_that_are_not_grouped_by_frame_are_rejected() {
    let tmp = scratch_dir("psiv_rng_trace_ungrouped");
    let mut fixture = Fixture::base_fixture(tmp.path());
    let first = fixture.rows[0].clone();
    fixture.rows.push(first);
    let (status, out) = run_check(&fixture, "trace");
    assert_eq!(status, 1);
    assert!(out.contains("not written together"), "{out}");
}

#[test]
fn call_numbering_that_skips_is_rejected() {
    let tmp = scratch_dir("psiv_rng_trace_bad_idx");
    let fixture = Fixture::base_fixture(tmp.path()).edit(51, 1, "call_index_in_frame", "7");
    let (status, out) = run_check(&fixture, "trace");
    assert_eq!(status, 1);
    assert!(out.contains("call 1 is numbered 7"), "{out}");
}

#[test]
fn a_low_word_roll_column_is_rejected() {
    let tmp = scratch_dir("psiv_rng_trace_low_all");
    let fixture = Fixture::base_fixture(tmp.path()).low_word_rolls();
    let (status, out) = run_check(&fixture, "trace");
    assert_eq!(status, 1);
    assert!(out.contains("f50 call 0: roll"), "{out}");
    assert!(out.contains("seed_high"), "{out}");
}

#[test]
fn the_low_word_column_is_rejected_at_the_row_that_uses_it() {
    let tmp = scratch_dir("psiv_rng_trace_low_one");
    let mut fixture = Fixture::base_fixture(tmp.path());
    let entry = fixture.find_mut(51, 1);
    let hv = u16::from_str_radix(&entry["hv"], 16).unwrap();
    let count = entry["frame_count"].parse::<u16>().unwrap();
    let seed = u32::from_str_radix(&entry["seed_before"], 16).unwrap();
    entry.insert(
        "roll".to_owned(),
        format!("{:04X}", low_word_roll(hv, count, seed)),
    );
    let (status, out) = run_check(&fixture, "trace");
    assert_eq!(status, 1);
    assert!(out.contains("f51 call 1: roll"), "{out}");
}

// --- TestCheckInput ---

#[test]
fn an_empty_trace_is_rejected() {
    let tmp = scratch_dir("psiv_rng_trace_empty");
    let trace = tmp.path().join("trace.csv");
    let log = tmp.path().join("log.csv");
    fs::write(&trace, "# nothing here\n").unwrap();
    fs::write(&log, "frame,rng_seed,main_frame_count\n").unwrap();
    assert_eq!(check(&trace, &log, &mut Vec::new()), 1);
}

#[test]
fn a_log_without_the_seed_column_is_rejected() {
    let tmp = scratch_dir("psiv_rng_trace_no_seed_col");
    let fixture = Fixture::base_fixture(tmp.path()).frame(60, &[0x1400], 0x0BAD_CAFE, true);
    let (trace, log) = fixture.write("trace");
    fs::write(&log, "frame,mark,main_frame_count\n60,.,5060\n").unwrap();
    let mut out = Vec::new();
    assert_eq!(check(&trace, &log, &mut out), 2);
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("--groups rng"), "{text}");
}

#[test]
fn a_trace_without_a_roll_column_is_rejected() {
    let tmp = scratch_dir("psiv_rng_trace_no_roll_col");
    let fixture = Fixture::base_fixture(tmp.path()).frame(70, &[0x1500], 0x0BAD_CAFE, true);
    let (trace, log) = fixture.write("trace");
    fs::write(
        &trace,
        "# hand-built\nframe,call_index_in_frame,pc,hv,frame_count,seed_before,seed_after\n\
         70,0,0423A2,1500,5001,0BADCAFE,055E6CAF\n",
    )
    .unwrap();
    let mut out = Vec::new();
    assert_eq!(check(&trace, &log, &mut out), 2);
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("no roll column"), "{text}");
}

// --- HostAgreement ---

const PROBE_SOURCE: &str = r#"
#include <stdio.h>
#include <string.h>

#include "oracle/host/provenance.h"
#include "oracle/host/rng_trace.h"

int main(int argc, char **argv)
{
    char line[256];
    int i;

    if (argc < 2)
        return 2;
    if (strcmp(argv[1], "roll") == 0) {
        while (fgets(line, sizeof line, stdin)) {
            unsigned long seed, hv, count;
            if (sscanf(line, "%lx %lx %lx", &seed, &hv, &count) != 3)
                return 2;
            printf("%04X\n", (unsigned)rng_trace_roll((uint32_t)seed,
                                                      (unsigned)hv,
                                                      (unsigned)count));
        }
        return 0;
    }
    if (strcmp(argv[1], "basename") == 0) {
        for (i = 2; i < argc; i++)
            printf("%s\n", path_basename(argv[i]));
        return 0;
    }
    return 2;
}
"#;

const PROBE_ROWS: &[(u32, u16, u16)] = &[
    (0x21E8_17F3, 0x2292, 28815),
    (0x10F4_17F3, 0x23F3, 28815),
    (0x0001_0000, 0x1000, 0x0010),
    (0x0000_FFFF, 0x1000, 0x0010),
    (0x6EA5_6A13, 0x293E, 23931),
    (0x0000_0000, 0x0000, 0x0000),
];

const PROBE_PATHS: &[(&str, &str)] = &[
    ("build/tape07_rolls.csv", "tape07_rolls.csv"),
    ("/tmp/somewhere/else/first-battle.csv", "first-battle.csv"),
    ("trace.csv", "trace.csv"),
    ("./nested/trace-final.csv", "trace-final.csv"),
    ("oracle/logs/tape07_rolls.csv", "tape07_rolls.csv"),
];

fn find_c_compiler() -> Option<&'static str> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    ["cc", "gcc", "clang"].into_iter().find(|cc| {
        Command::new(cc)
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    })
}

fn compile_probe(prefix: &str) -> Option<(TempDir, PathBuf)> {
    let compiler = find_c_compiler()?;
    let tmp = scratch_dir(prefix);
    let source = tmp.path().join("probe.c");
    fs::write(&source, PROBE_SOURCE).unwrap();
    let binary = tmp.path().join("probe");
    let root = repo_root();
    let out = Command::new(compiler)
        .args([
            "-O0",
            "-Wall",
            "-Wextra",
            "-I",
            root.to_str().unwrap(),
            "-o",
            binary.to_str().unwrap(),
            source.to_str().unwrap(),
        ])
        .current_dir(&root)
        .output()
        .expect("run C compiler");
    assert!(
        out.status.success(),
        "the oracle/host probe did not build:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    Some((tmp, binary))
}

fn run_probe(binary: &Path, args: &[&str], stdin_data: &str) -> Vec<String> {
    let mut child = Command::new(binary)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn probe");
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(stdin_data.as_bytes()).unwrap();
    }
    let output = child.wait_with_output().expect("wait probe");
    assert!(
        output.status.success(),
        "probe failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .split_whitespace()
        .map(str::to_owned)
        .collect()
}

#[test]
fn the_host_computes_the_cartridges_roll() {
    let Some((_tmp, binary)) = compile_probe("psiv_rng_probe_roll") else {
        eprintln!("skipping C probe test: requires Linux and cc/gcc/clang");
        return;
    };
    let mut stdin = String::new();
    for &(seed, hv, count) in PROBE_ROWS {
        stdin.push_str(&format!("{seed:x} {hv:x} {count:x}\n"));
    }
    let out = run_probe(&binary, &["roll"], &stdin);
    assert_eq!(out.len(), PROBE_ROWS.len());
    for (&(seed, hv, count), text) in PROBE_ROWS.iter().zip(&out) {
        let roll = u16::from_str_radix(text, 16).unwrap();
        assert_eq!(
            roll,
            roll_for(hv, count, seed),
            "host roll for seed {seed:08X} is {text}, expected {:04X}",
            roll_for(hv, count, seed)
        );
    }
}

#[test]
fn the_host_does_not_subtract_the_seeds_low_half() {
    let Some((_tmp, binary)) = compile_probe("psiv_rng_probe_neg") else {
        eprintln!("skipping C probe test: requires Linux and cc/gcc/clang");
        return;
    };
    let rows: Vec<_> = PROBE_ROWS
        .iter()
        .copied()
        .filter(|&(seed, _, _)| (seed >> 16) != (seed & 0xFFFF))
        .collect();
    assert!(!rows.is_empty());
    let mut stdin = String::new();
    for &(seed, hv, count) in &rows {
        stdin.push_str(&format!("{seed:x} {hv:x} {count:x}\n"));
    }
    let out = run_probe(&binary, &["roll"], &stdin);
    for (&(seed, hv, count), text) in rows.iter().zip(&out) {
        let got = u16::from_str_radix(text, 16).unwrap();
        assert_eq!(got, cartridge_roll(hv, count, seed));
        assert_ne!(got, low_word_roll(hv, count, seed));
    }
}

#[test]
fn the_hosts_basename_drops_every_directory() {
    let Some((_tmp, binary)) = compile_probe("psiv_rng_probe_base") else {
        eprintln!("skipping C probe test: requires Linux and cc/gcc/clang");
        return;
    };
    let mut args = vec!["basename"];
    for &(path, _) in PROBE_PATHS {
        args.push(path);
    }
    let out = run_probe(&binary, &args, "");
    let expected: Vec<&str> = PROBE_PATHS.iter().map(|&(_, name)| name).collect();
    assert_eq!(out, expected);
}

#[test]
fn the_host_names_the_rng_trace_by_basename_in_the_log() {
    let path = repo_root()
        .join("oracle")
        .join("host")
        .join("psiv_oracle.c");
    let source = fs::read_to_string(&path).expect("read psiv_oracle.c");
    let needle = "fprintf(out, \"# rng-trace=%s\\n\", path_basename(rng_trace_path));";
    assert!(
        source.contains(needle),
        "expected `{needle}` in oracle/host/psiv_oracle.c"
    );
}
