#![cfg(unix)]
//! Hermetic synthetic integration tests for `psiv-native-verify flash-attack` (`#887`).
//!
//! Zero live runs, zero ROM/pack inputs, zero real Godot, zero network, zero
//! Python: every external tool is a tiny POSIX `/bin/sh` stub or pure-Rust
//! self-exec helper inside a per-test scratch directory.

#[path = "../support/cargo_artifacts.rs"]
mod cargo_artifacts;
#[cfg(target_os = "linux")]
#[expect(dead_code, reason = "shared Linux replay readiness and lock helpers")]
#[path = "../support/replay/mod.rs"]
mod replay;
#[expect(dead_code, reason = "shared hermetic run-root test fixture")]
#[path = "../run_root_common/mod.rs"]
mod run_root_common;

mod bevy;
mod command_and_controls;
mod fake_godot;
#[cfg(target_os = "linux")]
#[expect(dead_code, reason = "shared signal and psiv-gate lock test helpers")]
#[path = "../certification/signals/helpers.rs"]
mod signal_helpers;
#[cfg(target_os = "linux")]
mod signals;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use psiv_native_verify::certification::{
    GATE_BINARY_ENV, HEAVY_LOCK_CLASS_ENV, HEAVY_LOCK_HELD_ENV, HEAVY_LOCK_SLOTS_ENV,
};
use psiv_native_verify::flash_attack::{DRIVER_RELATIVE_PATH, RECEIPTS_RELATIVE_PATH};
use psiv_native_verify::godot::VERSION_FILE;
use psiv_native_verify::run_root::sha256_file;
use serde_json::{Map, Value, json};

use crate::cargo_artifacts::REPORT;
use crate::fake_godot::setup_fake_godot;
use crate::run_root_common::Checkout;

pub(crate) const BIN: &str = env!("CARGO_BIN_EXE_psiv-native-verify");
pub(crate) const TEST_GODOT_VERSION: &str = "4.7.1";
pub(crate) const DRIVER_TEXT: &str = "# synthetic native_flash_attack.gd v1\n";

#[cfg(target_os = "linux")]
pub(crate) use signal_helpers::write_executable;

#[cfg(not(target_os = "linux"))]
pub(crate) fn write_executable(path: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create executable parent dir");
    }
    fs::write(path, body).expect("write executable script");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod +x");
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn setup_fake_gate(dir: &Path, log_file: &Path, lock_file: &Path) -> PathBuf {
    let bin = dir.join("bin/fake-psiv-gate");
    write_executable(
        &bin,
        &format!(
            "#!/bin/sh\n\
             set -eu\n\
             printf '%s\\n' \"$*\" >> '{log}'\n\
             if [ \"$1\" != \"lock\" ]; then\n\
               echo \"unexpected subcommand: $1\" >&2\n\
               exit 2\n\
             fi\n\
             shift\n\
             if [ \"$#\" -eq 0 ]; then\n\
               printf '%s\\n' '{lock}'\n\
               exit 0\n\
             fi\n\
             case \"$1\" in\n\
               slots)\n\
                 printf '3\\n'\n\
                 exit 0\n\
                 ;;\n\
               run)\n\
                 shift\n\
                 cls=''\n\
                 req_slots='1'\n\
                 while [ \"$#\" -gt 0 ]; do\n\
                   case \"$1\" in\n\
                     --class) cls=\"$2\"; shift 2 ;;\n\
                     --slots) req_slots=\"$2\"; shift 2 ;;\n\
                     --) shift; break ;;\n\
                     *) echo \"unexpected lock run flag: $1\" >&2; exit 2 ;;\n\
                   esac\n\
                 done\n\
                 export PSIV_HEAVY_LOCK_HELD='{lock}'\n\
                 export PSIV_HEAVY_LOCK_CLASS=\"$cls\"\n\
                 export PSIV_HEAVY_LOCK_SLOTS=\"$req_slots\"\n\
                 exec \"$@\"\n\
                 ;;\n\
               *)\n\
                 echo \"unknown lock action: $1\" >&2\n\
                 exit 2\n\
                 ;;\n\
             esac\n",
            log = log_file.display(),
            lock = lock_file.display(),
        ),
    );
    bin
}

pub(crate) fn setup_fake_cargo(dir: &Path, log_file: &Path, exit_code: i32) -> PathBuf {
    let bin = dir.join("bin/fake-cargo");
    let body = if exit_code == 0 {
        format!(
            "#!/bin/sh\n\
             set -eu\n\
             printf '%s\\n' \"$*\" >> '{log}'\n\
             mkdir -p rust/target/debug\n\
             ln -sf '{BIN}' rust/target/debug/psiv-native-verify\n\
             {REPORT}\n\
             exit 0\n",
            log = log_file.display(),
        )
    } else {
        format!(
            "#!/bin/sh\n\
             set -eu\n\
             printf '%s\\n' \"$*\" >> '{log}'\n\
             exit {exit_code}\n",
            log = log_file.display(),
        )
    };
    write_executable(&bin, &body);
    bin
}

pub(crate) struct FlashAttackFixture {
    pub checkout: Checkout,
    pub library_sha256: String,
    pub gate_bin: PathBuf,
    pub gate_log: PathBuf,
    pub lock_file: PathBuf,
    pub godot_bin: PathBuf,
    pub cargo_bin: PathBuf,
    pub cargo_log: PathBuf,
}

impl FlashAttackFixture {
    pub fn new(label: &str) -> Self {
        let checkout = Checkout::new(label);
        let library_sha256 = sha256_file(&checkout.library).expect("hash synthetic library");

        fs::write(
            checkout.source.join(VERSION_FILE),
            format!("{TEST_GODOT_VERSION}\n"),
        )
        .expect("write .godot-version");
        fs::create_dir_all(checkout.source.join("rust")).expect("create rust dir");
        fs::write(checkout.source.join("rust/Cargo.toml"), "[workspace]\n")
            .expect("write Cargo.toml");

        let driver = checkout.source.join(DRIVER_RELATIVE_PATH);
        fs::create_dir_all(driver.parent().expect("driver parent")).expect("create tools/native");
        fs::write(&driver, DRIVER_TEXT).expect("write native_flash_attack.gd");

        let receipts = checkout.source.join(RECEIPTS_RELATIVE_PATH);
        fs::create_dir_all(receipts.parent().expect("receipts parent"))
            .expect("create oracle/fixtures");
        let receipts_json = json!({
            "format_version": 1,
            "receipts": [
                {
                    "routine_offset": "0x010C7C",
                    "enemy_ids": [14, 15, 16]
                },
                {
                    "routine_offset": "0x00FCCA",
                    "enemy_ids": [56, 57, 58]
                }
            ]
        });
        fs::write(
            &receipts,
            format!(
                "{}\n",
                serde_json::to_string_pretty(&receipts_json).unwrap()
            ),
        )
        .expect("write synthetic battle_animation_remainder.json");

        fs::write(
            checkout.source.join(".gitignore"),
            "rust/target/\nruntime-pack\n",
        )
        .expect("write .gitignore");

        checkout.git(&["config", "user.name", "Test User"]);
        checkout.git(&["config", "user.email", "test@example.invalid"]);
        checkout.git(&[
            "add",
            ".gitignore",
            ".godot-version",
            "godot/project.godot",
            "godot/psiv.gdextension",
            "rust/Cargo.toml",
            DRIVER_RELATIVE_PATH,
            RECEIPTS_RELATIVE_PATH,
        ]);
        checkout.git(&["commit", "-qm", "base"]);

        let gate_log = checkout.dir.join("gate.log");
        let lock_file = checkout.dir.join("heavy.lock");
        #[cfg(target_os = "linux")]
        let gate_bin = replay::recording_gate(&checkout.dir, &gate_log, &lock_file);
        #[cfg(not(target_os = "linux"))]
        let gate_bin = setup_fake_gate(&checkout.dir, &gate_log, &lock_file);
        let godot_bin = setup_fake_godot(&checkout.dir);
        let cargo_log = checkout.dir.join("cargo.log");
        let cargo_bin = setup_fake_cargo(&checkout.dir, &cargo_log, 0);

        Self {
            checkout,
            library_sha256,
            gate_bin,
            gate_log,
            lock_file,
            godot_bin,
            cargo_bin,
            cargo_log,
        }
    }

    /// Acquire a real isolated reservation in the test process for direct
    /// admitted-worker or incompatible-holder tests.
    #[cfg(target_os = "linux")]
    pub fn hold(&self, class: &str) -> replay::FixtureReservation {
        replay::hold(&self.lock_file, class)
    }

    pub fn base_command(&self) -> Command {
        let mut cmd = Command::new(BIN);
        cmd.arg("flash-attack")
            .arg("--root")
            .arg(&self.checkout.source)
            .arg("--gate-bin")
            .arg(&self.gate_bin)
            .arg("--cargo-bin")
            .arg(&self.cargo_bin)
            .env("PSIV_GODOT", &self.godot_bin)
            .env("PSIV_HEAVY_LOCK", &self.lock_file)
            .env("HOME", &self.checkout.home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.checkout.home.join("gitconfig"))
            .env("GIT_CEILING_DIRECTORIES", &self.checkout.dir)
            .env_remove(HEAVY_LOCK_HELD_ENV)
            .env_remove(HEAVY_LOCK_CLASS_ENV)
            .env_remove(HEAVY_LOCK_SLOTS_ENV)
            .env_remove(GATE_BINARY_ENV);
        cmd
    }

    pub fn run_flash(
        &self,
        receipt_name: &str,
        extra_args: &[&str],
        extra_env: &[(&str, String)],
    ) -> (Output, PathBuf) {
        let receipt = self.checkout.dir.join(receipt_name);
        let mut cmd = self.base_command();
        cmd.arg("--no-build")
            .arg("--receipt-dir")
            .arg(&receipt)
            .args(extra_args);
        for (k, v) in extra_env {
            cmd.env(k, v);
        }
        let output = cmd.output().expect("run psiv-native-verify flash-attack");
        (output, receipt)
    }
}

pub(crate) fn read_receipt(receipt_dir: &Path) -> Value {
    let text = fs::read_to_string(receipt_dir.join("receipt.json")).expect("read receipt.json");
    serde_json::from_str(&text).expect("parse receipt.json")
}

pub(crate) fn assert_only_driver_psiv_env(env: &Map<String, Value>) {
    let psiv_keys: BTreeSet<&str> = env
        .keys()
        .map(String::as_str)
        .filter(|key| key.starts_with("PSIV_"))
        .collect();
    assert_eq!(
        psiv_keys,
        BTreeSet::from([
            "PSIV_DEBUG_BATTLE_FORMATION",
            "PSIV_DEBUG_BATTLE_WINDOW",
            "PSIV_DEBUG_ROUTE",
            "PSIV_FLASH_ATTACKS",
            "PSIV_FLASH_REPORT",
            "PSIV_RUNTIME_PACK",
            "PSIV_SAVE_DIR",
        ]),
        "inherited PSIV_* keys leaked into Godot env: {psiv_keys:?}"
    );
}

#[cfg(target_os = "linux")]
pub(crate) use replay::readiness::wait_for_file_ready as wait_for_file;

#[cfg(not(target_os = "linux"))]
pub(crate) fn wait_for_file(path: &Path, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        if path.is_file() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    path.is_file()
}

pub(crate) fn wait_for_pid_gone(pid: u32, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    #[cfg(target_os = "linux")]
    let stat_path = PathBuf::from(format!("/proc/{pid}/stat"));
    while Instant::now() < deadline {
        #[cfg(target_os = "linux")]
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
        #[cfg(not(target_os = "linux"))]
        {
            let Some(raw) = i32::try_from(pid)
                .ok()
                .and_then(rustix::process::Pid::from_raw)
            else {
                return true;
            };
            if matches!(
                rustix::process::test_kill_process(raw),
                Err(rustix::io::Errno::SRCH)
            ) {
                return true;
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
fn fake_bevy_helper() {
    bevy::run_fake_bevy_helper_if_requested();
}

#[cfg(target_os = "linux")]
#[test]
fn psiv_gate_lock_helper() {
    signal_helpers::run_gate_lock_helper_if_requested();
}

#[cfg(target_os = "linux")]
#[test]
fn detached_orphan_helper() {
    signal_helpers::run_detached_orphan_helper_if_requested();
}
