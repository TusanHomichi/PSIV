//! Hermetic Linux zero-ROM CLI integration tests for
//! `psiv-native-verify route --backend bevy --bevy-host PATH` (`#887`).
//!
//! Reuses [`RouteFixture`], the synthetic `psiv-campaign` stub, and the shared
//! fake Bevy host from `tests/bevy_tape/fake_host.rs` while proving execution
//! under a single real `psiv-gate` admission with no Godot, Xvfb, or GDExtension
//! library present.

#[path = "../bevy_tape/fake_host.rs"]
mod fake_host;

mod continue_probes;
mod continuous;
mod controls;

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use psiv_native_verify::sha256;
use psiv_runtime::tape::{Tape, TapeStart};
use serde_json::{Value, json};

use crate::replay::godot::sh_single_quote;
use crate::signal_helpers::assert_lock_released;
use crate::{BIN, RouteFixture, read_json, write_executable};

use fake_host::{HostBehavior, HostInvocationRecord, write_fake_bevy_host};

pub(super) const ROUTE_TOTAL_FRAMES: u64 = 22;
pub(super) const ROUTE_PREFIX_FRAMES: u64 = 15;
pub(super) const FIRST_PAD: u8 = 0x80;
pub(super) const PREFIX_LAST_PAD: u8 = 0x20;
pub(super) const FULL_LAST_PAD: u8 = 0x40;
pub(super) const HANDOFF_TICK: u64 = 120;

const GODOT_ONLY_FIELDS: &[&str] = &[
    "extension_sha256",
    "library_sha256",
    "mapped_library_matches_preflight",
    "mapped_extension",
    "rss",
    "rss_samples",
    "rss_probes",
    "exit_leaks",
    "godot_log",
    "run_root",
    "one_library",
];

/// Entry point invoked from the crate-root `#[test] fn fake_bevy_host_helper()`
/// whenever a generated `--bevy-host` wrapper re-execs this test binary.
pub(crate) fn run_fake_bevy_host_helper_if_requested() {
    fake_host::run_if_requested();
}

pub(super) struct BevyRouteHarness {
    pub fixture: RouteFixture,
    path_env: OsString,
    pub decoy_gate_marker: PathBuf,
    pub decoy_godot_marker: PathBuf,
    pub decoy_xvfb_marker: PathBuf,
}

impl BevyRouteHarness {
    pub fn new(label: &str) -> Self {
        let fixture = RouteFixture::new(label);

        // Remove the staged GDExtension library so every Bevy route test proves
        // zero dependency on `libpsiv_godot.so`.
        let target_dir = fixture.checkout.source.join("rust/target");
        if target_dir.exists() {
            fs::remove_dir_all(&target_dir).expect("remove synthetic rust/target");
        }
        assert!(
            !fixture.checkout.library.exists(),
            "Bevy route harness must have no GDExtension library on disk"
        );

        // Replace the neutral default tape with a non-neutral 22-frame tape
        // matching DEFAULT_CHAPTERS (10 + 5 + 7 = 22) so `--drop-pad-at 1`
        // targets a real non-neutral input byte and prefix/full pads are distinct.
        let mut pads = Vec::with_capacity(ROUTE_TOTAL_FRAMES as usize);
        pads.push(FIRST_PAD);
        pads.extend(std::iter::repeat_n(0x08u8, 9));
        pads.extend(std::iter::repeat_n(PREFIX_LAST_PAD, 5));
        pads.extend(std::iter::repeat_n(FULL_LAST_PAD, 7));
        assert_eq!(pads.len() as u64, ROUTE_TOTAL_FRAMES);
        let tape = Tape {
            start: TapeStart::NewGame,
            pads,
        };
        fs::write(fixture.run_dir.join("run.tape"), tape.render())
            .expect("write non-neutral synthetic run.tape");

        let decoys_dir = fixture.checkout.dir.join("decoys");
        let decoy_gate_marker = fixture.checkout.dir.join("decoy-gate-used");
        let decoy_godot_marker = fixture.checkout.dir.join("decoy-godot-used");
        let decoy_xvfb_marker = fixture.checkout.dir.join("decoy-xvfb-used");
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

        Self {
            fixture,
            path_env,
            decoy_gate_marker,
            decoy_godot_marker,
            decoy_xvfb_marker,
        }
    }

    pub fn write_host(&self, name: &str, behavior: &HostBehavior) -> (PathBuf, PathBuf) {
        write_fake_bevy_host(&self.fixture.checkout.dir, name, behavior)
    }

    pub fn base_command(&self, use_recording_gate: bool) -> Command {
        let mut cmd = Command::new(BIN);
        cmd.env_clear()
            .env("HOME", &self.fixture.checkout.home)
            .env("PATH", &self.path_env)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env(
                "GIT_CONFIG_GLOBAL",
                self.fixture.checkout.home.join("gitconfig"),
            )
            .env("GIT_CEILING_DIRECTORIES", &self.fixture.checkout.dir)
            .env("PSIV_HEAVY_LOCK", &self.fixture.lock_file)
            .env("PSIV_GODOT_SLOTS", "1")
            .env("FAKE_CAMPAIGN_LOG", &self.fixture.campaign_log)
            .args(["route", "--backend", "bevy", "--root"])
            .arg(&self.fixture.checkout.source);
        if use_recording_gate {
            cmd.arg("--gate-bin").arg(&self.fixture.gate_bin);
        }
        cmd
    }

    pub fn run_route(
        &self,
        out_name: &str,
        host: &Path,
        extra_args: &[&str],
        extra_env: &[(&str, &str)],
    ) -> (Output, PathBuf) {
        self.run_route_with_gate(true, out_name, host, extra_args, extra_env)
    }

    pub fn run_route_linked_gate(
        &self,
        out_name: &str,
        host: &Path,
        extra_args: &[&str],
        extra_env: &[(&str, &str)],
    ) -> (Output, PathBuf) {
        self.run_route_with_gate(false, out_name, host, extra_args, extra_env)
    }

    fn run_route_with_gate(
        &self,
        use_recording_gate: bool,
        out_name: &str,
        host: &Path,
        extra_args: &[&str],
        extra_env: &[(&str, &str)],
    ) -> (Output, PathBuf) {
        let out = self.fixture.checkout.dir.join(out_name);
        let mut cmd = self.base_command(use_recording_gate);
        cmd.arg("--bevy-host")
            .arg(host)
            .arg("--run-dir")
            .arg(&self.fixture.run_dir)
            .arg("--pack")
            .arg(&self.fixture.pack)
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
            .expect("run psiv-native-verify route --backend bevy");
        (output, out)
    }

    #[track_caller]
    pub fn assert_no_godot_or_xvfb_or_library(&self) {
        assert!(
            !self.decoy_godot_marker.exists(),
            "decoy godot on PATH was invoked during Bevy route"
        );
        assert!(
            !self.decoy_xvfb_marker.exists(),
            "decoy xvfb-run on PATH was invoked during Bevy route"
        );
        assert!(
            !self.fixture.xvfb_log.exists(),
            "fake xvfb-run was invoked during Bevy route"
        );
        assert!(
            !self.fixture.checkout.library.exists(),
            "GDExtension library must remain absent during Bevy route"
        );
    }

    #[track_caller]
    pub fn assert_gate_handoffs(&self, expected_runs: usize) {
        let gate_log = fs::read_to_string(&self.fixture.gate_log).expect("read gate log");
        let lock_run_lines: Vec<&str> = gate_log
            .lines()
            .filter(|line| line.starts_with("lock run "))
            .collect();
        assert_eq!(
            lock_run_lines.len(),
            expected_runs,
            "expected {expected_runs} outer gate handoff(s): {gate_log}"
        );
        for line in lock_run_lines {
            assert!(
                line.contains("lock run --class godot --slots 1 --"),
                "unexpected gate handoff line: {line}"
            );
        }
        assert_lock_released(&self.fixture.lock_file);
    }

    #[track_caller]
    pub fn assert_linked_gate_only(&self) {
        assert!(
            self.fixture.lock_file.exists(),
            "linked psiv-gate did not create isolated heavy lock"
        );
        assert_lock_released(&self.fixture.lock_file);
        assert!(
            !self.decoy_gate_marker.exists(),
            "decoy psiv-gate on PATH was invoked instead of linked psiv-gate"
        );
        assert!(
            !self.fixture.gate_log.exists(),
            "recording gate wrapper should not run when linked gate is used"
        );
    }
}

#[track_caller]
pub(super) fn assert_no_godot_only_fields(value: &Value, context: &str) {
    let obj = value
        .as_object()
        .unwrap_or_else(|| panic!("{context}: expected JSON object, got {value}"));
    for key in GODOT_ONLY_FIELDS {
        assert!(
            !obj.contains_key(*key),
            "{context}: unexpected Godot-only field {key:?} in {value}"
        );
    }
}

#[track_caller]
pub(super) fn assert_bevy_tape_receipt(
    receipt_path: &Path,
    expected_pass: bool,
    context: &str,
) -> Value {
    let receipt = read_json(receipt_path);
    assert_eq!(
        receipt["backend"],
        json!("bevy"),
        "{context}: receipt={receipt}"
    );
    assert_eq!(
        receipt["pass"],
        json!(expected_pass),
        "{context}: receipt={receipt}"
    );
    assert_no_godot_only_fields(&receipt, &format!("{context} tape receipt"));
    let errors = receipt["evidence_errors"]
        .as_array()
        .unwrap_or_else(|| panic!("{context}: evidence_errors is not an array: {receipt}"));
    if expected_pass {
        assert!(
            errors.is_empty(),
            "{context}: expected empty evidence_errors: {receipt}"
        );
    } else {
        assert!(
            !errors.is_empty(),
            "{context}: expected non-empty evidence_errors: {receipt}"
        );
    }
    receipt
}

pub(super) fn read_host_record(path: &Path) -> HostInvocationRecord {
    let text = fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("read host record {}: {e}", path.display()));
    serde_json::from_str(&text)
        .unwrap_or_else(|e| panic!("parse host record {}: {e}\n{text}", path.display()))
}

pub(super) fn read_host_invocation_log(path: &Path) -> Vec<HostInvocationRecord> {
    let text = fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("read host invocation log {}: {e}", path.display()));
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            serde_json::from_str::<HostInvocationRecord>(line)
                .unwrap_or_else(|e| panic!("parse host invocation line: {e}\n{line}"))
        })
        .collect()
}

pub(super) fn write_state_observations(
    dir: &Path,
    name: &str,
    tape: &Path,
    entries: &[(u64, &str, Option<bool>)],
) -> PathBuf {
    let tape_sha = sha256(&fs::read(tape).expect("read run.tape for observations manifest"));
    let requests: Vec<Value> = entries
        .iter()
        .map(|(frame, label, capture)| match capture {
            Some(flag) => json!({ "frame": frame, "label": label, "capture": flag }),
            None => json!({ "frame": frame, "label": label }),
        })
        .collect();
    let path = dir.join(name);
    fs::write(
        &path,
        serde_json::to_string_pretty(&json!({
            "tape_sha256": tape_sha,
            "requests": requests,
        }))
        .expect("encode production observations manifest"),
    )
    .expect("write observations manifest");
    path
}

#[track_caller]
pub(super) fn assert_strict_host_isolation(
    record: &HostInvocationRecord,
    expected_req: &Path,
    expected_out: &Path,
    expected_saves: &Path,
    expected_pack_manifest: &[u8],
) {
    assert_eq!(record.argv.len(), 4, "argv={:?}", record.argv);
    assert_eq!(record.argv[0], "--request");
    assert_eq!(record.argv[2], "--out");
    let invoked_req = Path::new(&record.argv[1]);
    let invoked_out = Path::new(&record.argv[3]);
    assert!(invoked_req.is_absolute(), "request path must be absolute");
    assert!(invoked_out.is_absolute(), "out path must be absolute");
    assert_eq!(
        fs::canonicalize(invoked_req).unwrap(),
        fs::canonicalize(expected_req).unwrap()
    );
    assert_eq!(
        fs::canonicalize(invoked_out).unwrap(),
        fs::canonicalize(expected_out).unwrap()
    );

    let psiv_keys: Vec<&str> = record.psiv_env.keys().map(String::as_str).collect();
    assert_eq!(
        psiv_keys,
        vec!["PSIV_RUNTIME_PACK", "PSIV_SAVE_DIR"],
        "unexpected PSIV_* keys leaked to Bevy host: {:?}",
        record.psiv_env
    );
    let pack_env = PathBuf::from(&record.psiv_env["PSIV_RUNTIME_PACK"]);
    let save_env = PathBuf::from(&record.psiv_env["PSIV_SAVE_DIR"]);
    assert!(pack_env.is_absolute());
    assert!(save_env.is_absolute());
    assert_eq!(
        fs::read(pack_env.join("manifest.json")).unwrap(),
        expected_pack_manifest
    );
    assert_eq!(
        fs::canonicalize(&save_env).unwrap(),
        fs::canonicalize(expected_saves).unwrap()
    );
    assert_eq!(record.display_env, None);
    assert_eq!(record.wayland_display_env, None);
    assert_eq!(record.out_dir_was_empty, Some(true));
    assert_eq!(record.save_dir_was_empty, Some(true));
    assert_eq!(record.out_dir_mode, Some(0o700));
    assert_eq!(record.save_dir_mode, Some(0o700));
}
