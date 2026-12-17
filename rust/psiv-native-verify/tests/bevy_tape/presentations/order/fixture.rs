//! Shared zero-ROM fixture helpers for Bevy BioPlant ORDER integration tests.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;

use psiv_compare::{HEIGHT, WIDTH};
use psiv_data::tape_replay::ObservationRequest;
use psiv_native_verify::order::{
    HEADER_BYTES, MENU_REGION_SPECS, ORACLE_RAM_PARTY_OFFSET, ORIGINAL_PARTY, PARTY_PAYLOAD_OFFSET,
    PARTY_SLOT_COUNT, SAVE_BYTES, WANTED_LEADER, WANTED_PARTY,
};
use psiv_native_verify::sha256;
use psiv_pack::png::encode_rgb;
use psiv_runtime::tape::{Tape, TapeStart, fnv1a64};
use serde_json::{Map, Value, json};

use crate::fake_host::HostBehavior;
use crate::{BevyTapeFixture, assert_lock_released, read_receipt};

use super::super::presentation_helpers::{run_cli, solid_rgb_png};
use super::super::{RETAIL_H, RETAIL_W, read_json};

pub(super) const BIOPLANT_MAP: u16 = 167;
const BIOPLANT_CELL: [u16; 2] = [68, 66];
const BIOPLANT_FLAG: u64 = 55;

const OBSERVATION_LABELS: [&str; 8] = [
    "CONTINUE-BioPlant-order",
    "order-open",
    "order-picked",
    "order-undone",
    "order-cancelled",
    "order-committed",
    "BioPlant-Gryz-leading",
    "Saved",
];

const MATCH_FRAMES: [(&str, &[u64], [u8; 3]); 4] = [
    ("order-open", &[1832, 1845], [20, 40, 60]),
    ("order-picked", &[1880], [50, 80, 110]),
    ("order-undone", &[1915], [80, 120, 160]),
    ("order-committed", &[1985], [110, 150, 190]),
];

pub(super) fn build_synthetic_sram(party: [u8; PARTY_SLOT_COUNT], slot: u16) -> Vec<u8> {
    build_synthetic_sram_seeded(party, slot, 13, 7)
}

pub(super) fn build_synthetic_sram_seeded(
    party: [u8; PARTY_SLOT_COUNT],
    slot: u16,
    mul: usize,
    add: usize,
) -> Vec<u8> {
    let mut sram = vec![0_u8; SAVE_BYTES];
    let payload_len = (SAVE_BYTES - HEADER_BYTES) / 2;
    let mut payload = vec![0_u8; payload_len];
    for (index, byte) in payload.iter_mut().enumerate() {
        *byte = ((index * mul + add) & 0xFF) as u8;
    }
    payload[PARTY_PAYLOAD_OFFSET..PARTY_PAYLOAD_OFFSET + PARTY_SLOT_COUNT].copy_from_slice(&party);
    for (index, &byte) in payload.iter().enumerate() {
        sram[HEADER_BYTES + 1 + 2 * index] = byte;
    }
    let checksum = (payload.iter().map(|&b| u32::from(b)).sum::<u32>() & 0xFFFF) as u16;
    let slot_bytes = slot.to_be_bytes();
    let sum_bytes = checksum.to_be_bytes();
    // Header lives on odd bytes 1..0x200.
    sram[1 + 2 * 0x12] = slot_bytes[0];
    sram[1 + 2 * 0x13] = slot_bytes[1];
    sram[1 + 2 * 0x14] = sum_bytes[0];
    sram[1 + 2 * 0x15] = sum_bytes[1];
    sram
}

pub(super) fn build_oracle_ram(party: [u8; PARTY_SLOT_COUNT]) -> Vec<u8> {
    let mut ram = vec![0_u8; 0x10000];
    ram[ORACLE_RAM_PARTY_OFFSET..ORACLE_RAM_PARTY_OFFSET + PARTY_SLOT_COUNT]
        .copy_from_slice(&party);
    ram
}

fn paint_retail_rect(pixels: &mut [u8], rect: [usize; 4], base: [u8; 3]) {
    for y in rect[1]..rect[3] {
        for x in rect[0]..rect[2] {
            let offset = (y * WIDTH + x) * 3;
            pixels[offset] = base[0].wrapping_add((x & 0x1F) as u8);
            pixels[offset + 1] = base[1].wrapping_add((y & 0x1F) as u8);
            pixels[offset + 2] = base[2];
        }
    }
}

pub(super) fn write_oracle_frames(dir: &Path) {
    fs::create_dir_all(dir).expect("create oracle-frames dir");
    let mismatch = solid_rgb_png(RETAIL_W, RETAIL_H, [9, 9, 9]);
    for (spec, (expected_label, chosen_frames, color)) in
        MENU_REGION_SPECS.iter().zip(MATCH_FRAMES.iter())
    {
        assert_eq!(spec.label, *expected_label);
        let mut oracle_retail = vec![0_u8; WIDTH * HEIGHT * 3];
        for px in oracle_retail.as_chunks_mut::<3>().0 {
            *px = [1, 2, 3];
        }
        paint_retail_rect(&mut oracle_retail, spec.rect, *color);
        let match_png =
            encode_rgb(RETAIL_W, RETAIL_H, &oracle_retail).expect("encode oracle match PNG");
        for frame in spec.frame_start..spec.frame_end_exclusive {
            let bytes = if chosen_frames.contains(&frame) {
                &match_png
            } else {
                &mismatch
            };
            fs::write(dir.join(format!("frame_{frame}.png")), bytes).expect("write oracle frame");
        }
    }
}

pub(super) fn menu_capture_pngs(
    requests: &[ObservationRequest],
    corrupt_pixel: Option<(&str, usize, usize)>,
) -> Vec<(usize, Vec<u8>, Option<String>)> {
    let capture_indices: BTreeMap<&str, usize> = requests
        .iter()
        .filter(|req| req.capture == Some(true))
        .enumerate()
        .map(|(idx, req)| (req.label.as_str(), idx))
        .collect();
    let mut out = Vec::with_capacity(MENU_REGION_SPECS.len());
    for (spec, (expected_label, _, color)) in MENU_REGION_SPECS.iter().zip(MATCH_FRAMES.iter()) {
        assert_eq!(spec.label, *expected_label);
        let capture_idx = *capture_indices
            .get(spec.label)
            .unwrap_or_else(|| panic!("prepared observations missing capture for {}", spec.label));
        // Native retail pixels differ outside `spec.rect` to prove bounded comparison.
        let mut native_retail = vec![0_u8; WIDTH * HEIGHT * 3];
        for px in native_retail.as_chunks_mut::<3>().0 {
            *px = [200, 100, 50];
        }
        paint_retail_rect(&mut native_retail, spec.rect, *color);
        if let Some((target, x, y)) = corrupt_pixel
            && target == spec.label
        {
            let offset = (y * WIDTH + x) * 3;
            native_retail[offset] ^= 0x01;
        }
        let rgb_sha = sha256(&native_retail);
        let png = encode_rgb(RETAIL_W, RETAIL_H, &native_retail).expect("encode 320x224 order PNG");
        out.push((capture_idx, png, Some(rgb_sha)));
    }
    out
}

fn object_map(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        other => panic!("expected JSON object, got {other}"),
    }
}

fn party_status_rows(order: [u8; 4]) -> Value {
    let rows: Vec<Value> = order
        .into_iter()
        .map(|id| {
            let hp = match id {
                1 => 120,
                0 => 110,
                2 => 90,
                4 => 140,
                other => panic!("unexpected party id {other}"),
            };
            json!({
                "id": u64::from(id),
                "hp": hp,
                "max_hp": hp,
                "status": 0,
            })
        })
        .collect();
    Value::Array(rows)
}

fn party_resource_rows(order: [u8; 4]) -> Value {
    let rows: Vec<Value> = order
        .into_iter()
        .map(|id| {
            let (level, tp) = match id {
                1 => (18, 40),
                0 => (17, 30),
                2 => (16, 55),
                4 => (15, 12),
                other => panic!("unexpected party id {other}"),
            };
            json!({
                "id": u64::from(id),
                "level": level,
                "tp": tp,
                "max_tp": tp,
                "techniques": [],
                "skills": [],
                "skill_uses": [],
                "max_skill_uses": [],
            })
        })
        .collect();
    Value::Array(rows)
}

fn base_state(committed: bool, camp: Value) -> Map<String, Value> {
    let order = if committed {
        [
            WANTED_PARTY[0],
            WANTED_PARTY[1],
            WANTED_PARTY[2],
            WANTED_PARTY[3],
        ]
    } else {
        [
            ORIGINAL_PARTY[0],
            ORIGINAL_PARTY[1],
            ORIGINAL_PARTY[2],
            ORIGINAL_PARTY[3],
        ]
    };
    let leader = if committed {
        WANTED_LEADER
    } else {
        u64::from(ORIGINAL_PARTY[0])
    };
    object_map(json!({
        "flags": [BIOPLANT_FLAG],
        "money": 4321,
        "inventory": [1, 2, 3],
        "leader_sheet": leader,
        "party_status": party_status_rows(order),
        "party_resources": party_resource_rows(order),
        "battle": Value::Null,
        "title": false,
        "dialogue": false,
        "transition": false,
        "stepping": false,
        "camp": camp,
    }))
}

fn camp_state(
    mode: &str,
    state_sel: u64,
    save_sel: u64,
    order_remaining: &[u64],
    order_chosen: &[u64],
    message: &str,
) -> Value {
    json!({
        "mode": mode,
        "root": 4,
        "state": state_sel,
        "save": save_sel,
        "order_cursor": 0,
        "order_remaining": order_remaining,
        "order_chosen": order_chosen,
        "message": message,
    })
}

pub(super) fn order_state_extras() -> BTreeMap<String, Map<String, Value>> {
    let mut extras = BTreeMap::new();
    extras.insert(
        "CONTINUE-BioPlant-order".to_owned(),
        base_state(false, Value::Null),
    );
    extras.insert(
        "order-open".to_owned(),
        base_state(false, camp_state("Order", 1, 0, &[1, 0, 2, 4], &[], "")),
    );
    extras.insert(
        "order-picked".to_owned(),
        base_state(false, camp_state("Order", 1, 0, &[1, 0, 2], &[4], "")),
    );
    extras.insert(
        "order-undone".to_owned(),
        base_state(false, camp_state("Order", 1, 0, &[1, 0, 2, 4], &[], "")),
    );
    extras.insert(
        "order-cancelled".to_owned(),
        base_state(false, camp_state("State", 1, 0, &[1, 0, 2, 4], &[], "")),
    );
    extras.insert(
        "order-committed".to_owned(),
        base_state(true, camp_state("OrderDone", 1, 0, &[], &[4, 1, 0, 2], "")),
    );
    extras.insert(
        "BioPlant-Gryz-leading".to_owned(),
        base_state(true, Value::Null),
    );
    extras.insert(
        "Saved".to_owned(),
        base_state(true, camp_state("SaveResult", 2, 0, &[], &[], "FILE SAVED")),
    );
    extras
}

fn parse_prepared_observations(path: &Path, tape_sha: &str) -> Vec<ObservationRequest> {
    let raw = read_json(path);
    match raw {
        Value::Array(_) => serde_json::from_value(raw).expect("decode prepared observation array"),
        Value::Object(mut obj) => {
            if let Some(pinned) = obj.get("tape_sha256") {
                assert_eq!(
                    pinned.as_str(),
                    Some(tape_sha),
                    "prepared observations.json tape_sha256 mismatch"
                );
            }
            let requests = obj
                .remove("requests")
                .expect("prepared observations.json missing requests");
            serde_json::from_value(requests).expect("decode prepared observation requests")
        }
        other => panic!("unexpected prepared observations.json shape: {other}"),
    }
}

pub(super) struct OrderBevyHarness {
    pub bevy: BevyTapeFixture,
    pub source_path: PathBuf,
    pub source: Vec<u8>,
    pub ordered: Vec<u8>,
    pub oracle_ram_path: PathBuf,
    pub oracle_ram: Vec<u8>,
    pub oracle_frames: PathBuf,
    pub tape_path: PathBuf,
    pub observations_path: PathBuf,
    pub requests: Vec<ObservationRequest>,
}

impl OrderBevyHarness {
    pub fn new(label: &str) -> Self {
        let bevy = BevyTapeFixture::new(label);
        let root = &bevy.checkout.dir;

        let source = build_synthetic_sram(ORIGINAL_PARTY, 0);
        let ordered = build_synthetic_sram(WANTED_PARTY, 0);
        let source_path = root.join("order-source.sram");
        fs::write(&source_path, &source).expect("write synthetic order source save");

        let oracle_ram = build_oracle_ram(WANTED_PARTY);
        let oracle_ram_path = root.join("order-oracle-ram.bin");
        fs::write(&oracle_ram_path, &oracle_ram).expect("write synthetic order oracle RAM");

        let oracle_frames = root.join("order-oracle-frames");
        write_oracle_frames(&oracle_frames);

        let prepare_dir = root.join("order-prepared");
        let prep = run_cli(&[
            "order",
            "--source",
            source_path.to_str().unwrap(),
            "--prepare",
            prepare_dir.to_str().unwrap(),
        ]);
        assert_eq!(
            prep.status.code(),
            Some(0),
            "order --prepare failed\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&prep.stdout),
            String::from_utf8_lossy(&prep.stderr),
        );

        let tape_path = prepare_dir.join("order.tape");
        let observations_path = prepare_dir.join("observations.json");
        assert!(tape_path.is_file(), "missing {}", tape_path.display());
        assert!(
            observations_path.is_file(),
            "missing {}",
            observations_path.display()
        );

        let tape_bytes = fs::read(&tape_path).expect("read prepared order.tape");
        let tape_sha = sha256(&tape_bytes);
        let tape_text = std::str::from_utf8(&tape_bytes).expect("UTF-8 order.tape");
        let tape = Tape::parse(tape_text).expect("parse prepared order.tape");
        assert_eq!(
            tape.start,
            TapeStart::Save {
                hash: fnv1a64(&source),
            },
            "prepared order.tape must bind source FNV-1a"
        );
        assert!(
            !tape.pads.is_empty(),
            "prepared order.tape must contain gameplay frames"
        );

        let requests = parse_prepared_observations(&observations_path, &tape_sha);
        let labels: Vec<&str> = requests.iter().map(|req| req.label.as_str()).collect();
        assert_eq!(
            labels, OBSERVATION_LABELS,
            "prepared observations labels mismatch"
        );
        for req in &requests {
            assert!(
                req.frame >= 1 && req.frame <= tape.pads.len() as u64,
                "prepared observation {} frame {} out of tape range {}",
                req.label,
                req.frame,
                tape.pads.len()
            );
            if req.label == "order-cancelled" {
                assert_ne!(
                    req.capture,
                    Some(true),
                    "order-cancelled must not request a screenshot capture"
                );
            } else {
                assert_eq!(
                    req.capture,
                    Some(true),
                    "observation {} must request a screenshot capture",
                    req.label
                );
            }
        }

        Self {
            bevy,
            source_path,
            source,
            ordered,
            oracle_ram_path,
            oracle_ram,
            oracle_frames,
            tape_path,
            observations_path,
            requests,
        }
    }

    pub fn default_behavior(&self) -> HostBehavior {
        HostBehavior {
            endpoint_map: BIOPLANT_MAP,
            endpoint_cell: BIOPLANT_CELL,
            endpoint_scene: false,
            snapshot_bytes: Some(self.ordered.clone()),
            write_live_slot: Some(self.ordered.clone()),
            camp_save_acks: Some([1, 0, 0]),
            observation_state_extras: order_state_extras(),
            replace_observation_pngs: menu_capture_pngs(&self.requests, None),
            ..HostBehavior::default()
        }
    }

    pub fn run_tape(&self, name: &str, behavior: &HostBehavior) -> (Output, PathBuf) {
        let (host, _) = self.bevy.write_host(name, behavior);
        let out = self.bevy.checkout.dir.join(format!("out-{name}"));
        let output = self
            .bevy
            .base_command()
            .arg("--bevy-host")
            .arg(&host)
            .arg("--pack")
            .arg(&self.bevy.pack)
            .arg("--tape")
            .arg(&self.tape_path)
            .arg("--from-save")
            .arg(&self.source_path)
            .arg("--observations")
            .arg(&self.observations_path)
            .arg("--out")
            .arg(&out)
            .arg("--timeout")
            .arg("60")
            .output()
            .expect("run psiv-native-verify tape --backend bevy");
        (output, out)
    }

    pub fn run_passing_tape(&self, name: &str, behavior: &HostBehavior) -> PathBuf {
        let (output, out) = self.run_tape(name, behavior);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            output.status.code(),
            Some(0),
            "order tape replay {name} failed\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
        assert_lock_released(&self.bevy.lock_file);
        self.bevy.assert_no_decoys_invoked();

        let receipt = read_receipt(&out);
        assert_eq!(receipt["backend"], json!("bevy"), "receipt={receipt}");
        assert_eq!(receipt["pass"], json!(true), "receipt={receipt}");
        assert_eq!(receipt["evidence_errors"], json!([]), "receipt={receipt}");
        out
    }

    fn run_order_verify_with(
        &self,
        source: &Path,
        replay: &Path,
        oracle_ram: &Path,
        oracle_frames: &Path,
        out: &Path,
    ) -> Output {
        run_cli(&[
            "order",
            "--backend",
            "bevy",
            "--source",
            source.to_str().unwrap(),
            "--replay",
            replay.to_str().unwrap(),
            "--oracle-ram",
            oracle_ram.to_str().unwrap(),
            "--oracle-frames",
            oracle_frames.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ])
    }

    pub fn run_order_verify(&self, replay: &Path, out: &Path) -> Output {
        self.run_order_verify_with(
            &self.source_path,
            replay,
            &self.oracle_ram_path,
            &self.oracle_frames,
            out,
        )
    }

    pub fn fresh_verdict_path(&self, name: &str) -> PathBuf {
        let path = self.bevy.checkout.dir.join(format!("verdict-{name}.json"));
        assert!(
            !path.exists(),
            "verdict path {} already exists before test case {name}",
            path.display()
        );
        path
    }

    #[track_caller]
    pub fn assert_order_rejected(&self, replay: &Path, case: &str) {
        let out = self.fresh_verdict_path(case);
        self.assert_order_rejected_with(
            &self.source_path,
            replay,
            &self.oracle_ram_path,
            &self.oracle_frames,
            &out,
            case,
        );
    }

    #[track_caller]
    pub fn assert_order_rejected_with(
        &self,
        source: &Path,
        replay: &Path,
        oracle_ram: &Path,
        oracle_frames: &Path,
        out: &Path,
        case: &str,
    ) {
        let output = self.run_order_verify_with(source, replay, oracle_ram, oracle_frames, out);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            output.status.code(),
            Some(1),
            "case={case}: expected exit 1\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
        assert!(
            !stderr.trim().is_empty(),
            "case={case}: expected diagnostic on stderr\nstdout:\n{stdout}"
        );
        assert!(
            !out.exists(),
            "case={case}: must not write verdict {} on verification failure",
            out.display()
        );
    }
}
