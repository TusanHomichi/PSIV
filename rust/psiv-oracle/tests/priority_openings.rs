//! Ported from the retired Python priority-opening test suite.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use psiv_oracle::checks::{Row, update_rng_seed};
use psiv_oracle::host_binary::DEFAULT_ROM_NAME;
use psiv_oracle::priority_openings::{
    analyze, analyze_capture_with_rom, events, ordered, seed_schedule, sha, verify_rom,
    verify_windows,
};
use psiv_oracle::rng_trace::{roll_for, rotate_seed};
use psiv_testkit::scratch_dir;
use serde_json::json;
use sha2::{Digest, Sha256};

fn repo_root() -> PathBuf {
    fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")).expect("workspace root")
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn fixture(kind: &str) -> (Vec<Row>, Vec<Row>, Vec<Row>) {
    let mut trace: Vec<Row> = Vec::new();
    let mut emit = |frame: i64, pcs: &[u32]| {
        for &pc in pcs {
            let mut row = HashMap::new();
            row.insert("frame".to_owned(), frame.to_string());
            row.insert("pc".to_owned(), format!("{pc:06X}"));
            row.insert("cycles".to_owned(), (trace.len() * 10).to_string());
            trace.push(row);
        }
    };

    emit(100, &[0xB62A, 0x4239E, 0xB650]);
    if kind == "ambush" {
        emit(100, &[0xB662, 0xB662]);
    }
    emit(100, &[0xB670, 0x52D6, 0x530E]);

    let mut widths: HashMap<i64, u32> = HashMap::new();
    let mut timers: HashMap<i64, u32> = HashMap::new();
    let (end, high, lags): (i64, u32, Vec<i64>) = if kind == "preemptive" {
        emit(100, &[0x5316, 0x48F6, 0xFBE]);
        widths.insert(100, 2);
        for (i, frame) in (102..110i64).enumerate() {
            emit(frame, &[0x48F6, 0xFBE]);
            widths.insert(frame, 4 + 2 * i as u32);
        }
        emit(109, &[0x491E]);
        for (i, frame) in (110..155i64).enumerate() {
            emit(frame, &[0x4974]);
            timers.insert(frame, 35u32.wrapping_sub(i as u32) & 0xFFFF);
            if frame >= 146 {
                emit(frame, &[0x497A, 0x4996, 0xFF8]);
                widths.insert(frame, 16 - 2 * (frame - 146) as u32);
            }
        }
        emit(154, &[0x499C]);
        emit(155, &[0x5380]);
        for (w, frame) in [2u32, 4, 6, 8].into_iter().zip([155i64, 157, 158, 159]) {
            emit(frame, &[0x1228, 0xFBE]);
            widths.insert(frame, w);
        }
        emit(159, &[0x123C]);
        emit(160, &[0x1246]);
        emit(162, &[0x52D6, 0x1246]);
        (160, 0x58B4, vec![100, 101, 156])
    } else {
        emit(100, &[0x5326, 0x5350]);
        for (i, frame) in (102..111i64).enumerate() {
            emit(frame, &[0x52C2]);
            timers.insert(frame, 7u32.wrapping_sub(i as u32) & 0xFFFF);
        }
        emit(110, &[0x52CA]);
        emit(111, &[0x54CC, 0x550A, 0x554E]);
        let mut q = vec![0x4239Eu32; 9];
        q.push(0x56A8);
        q.extend(vec![0x4239Eu32; 4]);
        q.push(0x56D8);
        emit(111, &q);
        emit(120, &[0x52D6]);
        (111, 0x58B3, vec![100, 101])
    };

    let mut frames: Vec<Row> = Vec::new();
    let mut rolls: Vec<Row> = Vec::new();
    let mut seed: u32 = 0xABCD_9843;
    let mut count: u16 = 99;
    let mut width: u32 = 0;
    let mut timer: u32 = if kind == "preemptive" { 36 } else { 8 };

    for frame in 99..=end {
        if frame == 100 {
            seed = (high << 16) | (seed & 0xFFFF);
        }
        if !lags.contains(&frame) {
            count = count.wrapping_add(1);
            seed = update_rng_seed(seed);
        }
        let calls = trace
            .iter()
            .filter(|r| {
                r["frame"].parse::<i64>().unwrap() == frame
                    && u32::from_str_radix(&r["pc"], 16).unwrap() == 0x4239E
            })
            .count();
        for index in 0..calls {
            let after = rotate_seed(seed);
            let mut r = HashMap::new();
            r.insert("frame".to_owned(), frame.to_string());
            r.insert("call_index_in_frame".to_owned(), index.to_string());
            r.insert("pc".to_owned(), "0423A2".to_owned());
            r.insert("hv".to_owned(), "1234".to_owned());
            r.insert("frame_count".to_owned(), count.to_string());
            r.insert("seed_before".to_owned(), format!("{seed:08X}"));
            r.insert(
                "roll".to_owned(),
                format!("{:04X}", roll_for(0x1234, count, seed)),
            );
            r.insert("seed_after".to_owned(), format!("{after:08X}"));
            rolls.push(r);
            seed = after;
        }
        if let Some(&w) = widths.get(&frame) {
            width = w;
        }
        if let Some(&t) = timers.get(&frame) {
            timer = t;
        }
        let mut row = HashMap::new();
        row.insert("frame".to_owned(), frame.to_string());
        row.insert("rng_seed".to_owned(), format!("{seed:08X}"));
        row.insert("main_frame_count".to_owned(), count.to_string());
        row.insert(
            "battle_priority".to_owned(),
            if kind == "preemptive" {
                "01"
            } else if frame == end {
                "00"
            } else {
                "FF"
            }
            .to_owned(),
        );
        row.insert(
            "battle_routine".to_owned(),
            if kind == "ambush" && frame == end {
                "10"
            } else {
                "00"
            }
            .to_owned(),
        );
        row.insert("opening_continuation".to_owned(), "000E".to_owned());
        row.insert("party_fighter_routine".to_owned(), "0004".to_owned());
        row.insert("name_routine".to_owned(), "0005".to_owned());
        row.insert("enemy_6_reaction".to_owned(), "08".to_owned());
        row.insert("enemy_7_reaction".to_owned(), "08".to_owned());
        row.insert("opening_message_delay".to_owned(), "0024".to_owned());
        row.insert("opening_window_width".to_owned(), format!("{width:04X}"));
        row.insert("opening_message_timer".to_owned(), format!("{timer:04X}"));
        row.insert("opening_timer".to_owned(), format!("{timer:04X}"));
        for i in (0..18).step_by(2) {
            row.insert(format!("turn_{i:02}"), "0000".to_owned());
        }
        if frame == end && kind == "ambush" {
            row.insert("turn_00".to_owned(), "0006".to_owned());
            row.insert("turn_02".to_owned(), "0007".to_owned());
        }
        frames.push(row);
    }

    (frames, trace, rolls)
}

fn write_csv(path: &Path, rows: &[Row]) {
    let mut keys: Vec<String> = rows[0].keys().cloned().collect();
    keys.sort();
    let mut out = format!("{}\n", keys.join(","));
    for row in rows {
        let vals: Vec<&str> = keys.iter().map(|k| row[k].as_str()).collect();
        out.push_str(&vals.join(","));
        out.push('\n');
    }
    fs::write(path, out).unwrap();
}

#[test]
fn both_complete_paths_count_lag_and_seed_calls() {
    for (kind, counted, calls) in [("preemptive", 58i64, 0i64), ("ambush", 10, 13)] {
        let (frames, trace, rolls) = fixture(kind);
        let result = analyze(&frames, &trace, &rolls, kind).unwrap();
        assert_eq!(result["after_origin"]["counted"].as_i64(), Some(counted));
        assert_eq!(result["after_origin"]["hv_calls"].as_i64(), Some(calls));
        let lags: Vec<i64> = result["after_origin"]["lag_frames"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_i64().unwrap())
            .collect();
        assert!(lags.contains(&101), "{kind} lags: {lags:?}");
    }
}

#[test]
fn window_identity_rejects_mutation_and_truncation() {
    let data = b"synthetic instruction window";
    let digest = sha256_hex(&data[2..7]);
    let windows = [("example", 2usize, 5usize, digest.as_str())];
    verify_windows(data, &windows).unwrap();
    let mut mutated = data.to_vec();
    mutated[3] = b'?';
    assert!(verify_windows(&data[..4], &windows).is_err());
    assert!(verify_windows(&mutated, &windows).is_err());
    let err = verify_rom(data).unwrap_err();
    assert!(err.contains("verified US ROM"), "{err}");
}

#[test]
fn boundary_order_and_missing_endpoint_fail() {
    let (frames, trace, rolls) = fixture("preemptive");
    let missing_end: Vec<Row> = trace
        .iter()
        .filter(|r| r["pc"] != "001246")
        .cloned()
        .collect();
    let mut reversed = trace.clone();
    reversed.reverse();
    assert!(analyze(&frames, &missing_end, &rolls, "preemptive").is_err());
    assert!(analyze(&frames, &reversed, &rolls, "preemptive").is_err());
    let evs = events(&trace).unwrap();
    let err = ordered(&evs, &[0x499C, 0x491E]).unwrap_err();
    assert!(err.contains("misordered"), "{err}");
}

#[test]
fn incomplete_window_and_wrong_timer_fail() {
    for (field, frame) in [
        ("opening_window_width", "109"),
        ("opening_message_timer", "113"),
    ] {
        let (mut frames, trace, rolls) = fixture("preemptive");
        frames
            .iter_mut()
            .find(|r| r["frame"] == frame)
            .unwrap()
            .insert(field.to_owned(), "0000".to_owned());
        assert!(analyze(&frames, &trace, &rolls, "preemptive").is_err());
    }
}

#[test]
fn wrong_signed_path_and_party_in_enemy_queue_fail() {
    for field in [
        "battle_priority",
        "turn_00",
        "enemy_6_reaction",
        "party_fighter_routine",
    ] {
        let (mut frames, trace, rolls) = fixture("ambush");
        let frame = if field == "turn_00" { "111" } else { "100" };
        frames
            .iter_mut()
            .find(|r| r["frame"] == frame)
            .unwrap()
            .insert(field.to_owned(), "0001".to_owned());
        assert!(analyze(&frames, &trace, &rolls, "ambush").is_err());
    }
}

#[test]
fn missing_roll_or_wrong_queue_call_attribution_fails() {
    let (frames, trace, rolls) = fixture("ambush");
    let err = analyze(&frames, &trace, &rolls[..rolls.len() - 1], "ambush").unwrap_err();
    assert!(err.contains("coverage"), "{err}");
    let mut bad = trace;
    let idx = bad.iter().position(|r| r["pc"] == "0056A8").unwrap();
    bad.swap(idx - 1, idx);
    let err = analyze(&frames, &bad, &rolls, "ambush").unwrap_err();
    assert!(err.contains("nine agility"), "{err}");
}

#[test]
fn seed_move_during_lag_and_missing_frame_fail() {
    let (frames, trace, rolls) = fixture("preemptive");
    let evs = events(&trace).unwrap();
    let mut bad = frames.clone();
    bad.iter_mut()
        .find(|r| r["frame"] == "101")
        .unwrap()
        .insert("rng_seed".to_owned(), "00000000".to_owned());
    let err = seed_schedule(&bad, &rolls, &evs, 100, 160, 0x58B4).unwrap_err();
    assert!(err.contains("unexplained seed"), "{err}");
    let missing: Vec<Row> = frames.into_iter().filter(|r| r["frame"] != "101").collect();
    let err = seed_schedule(&missing, &rolls, &evs, 100, 160, 0x58B4).unwrap_err();
    assert!(err.contains("missing frame"), "{err}");
}

#[test]
fn count_jump_and_duplicate_samples_fail() {
    let (mut frames, trace, rolls) = fixture("ambush");
    frames
        .iter_mut()
        .find(|r| r["frame"] == "103")
        .unwrap()
        .insert("main_frame_count".to_owned(), "999".to_owned());
    let err = analyze(&frames, &trace, &rolls, "ambush").unwrap_err();
    assert!(err.contains("discontinuity"), "{err}");

    let (mut frames, trace, rolls) = fixture("ambush");
    let first = frames[0].clone();
    frames.push(first);
    let err = analyze(&frames, &trace, &rolls, "ambush").unwrap_err();
    assert!(err.contains("duplicate"), "{err}");
}

#[test]
fn local_us_windows_when_available() {
    let rom = repo_root().join(DEFAULT_ROM_NAME);
    if !rom.is_file() {
        eprintln!("skipping local_us_windows_when_available: local US ROM unavailable");
        return;
    }
    let bytes = fs::read(&rom).unwrap();
    verify_rom(&bytes).unwrap();
}

#[test]
fn retained_artifact_mutation_and_unrecognized_fixture_fail() {
    let tmp = scratch_dir("psiv_priority_retained");
    let directory = tmp.path();
    let (mut frames, mut trace, mut rolls) = fixture("ambush");
    for rows in [&mut frames, &mut trace, &mut rolls] {
        for row in rows.iter_mut() {
            let f = row["frame"].parse::<i64>().unwrap() + 24740;
            row.insert("frame".to_owned(), f.to_string());
        }
    }
    write_csv(&directory.join("frames.csv"), &frames);
    write_csv(&directory.join("pc.csv"), &trace);
    write_csv(&directory.join("rng.csv"), &rolls);
    for name in ["input.tape", "ram_map.tsv", "rom"] {
        fs::write(directory.join(name), "synthetic input").unwrap();
    }
    let mut output_sha256 = BTreeMap::new();
    for entry in fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            output_sha256.insert(name, sha(&path).unwrap());
        }
    }
    let rom_path = directory.join("rom");
    let mut receipt = json!({
        "exit_status": 0,
        "patches": ["24840:FFFFEF0C:58B3"],
        "input_sha256": {
            "rom": sha(&rom_path).unwrap(),
            "tape": sha(&directory.join("input.tape")).unwrap(),
            "ram_map": sha(&directory.join("ram_map.tsv")).unwrap(),
        },
        "output_sha256": output_sha256,
    });
    let receipt_path = directory.join("receipt.json");
    fs::write(&receipt_path, serde_json::to_string(&receipt).unwrap()).unwrap();

    let result = analyze_capture_with_rom(directory, "ambush", &rom_path).unwrap();
    assert_eq!(result["origin"].as_i64(), Some(24840));

    let mut csv_text = fs::read_to_string(directory.join("frames.csv")).unwrap();
    csv_text.push_str("changed\n");
    fs::write(directory.join("frames.csv"), csv_text).unwrap();
    let err = analyze_capture_with_rom(directory, "ambush", &rom_path).unwrap_err();
    assert!(err.contains("artifact changed"), "{err}");

    receipt["patches"]
        .as_array_mut()
        .unwrap()
        .push(json!("24840:FFFFEE45:FF"));
    fs::write(&receipt_path, serde_json::to_string(&receipt).unwrap()).unwrap();
    let err = analyze_capture_with_rom(directory, "ambush", &rom_path).unwrap_err();
    assert!(err.contains("fixture assumptions"), "{err}");
}
