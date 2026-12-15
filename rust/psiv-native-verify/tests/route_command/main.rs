#![cfg(target_os = "linux")]
//! Hermetic Linux integration tests for `psiv-native-verify route` (`#887`).
//!
//! Zero Python, zero Cargo, zero ROM/pack inputs, zero real Godot/Xvfb, zero
//! network: every synthetic tool is a tiny POSIX `/bin/sh` stub backed by this
//! test binary, heavy-lock admission runs through the shared real `psiv-gate`
//! lock helper, and Linux `/proc/<pid>/maps` library verification runs a
//! pipe-backed process executing the staged `/bin/sh` copy at `libpsiv_godot.so`.

#[path = "../support/replay/mod.rs"]
mod replay;

#[expect(dead_code, reason = "shared hermetic run-root test fixture")]
#[path = "../run_root_common/mod.rs"]
mod run_root_common;

#[expect(dead_code, reason = "shared signal and psiv-gate lock test helpers")]
#[path = "../certification/signals/helpers.rs"]
mod signal_helpers;

mod bevy;
mod bevy_admission;
mod cli_and_replay;
mod continue_probes;
mod fake_tools;
mod signals;
mod unit_and_receipts;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use psiv_native_verify::route::fnv1a64;
use serde_json::{Value, json};

use crate::fake_tools::{setup_fake_campaign, setup_fake_godot};
use crate::replay::readiness::ReadyFifo;
use crate::replay::{LAUNCH_TIMEOUT, recording_gate, setup_fake_xvfb_run};
use crate::run_root_common::Checkout;
use crate::signal_helpers::{BIN, write_executable};

pub(crate) fn write_run(root: &Path, chapters: &[(&str, &[u8], u64)]) -> PathBuf {
    let run = root.join("run");
    let mut records = Vec::new();
    let mut total_frames = 0u64;
    for (index, (name, data, frames)) in chapters.iter().enumerate() {
        let dir = run.join(format!("{index:02}-{name}"));
        fs::create_dir_all(&dir).expect("create chapter dir");
        fs::write(dir.join("slot_1.sram"), data).expect("write chapter save");
        total_frames += *frames;
        records.push(json!({
            "index": index as u64,
            "id": name,
            "frames": frames,
            "battles": index as u64,
            "save_fnv": format!("{:016x}", fnv1a64(data)),
        }));
    }
    fs::write(
        run.join("run.tape"),
        format!("psiv-tape 1\nstart new-game\nframes {total_frames}\npads\n00 {total_frames}\n"),
    )
    .expect("write run.tape");
    fs::write(
        run.join("report.json"),
        serde_json::to_string(&json!({
            "result": "completed",
            "digest": "d",
            "chapters": records,
            "frames": total_frames,
        }))
        .unwrap(),
    )
    .expect("write report.json");
    run
}

pub(crate) const DEFAULT_CHAPTERS: &[(&str, &[u8], u64)] = &[
    ("academy", b"save-0", 10),
    ("holt", b"save-1", 5),
    ("rune-dorin", b"save-2", 7),
];

pub(crate) struct RouteFixture {
    pub checkout: Checkout,
    pub gate_bin: PathBuf,
    pub gate_log: PathBuf,
    pub lock_file: PathBuf,
    pub godot_bin: PathBuf,
    pub campaign_bin: PathBuf,
    pub campaign_log: PathBuf,
    pub xvfb_run_bin: PathBuf,
    pub xvfb_log: PathBuf,
    pub pack: PathBuf,
    pub run_dir: PathBuf,
}

impl RouteFixture {
    pub fn new(label: &str) -> Self {
        let checkout = Checkout::new(label);
        replay::stage_extension(&checkout);
        replay::commit_replay_files(&checkout, "add route fixture files");

        let gate_log = checkout.dir.join("gate.log");
        let lock_file = checkout.dir.join("heavy.lock");
        let gate_bin = recording_gate(&checkout.dir, &gate_log, &lock_file);
        let godot_bin = setup_fake_godot(&checkout.dir);
        let campaign_bin = setup_fake_campaign(&checkout.dir);
        let campaign_log = checkout.dir.join("campaign.log");
        let xvfb_log = checkout.dir.join("xvfb.log");
        let xvfb_run_bin = setup_fake_xvfb_run(&checkout.dir, &xvfb_log);

        let pack = checkout.dir.join("pack");
        fs::create_dir_all(&pack).expect("create pack");
        fs::write(pack.join("manifest.json"), "{\"pack\":\"synthetic\"}\n")
            .expect("write pack manifest");

        let run_dir = write_run(&checkout.dir, DEFAULT_CHAPTERS);

        Self {
            checkout,
            gate_bin,
            gate_log,
            lock_file,
            godot_bin,
            campaign_bin,
            campaign_log,
            xvfb_run_bin,
            xvfb_log,
            pack,
            run_dir,
        }
    }

    /// Acquire a real isolated reservation in the test process when exercising
    /// nested-holder or admitted-worker paths.
    pub fn hold(&self, class: &str) -> replay::FixtureReservation {
        replay::hold(&self.lock_file, class)
    }

    pub fn base_command(&self) -> Command {
        let mut cmd = Command::new(BIN);
        cmd.args([
            "route",
            "--root",
            self.checkout.source.to_str().unwrap(),
            "--gate-bin",
            self.gate_bin.to_str().unwrap(),
            "--xvfb-run-bin",
            self.xvfb_run_bin.to_str().unwrap(),
        ])
        .env("PSIV_GODOT", &self.godot_bin)
        .env("HOME", &self.checkout.home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", self.checkout.home.join("gitconfig"))
        .env("GIT_CEILING_DIRECTORIES", &self.checkout.dir)
        .env("FAKE_CAMPAIGN_LOG", &self.campaign_log)
        .env_remove("PSIV_HEAVY_LOCK_HELD")
        .env_remove("PSIV_HEAVY_LOCK_CLASS")
        .env_remove("PSIV_HEAVY_LOCK_SLOTS")
        .env_remove("PSIV_GATE_BINARY");
        cmd
    }

    pub fn run_route(
        &self,
        out_name: &str,
        extra_args: &[&str],
        extra_env: &[(&str, String)],
    ) -> (Output, PathBuf) {
        self.run_route_for(&self.run_dir, out_name, extra_args, extra_env)
    }

    pub fn run_route_for(
        &self,
        run_dir: &Path,
        out_name: &str,
        extra_args: &[&str],
        extra_env: &[(&str, String)],
    ) -> (Output, PathBuf) {
        let out = self.checkout.dir.join(out_name);
        let mut cmd = self.base_command();
        cmd.args([
            "--run-dir",
            run_dir.to_str().unwrap(),
            "--pack",
            self.pack.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            "--timeout",
            "60",
        ])
        .args(extra_args);
        for (k, v) in extra_env {
            cmd.env(k, v);
        }
        let output = cmd.output().expect("run psiv-native-verify route");
        (output, out)
    }
}

pub(crate) fn read_json(path: &Path) -> Value {
    let text =
        fs::read_to_string(path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
    serde_json::from_str(&text)
        .unwrap_or_else(|e| panic!("invalid JSON at {}: {e}", path.display()))
}

#[test]
fn fake_bevy_host_helper() {
    bevy::run_fake_bevy_host_helper_if_requested();
}

#[test]
fn fake_godot_helper() {
    fake_tools::run_fake_godot_helper_if_requested();
}

#[test]
fn fake_campaign_helper() {
    fake_tools::run_fake_campaign_helper_if_requested();
}

#[test]
fn psiv_gate_lock_helper() {
    signal_helpers::run_gate_lock_helper_if_requested();
}

#[test]
fn detached_orphan_helper() {
    signal_helpers::run_detached_orphan_helper_if_requested();
}
