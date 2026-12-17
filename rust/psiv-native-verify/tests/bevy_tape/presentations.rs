//! Zero-ROM Linux CLI integration tests for
//! `psiv-native-verify alarm --backend bevy DIR`, ORDER, and
//! `psiv-native-verify zema --backend bevy DIR --pack PACK`.
//!
//! Each passing and bad-state test generates a genuine Bevy tape `--out`
//! directory (`request.json`, `receipt.json`, `native/native.json`, and
//! `native/observations/*.png`) through the real linked `psiv-native-verify
//! tape --backend bevy` verifier using [`BevyTapeFixture`] and [`HostBehavior`].
//! These synthetic tests verify comparator acceptance, receipt authentication,
//! and negative controls only; they make no claims of retail ROM/header
//! authenticity or whole-scene retail parity.

#[path = "../presentations/helpers.rs"]
mod presentation_helpers;

mod alarm;
mod cli;
mod order;
mod zema;

use std::fs;
use std::path::{Path, PathBuf};

use psiv_native_verify::sha256;
use psiv_runtime::tape::{Tape, TapeStart};
use serde_json::{Value, json};

use crate::fake_host::HostBehavior;
use crate::{BevyTapeFixture, FIRST_PAD, LAST_PAD, assert_lock_released, read_receipt};

pub(super) const RETAIL_W: u32 = 320;
pub(super) const RETAIL_H: u32 = 224;

/// Overwrite `fixture.tape` with a deterministic synthetic `NewGame` tape of
/// `frames` frames (at least 2) and return its lowercase hex SHA-256.
pub(super) fn expand_tape(fixture: &BevyTapeFixture, frames: usize) -> String {
    assert!(frames >= 2, "synthetic tape requires at least 2 frames");
    let mut pads = vec![0x00_u8; frames];
    pads[0] = FIRST_PAD;
    for (index, byte) in pads.iter_mut().enumerate().skip(1).take(frames - 2) {
        *byte = if index % 4 == 0 { 0x08 } else { 0x00 };
    }
    pads[frames - 1] = LAST_PAD;
    let tape = Tape {
        start: TapeStart::NewGame,
        pads,
    };
    fs::write(&fixture.tape, tape.render()).expect("write expanded synthetic tape");
    sha256(&fs::read(&fixture.tape).expect("read expanded synthetic tape"))
}

pub(super) fn write_observations_manifest(
    dir: &Path,
    name: &str,
    tape_sha: &str,
    requests: Value,
) -> PathBuf {
    let path = dir.join(name);
    let manifest = json!({
        "tape_sha256": tape_sha,
        "requests": requests,
    });
    fs::write(
        &path,
        serde_json::to_string_pretty(&manifest).expect("encode observations manifest"),
    )
    .expect("write observations manifest");
    path
}

pub(super) fn solid_rgb_bytes(width: u32, height: u32, color: [u8; 3]) -> Vec<u8> {
    let count = (width as usize) * (height as usize);
    let mut pixels = Vec::with_capacity(count * 3);
    for _ in 0..count {
        pixels.extend_from_slice(&color);
    }
    pixels
}

pub(super) fn run_passing_bevy_tape(
    fixture: &BevyTapeFixture,
    name: &str,
    behavior: &HostBehavior,
    obs_path: &Path,
) -> PathBuf {
    let (host, _) = fixture.write_host(name, behavior);
    let (output, out) = fixture.run_bevy(
        &format!("out-{name}"),
        &host,
        &["--observations", obs_path.to_str().unwrap()],
        &[],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(0),
        "tape replay {name} failed\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert_lock_released(&fixture.lock_file);
    fixture.assert_no_decoys_invoked();

    let receipt = read_receipt(&out);
    assert_eq!(receipt["backend"], json!("bevy"), "receipt={receipt}");
    assert_eq!(receipt["pass"], json!(true), "receipt={receipt}");
    assert_eq!(receipt["evidence_errors"], json!([]), "receipt={receipt}");
    out
}

pub(super) fn read_json(path: &Path) -> Value {
    let bytes = fs::read(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    serde_json::from_slice(&bytes).unwrap_or_else(|e| panic!("parse {}: {e}", path.display()))
}

fn crc32_ieee(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffff_u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

/// Insert a valid ancillary `tEXt` chunk right before `IEND` so the PNG
/// decodes to identical RGB24 pixels while having distinct file bytes.
pub(super) fn insert_text_chunk(png: &[u8], payload: &[u8]) -> Vec<u8> {
    const IEND_LEN: usize = 12;
    assert!(
        png.len() > IEND_LEN && &png[png.len() - 8..png.len() - 4] == b"IEND",
        "expected standard PNG ending in IEND"
    );
    let split = png.len() - IEND_LEN;
    let mut out = Vec::with_capacity(png.len() + IEND_LEN + payload.len());
    out.extend_from_slice(&png[..split]);
    let length = u32::try_from(payload.len()).expect("tEXt payload length");
    out.extend_from_slice(&length.to_be_bytes());
    out.extend_from_slice(b"tEXt");
    out.extend_from_slice(payload);
    let mut crc_input = Vec::with_capacity(4 + payload.len());
    crc_input.extend_from_slice(b"tEXt");
    crc_input.extend_from_slice(payload);
    out.extend_from_slice(&crc32_ieee(&crc_input).to_be_bytes());
    out.extend_from_slice(&png[split..]);
    out
}
