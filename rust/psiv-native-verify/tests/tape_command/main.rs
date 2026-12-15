#![cfg(target_os = "linux")]
//! Hermetic synthetic integration tests for `psiv-native-verify tape` (`#887`).
//!
//! Zero live runs, zero ROM/pack inputs, zero real Godot/Xvfb, zero network,
//! zero Python: every external tool is a tiny POSIX `/bin/sh` stub inside a
//! per-test scratch directory, and Linux `/proc/<pid>/maps` extension-mapping
//! verification is exercised for real by staging a copy of `/bin/sh` as the
//! synthetic `libpsiv_godot.so` and having the direct Rust fake-Godot helper
//! own a process executing that snapshotted binary while blocked on a pipe.

#[path = "../support/replay/mod.rs"]
mod replay;

#[expect(dead_code, reason = "shared hermetic run-root test fixture")]
#[path = "../run_root_common/mod.rs"]
mod run_root_common;

mod cli_and_lock;
mod controls;
mod evidence_controls;
mod fake_godot;
mod rss_and_supervision;
#[expect(dead_code, reason = "shared signal and psiv-gate lock test helpers")]
#[path = "../certification/signals/helpers.rs"]
mod signal_helpers;
mod signals;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use psiv_native_verify::native_rss;
use psiv_native_verify::run_root::sha256_file;
use serde_json::{Value, json};

use crate::fake_godot::setup_fake_godot;
use crate::replay::readiness::ReadyFifo;
use crate::replay::{LAUNCH_TIMEOUT, recording_gate, setup_fake_xvfb_run};
use crate::run_root_common::Checkout;
use crate::signal_helpers::{BIN, write_executable};

pub(crate) const EVERY: i64 = 2500;

pub(crate) struct TapeFixture {
    pub checkout: Checkout,
    pub library_sha256: String,
    pub gate_bin: PathBuf,
    pub gate_log: PathBuf,
    pub lock_file: PathBuf,
    pub godot_bin: PathBuf,
    pub xvfb_run_bin: PathBuf,
    pub xvfb_log: PathBuf,
    pub pack: PathBuf,
    pub tape: PathBuf,
    pub probe_save: PathBuf,
}

impl TapeFixture {
    fn start_from_save(&self, save: &Path) -> Vec<u8> {
        let initial = fs::read(&self.tape).unwrap();
        let hash = psiv_runtime::tape::fnv1a64(&fs::read(save).unwrap());
        let text = std::str::from_utf8(&initial)
            .unwrap()
            .replace("start new-game", &format!("start save {hash:016x}"));
        fs::write(&self.tape, text).unwrap();
        initial
    }

    pub fn new(label: &str) -> Self {
        let checkout = Checkout::new(label);
        replay::stage_extension(&checkout);
        let library_sha256 = sha256_file(&checkout.library).expect("hash synthetic extension");
        replay::commit_replay_files(&checkout, "base");

        let gate_log = checkout.dir.join("gate.log");
        let lock_file = checkout.dir.join("heavy.lock");
        let gate_bin = recording_gate(&checkout.dir, &gate_log, &lock_file);
        let godot_bin = setup_fake_godot(&checkout.dir);
        let xvfb_log = checkout.dir.join("xvfb.log");
        let xvfb_run_bin = setup_fake_xvfb_run(&checkout.dir, &xvfb_log);

        let pack = checkout.dir.join("pack");
        fs::create_dir_all(&pack).expect("create pack");
        fs::write(pack.join("manifest.json"), "{}\n").expect("write pack manifest");

        let tape = checkout.dir.join("run.tape");
        fs::write(
            &tape,
            b"psiv-tape 1\nstart new-game\nframes 100000\npads\n00 100000\n",
        )
        .expect("write tape");

        let probe_save = checkout.dir.join("academy.sram");
        fs::write(&probe_save, b"probe save").expect("write probe save");

        Self {
            checkout,
            library_sha256,
            gate_bin,
            gate_log,
            lock_file,
            godot_bin,
            xvfb_run_bin,
            xvfb_log,
            pack,
            tape,
            probe_save,
        }
    }

    /// The test itself is the supervisor for a direct worker invocation.
    pub fn hold(&self, class: &str) -> psiv_gate::reservation::Reservation {
        replay::hold(&self.lock_file, class)
    }

    pub fn base_command(&self) -> Command {
        let mut cmd = Command::new(BIN);
        cmd.arg("tape")
            .arg("--root")
            .arg(&self.checkout.source)
            .arg("--gate-bin")
            .arg(&self.gate_bin)
            .env("PSIV_GODOT", &self.godot_bin)
            .env("HOME", &self.checkout.home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.checkout.home.join("gitconfig"))
            .env("GIT_CEILING_DIRECTORIES", &self.checkout.dir)
            .env_remove("PSIV_HEAVY_LOCK_HELD")
            .env_remove("PSIV_HEAVY_LOCK_CLASS")
            .env_remove("PSIV_HEAVY_LOCK_SLOTS")
            .env_remove("PSIV_GATE_BINARY");
        cmd
    }

    pub fn run_tape(
        &self,
        out_name: &str,
        extra_args: &[&str],
        extra_env: &[(&str, String)],
    ) -> (Output, PathBuf) {
        let out = self.checkout.dir.join(out_name);
        let mut cmd = self.base_command();
        cmd.arg("--tape")
            .arg(&self.tape)
            .arg("--pack")
            .arg(&self.pack)
            .arg("--out")
            .arg(&out)
            .arg("--timeout")
            .arg("60")
            .args(extra_args);
        for (k, v) in extra_env {
            cmd.env(k, v);
        }
        let output = cmd.output().expect("run psiv-native-verify tape");
        (output, out)
    }
}

pub(crate) fn read_receipt(out: &Path) -> Value {
    let text = fs::read_to_string(out.join("receipt.json")).expect("read receipt.json");
    serde_json::from_str(&text).expect("parse receipt.json")
}

pub(crate) fn synthetic_samples(rows: &[(f64, f64, i64, i64)]) -> Value {
    let mut out = Vec::with_capacity(rows.len());
    for (index, &(rss, static_mb, objects, map_id)) in rows.iter().enumerate() {
        let i = (index + 1) as i64;
        out.push(json!({
            "frame": EVERY * i,
            "elapsed_ms": 1000 * i,
            "rss_kb": (rss * 1024.0) as i64,
            "static_kb": (static_mb * 1024.0) as i64,
            "rust_live_bytes": ((rss - static_mb) * 1024.0 * 1024.0) as i64,
            "objects": objects,
            "map": map_id,
            "activity": "field",
        }));
    }
    Value::Array(out)
}

pub(crate) fn synthetic_probe(static_mb: f64, objects: i64, extension_mb: f64) -> Value {
    let settle = native_rss::PROBE_SETTLE_FRAMES;
    let every = native_rss::PROBE_SAMPLE_EVERY;
    let count = native_rss::PROBE_SAMPLES;
    let caches = json!({
        "battle_command_tiles": {
            "entries": 0.0,
            "textures": 0.0,
            "nodes": 0.0,
            "other_objects": 0.0,
            "bytes": 0.0,
            "ceiling": 100.0,
        }
    });
    let samples: Vec<Value> = (0..count)
        .map(|i| {
            json!({
                "frame": settle + every * ((i + 1) as i64),
                "rss_kb": ((static_mb + extension_mb) * 1024.0) as i64,
                "rust_live_bytes": (extension_mb * 1024.0 * 1024.0) as i64,
                "static_kb": (static_mb * 1024.0) as i64,
                "objects": objects,
                "orphan_nodes": 0,
                "nodes": 30,
                "caches": caches,
                "activity": "field",
                "map": 19,
            })
        })
        .collect();
    json!({
        "settled": true,
        "frames_waited": settle + 2000,
        "objects_per_texture": 2,
        "orphan_monitor_alive": true,
        "samples": samples,
    })
}

pub(crate) fn synthetic_bracket(start_static: f64, end_static: f64) -> Value {
    json!({
        "start": synthetic_probe(start_static, 2800, 150.0),
        "end": synthetic_probe(end_static, 2800, 150.0),
    })
}

pub(crate) fn wait_for_pid_gone(pid: u32, limit: Duration) -> bool {
    let stat_path = PathBuf::from(format!("/proc/{pid}/stat"));
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        match fs::read_to_string(&stat_path) {
            Err(_) => return true,
            Ok(text) => {
                if let Some((_, after)) = text.split_once(") ")
                    && matches!(after.as_bytes().first(), Some(b'Z' | b'X'))
                {
                    return true;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

#[test]
fn fake_godot_helper() {
    fake_godot::run_fake_godot_helper_if_requested();
}

#[test]
fn psiv_gate_lock_helper() {
    signal_helpers::run_gate_lock_helper_if_requested();
}

#[test]
fn detached_orphan_helper() {
    signal_helpers::run_detached_orphan_helper_if_requested();
}
