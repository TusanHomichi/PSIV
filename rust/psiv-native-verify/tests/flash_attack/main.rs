#![cfg(unix)]
//! Hermetic synthetic integration tests for `psiv-native-verify flash-attack` (`#887`).
//!
//! Zero live runs, zero ROM/pack inputs, zero real Bevy, zero network, zero
//! Python: every external tool is a tiny POSIX `/bin/sh` stub or pure-Rust
//! self-exec helper inside a per-test scratch directory.

#[cfg(target_os = "linux")]
#[expect(dead_code, reason = "shared Linux replay readiness and lock helpers")]
#[path = "../support/replay/mod.rs"]
mod replay;
#[expect(dead_code, reason = "shared hermetic checkout test fixture")]
#[path = "../support/checkout.rs"]
mod run_root_common;

mod bevy;
#[cfg(target_os = "linux")]
#[expect(dead_code, reason = "shared signal and psiv-gate lock test helpers")]
#[path = "../certification/signals/helpers.rs"]
mod signal_helpers;

use std::fs;
use std::path::{Path, PathBuf};

use psiv_native_verify::flash_attack::RECEIPTS_RELATIVE_PATH;
use serde_json::{Value, json};

use crate::run_root_common::Checkout;

pub(crate) const BIN: &str = env!("CARGO_BIN_EXE_psiv-native-verify");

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

pub(crate) struct FlashAttackFixture {
    pub checkout: Checkout,
    pub gate_bin: PathBuf,
    pub gate_log: PathBuf,
    pub lock_file: PathBuf,
}

impl FlashAttackFixture {
    pub fn new(label: &str) -> Self {
        let checkout = Checkout::new(label);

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
            "rust/target/\nbevy/target/\nruntime-pack\n",
        )
        .expect("write .gitignore");

        checkout.git(&["config", "user.name", "Test User"]);
        checkout.git(&["config", "user.email", "test@example.invalid"]);
        checkout.git(&[
            "add",
            ".gitignore",
            "bevy/Cargo.toml",
            "rust/Cargo.toml",
            RECEIPTS_RELATIVE_PATH,
        ]);
        checkout.git(&["commit", "-qm", "base"]);

        let gate_log = checkout.dir.join("gate.log");
        let lock_file = checkout.dir.join("heavy.lock");
        #[cfg(target_os = "linux")]
        let gate_bin = replay::recording_gate(&checkout.dir, &gate_log, &lock_file);
        #[cfg(not(target_os = "linux"))]
        let gate_bin = setup_fake_gate(&checkout.dir, &gate_log, &lock_file);

        Self {
            checkout,
            gate_bin,
            gate_log,
            lock_file,
        }
    }
}

pub(crate) fn read_receipt(receipt_dir: &Path) -> Value {
    let text = fs::read_to_string(receipt_dir.join("receipt.json")).expect("read receipt.json");
    serde_json::from_str(&text).expect("parse receipt.json")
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
