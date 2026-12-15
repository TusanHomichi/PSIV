#![cfg(target_os = "linux")]
//! Hermetic Linux zero-ROM CLI integration tests for
//! `psiv-native-verify tape --backend bevy` (`#887`).
//!
//! Exercises the real linked `psiv-gate` heavy-lock admission against an
//! isolated `PSIV_HEAVY_LOCK`, strict `--request` / `--out` and `PSIV_*`
//! environment isolation, quiet display-free execution without Godot or Xvfb,
//! retained Bevy replay artifacts and receipts, 0-frame save replay,
//! post-launch evidence negative controls, and preflight refusals.

#[expect(dead_code, reason = "shared hermetic run-root test fixture")]
#[path = "../run_root_common/mod.rs"]
mod run_root_common;

#[expect(dead_code, reason = "shared signal and psiv-gate lock test helpers")]
#[path = "../certification/signals/helpers.rs"]
mod signal_helpers;

mod controls;
mod fake_host;
mod graphics;
mod healthy;
mod integrity;
mod presentations;
mod refusals;
mod supervision;

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use psiv_native_verify::sha256;
use psiv_runtime::tape::{Tape, TapeStart};
use serde_json::{Value, json};

use crate::fake_host::{HostBehavior, HostInvocationRecord, write_fake_bevy_host};
use crate::run_root_common::Checkout;

pub(crate) use signal_helpers::{BIN, assert_lock_released, write_executable};

pub(crate) const TAPE_FRAMES: u64 = 12;
pub(crate) const FIRST_PAD: u8 = 0x80;
pub(crate) const LAST_PAD: u8 = 0x20;
pub(crate) const CP0_FRAME: u64 = 6;
pub(crate) const CP1_FRAME: u64 = 10;
pub(crate) const OBS0_FRAME: u64 = 6;
pub(crate) const OBS1_FRAME: u64 = 12;
pub(crate) const ENDPOINT_MAP: u16 = 0x13;
pub(crate) const ENDPOINT_CELL: [u16; 2] = [12, 34];
pub(crate) const HANDOFF_TICK: u64 = 120;

pub(crate) struct BevyTapeFixture {
    pub checkout: Checkout,
    pub lock_file: PathBuf,
    path_env: OsString,
    pub decoy_gate_marker: PathBuf,
    pub decoy_godot_marker: PathBuf,
    pub decoy_xvfb_marker: PathBuf,
    pub pack: PathBuf,
    pub tape: PathBuf,
    pub cp0_save: PathBuf,
    pub cp1_save: PathBuf,
    pub expect_save: PathBuf,
    pub written_save: PathBuf,
    pub checkpoints_file: PathBuf,
    pub observations_file: PathBuf,
}

impl BevyTapeFixture {
    pub fn new(label: &str) -> Self {
        let checkout = Checkout::new(label);
        fs::create_dir_all(checkout.source.join("rust")).expect("create rust dir");
        fs::write(checkout.source.join("rust/Cargo.toml"), "[workspace]\n")
            .expect("write synthetic Cargo.toml");
        checkout.git(&["config", "user.name", "Test User"]);
        checkout.git(&["config", "user.email", "test@example.invalid"]);
        checkout.git(&[
            "add",
            "godot/project.godot",
            "godot/psiv.gdextension",
            "rust/Cargo.toml",
        ]);
        checkout.git(&["commit", "-qm", "base"]);

        let lock_file = checkout.dir.join("heavy.lock");
        let decoys_dir = checkout.dir.join("decoys");
        let decoy_gate_marker = checkout.dir.join("decoy-gate-used");
        let decoy_godot_marker = checkout.dir.join("decoy-godot-used");
        let decoy_xvfb_marker = checkout.dir.join("decoy-xvfb-used");
        for (name, marker) in [
            ("psiv-gate", &decoy_gate_marker),
            ("godot", &decoy_godot_marker),
            ("xvfb-run", &decoy_xvfb_marker),
        ] {
            write_executable(
                &decoys_dir.join(name),
                &format!(
                    "#!/bin/sh\nprintf 'used\\n' > {}\nexit 99\n",
                    sh_single_quote(&marker.to_string_lossy()),
                ),
            );
        }

        let inherited_path = std::env::var_os("PATH").unwrap_or_default();
        let path_env = std::env::join_paths(
            std::iter::once(decoys_dir).chain(std::env::split_paths(&inherited_path)),
        )
        .expect("join decoy PATH");

        let pack = checkout.dir.join("pack");
        fs::create_dir_all(&pack).expect("create synthetic pack");
        fs::write(pack.join("manifest.json"), "{\"version\":1}\n").expect("write pack manifest");

        // 12-frame synthetic new-game tape with distinct non-zero first (0x80),
        // drop-target index 1 (0x08), and last (0x20) pad bytes.
        let tape_data = Tape {
            start: TapeStart::NewGame,
            pads: vec![
                FIRST_PAD, 0x08, 0x08, 0x08, 0x00, 0x00, 0x20, 0x00, 0x08, 0x00, 0x00, LAST_PAD,
            ],
        };
        assert_eq!(tape_data.pads.len() as u64, TAPE_FRAMES);
        let tape = checkout.dir.join("run.tape");
        fs::write(&tape, tape_data.render()).expect("write synthetic tape");

        let cp0_save = checkout.dir.join("cp0-walk.sram");
        fs::write(&cp0_save, b"synthetic-checkpoint-00-walk----").expect("write cp0 save");
        let cp1_save = checkout.dir.join("cp1-saved.sram");
        fs::write(&cp1_save, b"synthetic-checkpoint-01-saved---").expect("write cp1 save");
        let expect_save = checkout.dir.join("expect-final.sram");
        fs::write(&expect_save, b"synthetic-final-slot-snapshot---").expect("write expect save");
        let written_save = checkout.dir.join("expect-written.sram");
        fs::write(&written_save, b"synthetic-camp-written-slot-1---").expect("write written save");

        let checkpoints_file = checkout.dir.join("checkpoints.json");
        fs::write(
            &checkpoints_file,
            serde_json::to_string_pretty(&json!([
                {
                    "frame": CP0_FRAME,
                    "label": "00-walk",
                    "expect_save": cp0_save,
                },
                {
                    "frame": CP1_FRAME,
                    "label": "01-saved",
                    "expect_save": cp1_save,
                }
            ]))
            .expect("encode checkpoints.json"),
        )
        .expect("write checkpoints.json");

        let tape_sha = sha256(&fs::read(&tape).expect("read tape for hash"));
        let observations_file = checkout.dir.join("observations.json");
        fs::write(
            &observations_file,
            serde_json::to_string_pretty(&json!({
                "tape_sha256": tape_sha,
                "requests": [
                    {"frame": OBS0_FRAME, "label": "mid_field"},
                    {"frame": OBS1_FRAME, "label": "endpoint_state", "capture": false}
                ]
            }))
            .expect("encode observations.json"),
        )
        .expect("write observations.json");

        Self {
            checkout,
            lock_file,
            path_env,
            decoy_gate_marker,
            decoy_godot_marker,
            decoy_xvfb_marker,
            pack,
            tape,
            cp0_save,
            cp1_save,
            expect_save,
            written_save,
            checkpoints_file,
            observations_file,
        }
    }

    pub fn base_command(&self) -> Command {
        let mut cmd = Command::new(BIN);
        cmd.env_clear()
            .env("HOME", &self.checkout.home)
            .env("PATH", &self.path_env)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.checkout.home.join("gitconfig"))
            .env("GIT_CEILING_DIRECTORIES", &self.checkout.dir)
            .env("PSIV_HEAVY_LOCK", &self.lock_file)
            .env("PSIV_GODOT_SLOTS", "1")
            .args(["tape", "--backend", "bevy", "--root"])
            .arg(&self.checkout.source);
        cmd
    }

    pub fn write_host(&self, name: &str, behavior: &HostBehavior) -> (PathBuf, PathBuf) {
        write_fake_bevy_host(&self.checkout.dir, name, behavior)
    }

    pub fn run_bevy(
        &self,
        out_name: &str,
        host: &Path,
        extra_args: &[&str],
        extra_env: &[(&str, &str)],
    ) -> (Output, PathBuf) {
        let out = self.checkout.dir.join(out_name);
        let mut cmd = self.base_command();
        cmd.arg("--bevy-host")
            .arg(host)
            .arg("--pack")
            .arg(&self.pack)
            .arg("--tape")
            .arg(&self.tape)
            .arg("--out")
            .arg(&out)
            .arg("--timeout")
            .arg("60")
            .args(extra_args);
        for (key, value) in extra_env {
            cmd.env(key, value);
        }
        let output = cmd
            .output()
            .expect("run psiv-native-verify tape --backend bevy");
        (output, out)
    }

    pub fn assert_no_decoys_invoked(&self) {
        assert!(
            !self.decoy_gate_marker.exists(),
            "decoy psiv-gate on PATH was invoked instead of linked psiv-gate"
        );
        assert!(
            !self.decoy_godot_marker.exists(),
            "decoy godot on PATH was invoked during Bevy replay"
        );
        assert!(
            !self.decoy_xvfb_marker.exists(),
            "decoy xvfb-run on PATH was invoked during Bevy replay"
        );
    }
}

pub(crate) fn sh_single_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}

pub(crate) fn read_receipt(out: &Path) -> Value {
    let path = out.join("receipt.json");
    let text = fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("read receipt {}: {e}", path.display()));
    serde_json::from_str(&text)
        .unwrap_or_else(|e| panic!("parse receipt {}: {e}\n{text}", path.display()))
}

pub(crate) fn read_host_record(path: &Path) -> HostInvocationRecord {
    let text = fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("read host record {}: {e}", path.display()));
    serde_json::from_str(&text)
        .unwrap_or_else(|e| panic!("parse host record {}: {e}\n{text}", path.display()))
}

#[track_caller]
pub(crate) fn assert_failed_evidence_receipt(output: &Output, out: &Path, case: &str) -> Value {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(1),
        "case={case}: expected exit 1\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    let receipt = read_receipt(out);
    assert_eq!(
        receipt["backend"],
        json!("bevy"),
        "case={case}: receipt={receipt}"
    );
    assert_eq!(
        receipt["pass"],
        json!(false),
        "case={case}: receipt={receipt}"
    );
    let errors = receipt["evidence_errors"]
        .as_array()
        .unwrap_or_else(|| panic!("case={case}: evidence_errors is not an array: {receipt}"));
    assert!(
        !errors.is_empty(),
        "case={case}: expected non-empty evidence_errors in failed receipt: {receipt}"
    );
    receipt
}

#[test]
fn fake_bevy_host_helper() {
    fake_host::run_if_requested();
}
