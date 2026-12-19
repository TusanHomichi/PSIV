#![cfg(unix)]
//! Hermetic synthetic integration tests for `psiv-native-verify ending <staff|credits>` (`#887`).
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
mod bevy_admission;
#[cfg(target_os = "linux")]
mod cancel_support;
mod cli_and_preflight;
mod oracle_host;
#[cfg(target_os = "linux")]
#[expect(dead_code, reason = "shared signal and psiv-gate lock test helpers")]
#[path = "../certification/signals/helpers.rs"]
mod signal_helpers;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use psiv_native_verify::certification::{
    BEVY_HOST_ENV, GATE_BINARY_ENV, HEAVY_LOCK_CLASS_ENV, HEAVY_LOCK_HELD_ENV,
    HEAVY_LOCK_SLOTS_ENV, ORACLE_HOST_ENV,
};
use psiv_native_verify::ending::{ENDING_PATCHES, Ending, Frame};
use psiv_native_verify::sha256;
use psiv_pack::png::encode_rgb;
use serde_json::{Value, json};

use crate::run_root_common::Checkout;

pub(crate) const BIN: &str = env!("CARGO_BIN_EXE_psiv-native-verify");

#[cfg(target_os = "linux")]
pub(crate) use signal_helpers::{sh_single_quote, write_executable};

pub(crate) fn solid_retail_png(rgb: [u8; 3]) -> Vec<u8> {
    let mut pixels = Vec::with_capacity(320 * 224 * 3);
    for _ in 0..(320 * 224) {
        pixels.extend_from_slice(&rgb);
    }
    encode_rgb(320, 224, &pixels).expect("encode solid 320x224 PNG")
}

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
pub(crate) fn sh_single_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn setup_fake_gate(dir: &Path, log_file: &Path, lock_file: &Path) -> PathBuf {
    let bin = dir.join("bin/fake-psiv-gate");
    write_executable(
        &bin,
        &format!(
            "#!/bin/sh\n\
             set -eu\n\
             printf '%s\\n' \"$*\" >> {log}\n\
             if [ \"$1\" != \"lock\" ]; then\n\
               echo \"unexpected subcommand: $1\" >&2\n\
               exit 2\n\
             fi\n\
             shift\n\
             if [ \"$#\" -eq 0 ]; then\n\
               printf '%s\\n' {lock}\n\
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
                 export PSIV_HEAVY_LOCK_HELD={lock}\n\
                 export PSIV_HEAVY_LOCK_CLASS=\"$cls\"\n\
                 export PSIV_HEAVY_LOCK_SLOTS=\"$req_slots\"\n\
                 exec \"$@\"\n\
                 ;;\n\
               *)\n\
                 echo \"unknown lock action: $1\" >&2\n\
                 exit 2\n\
                 ;;\n\
             esac\n",
            log = sh_single_quote(&log_file.to_string_lossy()),
            lock = sh_single_quote(&lock_file.to_string_lossy()),
        ),
    );
    bin
}

pub(crate) fn write_oracle_and_capture_fixtures(dir: &Path, pairs: &[SyntheticPair]) -> PathBuf {
    let fixtures = dir.join("fixtures");
    fs::create_dir_all(&fixtures).expect("create fixtures dir");
    for pair in pairs {
        fs::write(
            fixtures.join(format!("frame_{}.png", pair.frame)),
            &pair.png,
        )
        .expect("write oracle fixture PNG");
        fs::write(fixtures.join(format!("{}.png", pair.label)), &pair.png)
            .expect("write capture fixture PNG");
    }
    fixtures
}

pub(crate) fn setup_fake_oracle_copying(dir: &Path, fixtures: &Path) -> PathBuf {
    let bin = dir.join("bin/fake-oracle-copy");
    write_executable(
        &bin,
        &format!(
            "#!/bin/sh\n\
             set -eu\n\
             out_dir=''\n\
             frames=''\n\
             while [ \"$#\" -gt 0 ]; do\n\
               case \"$1\" in\n\
                 --dump-frames-dir) out_dir=\"$2\"; shift 2 ;;\n\
                 --dump-frames) frames=\"$2\"; shift 2 ;;\n\
                 *) shift ;;\n\
               esac\n\
             done\n\
             old_ifs=\"$IFS\"; IFS=','\n\
             for f in $frames; do\n\
               cp {fx}/frame_${{f}}.png \"$out_dir/frame_${{f}}.png\"\n\
             done\n\
             IFS=\"$old_ifs\"\n",
            fx = sh_single_quote(&fixtures.to_string_lossy()),
        ),
    );
    bin
}

pub(crate) fn lock_run_lines(gate_log: &Path) -> Vec<String> {
    fs::read_to_string(gate_log)
        .expect("read gate.log")
        .lines()
        .filter(|line| line.starts_with("lock run "))
        .map(str::to_owned)
        .collect()
}

// The shell fixtures launch coreutils, including in an isolated Nix build.
fn fixture_env() -> std::collections::BTreeMap<String, String> {
    std::collections::BTreeMap::from([("PATH".to_owned(), std::env::var("PATH").unwrap())])
}

/// Synthetic pair descriptor mirroring either staff or credits pairs with
/// deterministic solid-color PNGs so real `psiv_compare::compare` produces
/// exact `0.000000` on matches and positive finite RMSE on negative controls.
#[derive(Debug, Clone)]
pub(crate) struct SyntheticPair {
    pub label: &'static str,
    pub frame: u64,
    pub digest: String,
    pub png: Vec<u8>,
    pub word47: u64,
    pub stage: u64,
    pub text_counter: u64,
    pub fg_y: u64,
    pub bg_y: u64,
    pub column_scroll: bool,
    pub word0: u64,
    pub word18: u64,
    pub word30: u64,
    pub word50: u64,
}

impl Frame for SyntheticPair {
    fn label(&self) -> &str {
        self.label
    }
    fn frame(&self) -> u64 {
        self.frame
    }
    fn digest(&self) -> &str {
        &self.digest
    }
}

pub(crate) const STAFF_INPUTS: [&str; 5] = [
    "Phantasy Star IV (USA).md",
    "oracle/tapes/47_ending_staff.tape",
    "runtime-pack/dialogue/font.png",
    "runtime-pack/dialogue/trees.json",
    "oracle/core/genesis_plus_gx_libretro.so",
];

pub(crate) const CREDITS_INPUTS: [&str; 5] = [
    "Phantasy Star IV (USA).md",
    "oracle/tapes/48_ending_credits.tape",
    "runtime-pack/presentation/credits.json",
    "runtime-pack/dialogue/font.png",
    "oracle/core/genesis_plus_gx_libretro.so",
];

pub(crate) fn synthetic_staff_pairs() -> Vec<SyntheticPair> {
    let white = solid_retail_png([240, 240, 240]);
    let fall = solid_retail_png([140, 140, 140]);
    let dark = solid_retail_png([40, 40, 40]);
    let rise = solid_retail_png([180, 180, 180]);
    let rows = [
        ("before", 42503, 0xEEE, white.clone()),
        ("fall", 42525, 0x888, fall),
        ("dark", 42555, 0x222, dark),
        ("rise", 42945, 0xAAA, rise),
        ("after", 42963, 0xEEE, white.clone()),
        ("cleared", 42966, 0xEEE, white),
    ];
    rows.into_iter()
        .map(|(label, frame, word47, png)| SyntheticPair {
            label,
            frame,
            digest: sha256(&png),
            png,
            word47,
            stage: 0,
            text_counter: 0,
            fg_y: 0,
            bg_y: 0,
            column_scroll: false,
            word0: 0,
            word18: 0,
            word30: 0,
            word50: 0,
        })
        .collect()
}

pub(crate) fn synthetic_staff_phase(
    index: usize,
    row: &Value,
    pair: &SyntheticPair,
) -> Result<(), String> {
    let word = row["word47"]
        .as_u64()
        .or_else(|| row["word47"].as_f64().map(|f| f as u64));
    if word != Some(pair.word47) {
        return Err("staff observation has the wrong CRAM word".to_owned());
    }
    if row["visible"].as_bool() != Some(index < 5) {
        return Err("staff visibility does not match its phase".to_owned());
    }
    Ok(())
}

pub(crate) fn synthetic_staff_plan(pairs: &[SyntheticPair]) -> Ending<'_, SyntheticPair> {
    Ending {
        kind: "staff",
        count: "six",
        output_env: "PSIV_STAFF_OUTPUT",
        quit_after: 45_200,
        driver: "psiv-bevy-capture",
        tape: "oracle/tapes/47_ending_staff.tape",
        patches: ENDING_PATCHES,
        region: [24, 64, 256, 88],
        pairs,
        control_label: "cleared",
        control_frame: 42525,
        control: "missing-transfer",
        control_key: "missing_transfer_control",
        inputs: &STAFF_INPUTS,
        phase: synthetic_staff_phase,
    }
}

pub(crate) fn synthetic_staff_captures(pairs: &[SyntheticPair]) -> Value {
    json!(
        pairs
            .iter()
            .enumerate()
            .map(|(i, p)| json!({
                "label": p.label,
                "tick": (i as f64) + 1.0,
                "word47": p.word47 as f64,
                "visible": i < 5,
                "viewport": [1280, 800],
            }))
            .collect::<Vec<_>>()
    )
}

pub(crate) fn synthetic_credits_pairs() -> Vec<SyntheticPair> {
    let specs = [
        (
            "stage1_entry",
            43275,
            1,
            0x0019,
            0x0000,
            0xFF39,
            false,
            0x0000,
            0x0000,
            0x0000,
            0x0EEE,
            0x08EE,
            [10, 20, 30],
        ),
        (
            "stage1_scroll",
            46000,
            1,
            0x0156,
            0x0000,
            0x0076,
            false,
            0x0000,
            0x0000,
            0x0000,
            0x0EEE,
            0x08EE,
            [20, 30, 40],
        ),
        (
            "stage2_column_scroll",
            51421,
            2,
            0x03BA,
            0x003A,
            0x02BD,
            true,
            0x0000,
            0x0000,
            0x0000,
            0x0EEE,
            0x08EE,
            [30, 40, 50],
        ),
        (
            "stage3_presented",
            53108,
            3,
            0x0480,
            0x0100,
            0x0320,
            true,
            0x0000,
            0x0000,
            0x0000,
            0x0000,
            0x08EE,
            [40, 50, 60],
        ),
        (
            "ramp_mid",
            53157,
            3,
            0x0480,
            0x0100,
            0x0320,
            true,
            0x0000,
            0x0ECC,
            0x0000,
            0x0000,
            0x08EE,
            [60, 70, 80],
        ),
        (
            "tone_baseline",
            53216,
            3,
            0x0480,
            0x0100,
            0x0320,
            true,
            0x0000,
            0x0EEE,
            0x0ECC,
            0x0000,
            0x08EE,
            [80, 90, 100],
        ),
        (
            "tone_rise",
            53230,
            3,
            0x0480,
            0x0100,
            0x0320,
            true,
            0x0888,
            0x0EEE,
            0x0EEE,
            0x0888,
            0x0EEE,
            [150, 160, 170],
        ),
        (
            "tone_white",
            53242,
            3,
            0x0480,
            0x0100,
            0x0320,
            true,
            0x0EEE,
            0x0EEE,
            0x0EEE,
            0x0EEE,
            0x0EEE,
            [240, 240, 240],
        ),
    ];
    specs
        .into_iter()
        .map(
            |(
                label,
                frame,
                stage,
                text_counter,
                fg_y,
                bg_y,
                column_scroll,
                word0,
                word18,
                word30,
                word47,
                word50,
                rgb,
            )| {
                let png = solid_retail_png(rgb);
                SyntheticPair {
                    label,
                    frame,
                    digest: sha256(&png),
                    png,
                    word47,
                    stage,
                    text_counter,
                    fg_y,
                    bg_y,
                    column_scroll,
                    word0,
                    word18,
                    word30,
                    word50,
                }
            },
        )
        .collect()
}

pub(crate) fn synthetic_credits_phase(
    _: usize,
    row: &Value,
    pair: &SyntheticPair,
) -> Result<(), String> {
    let num = |k: &str| {
        row[k]
            .as_u64()
            .or_else(|| row[k].as_f64().map(|f| f as u64))
    };
    if num("stage") != Some(pair.stage)
        || num("text_counter") != Some(pair.text_counter)
        || num("fg_y") != Some(pair.fg_y)
        || num("bg_y") != Some(pair.bg_y)
        || row["column_scroll"].as_bool() != Some(pair.column_scroll)
    {
        return Err(format!(
            "credits {} state does not match its phase",
            pair.label
        ));
    }
    if num("word0") != Some(pair.word0)
        || num("word18") != Some(pair.word18)
        || num("word30") != Some(pair.word30)
        || num("word47") != Some(pair.word47)
        || num("word50") != Some(pair.word50)
    {
        return Err(format!("credits {} has the wrong CRAM words", pair.label));
    }
    Ok(())
}

pub(crate) fn synthetic_credits_plan(pairs: &[SyntheticPair]) -> Ending<'_, SyntheticPair> {
    Ending {
        kind: "credits",
        count: "eight",
        output_env: "PSIV_CREDITS_OUTPUT",
        quit_after: 62_200,
        driver: "psiv-bevy-capture",
        tape: "oracle/tapes/48_ending_credits.tape",
        patches: ENDING_PATCHES,
        region: [0, 0, 320, 224],
        pairs,
        control_label: "tone_baseline",
        control_frame: 53230,
        control: "untoned-baseline",
        control_key: "untoned_baseline_control",
        inputs: &CREDITS_INPUTS,
        phase: synthetic_credits_phase,
    }
}

pub(crate) fn synthetic_credits_captures(pairs: &[SyntheticPair]) -> Value {
    json!(
        pairs
            .iter()
            .enumerate()
            .map(|(i, p)| json!({
                "label": p.label,
                "tick": (i as f64) + 1.0,
                "stage": p.stage as f64,
                "text_counter": p.text_counter as f64,
                "fg_y": p.fg_y as f64,
                "bg_y": p.bg_y as f64,
                "column_scroll": p.column_scroll,
                "word0": p.word0 as f64,
                "word18": p.word18 as f64,
                "word30": p.word30 as f64,
                "word47": p.word47 as f64,
                "word50": p.word50 as f64,
                "viewport": [1280, 800],
            }))
            .collect::<Vec<_>>()
    )
}

pub(crate) struct EndingFixture {
    pub checkout: Checkout,
    pub gate_bin: PathBuf,
    pub gate_log: PathBuf,
    pub lock_file: PathBuf,
    pub bevy_host: PathBuf,
}

impl EndingFixture {
    pub fn new(label: &str) -> Self {
        let checkout = Checkout::new(label);

        fs::write(
            checkout.source.join(".gitignore"),
            "rust/target/\nbevy/target/\nruntime-pack\nbuild/\n",
        )
        .expect("write .gitignore");

        checkout.git(&["config", "user.name", "Test User"]);
        checkout.git(&["config", "user.email", "test@example.invalid"]);
        checkout.git(&["add", ".gitignore", "bevy/Cargo.toml", "rust/Cargo.toml"]);
        checkout.git(&["commit", "-qm", "base"]);

        // Write synthetic placeholder files for the five inputs hashed into receipts.
        for rel in STAFF_INPUTS.iter().chain(CREDITS_INPUTS.iter()) {
            let path = checkout.source.join(rel);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).expect("create input parent");
            }
            fs::write(&path, format!("synthetic input: {rel}\n")).expect("write synthetic input");
        }

        let gate_log = checkout.dir.join("gate.log");
        let lock_file = checkout.dir.join("heavy.lock");
        #[cfg(target_os = "linux")]
        let gate_bin = replay::recording_gate(&checkout.dir, &gate_log, &lock_file);
        #[cfg(not(target_os = "linux"))]
        let gate_bin = setup_fake_gate(&checkout.dir, &gate_log, &lock_file);
        let bevy_host = checkout.dir.join("bin/fake-bevy-host");
        write_executable(&bevy_host, "#!/bin/sh\nexit 0\n");

        Self {
            checkout,
            gate_bin,
            gate_log,
            lock_file,
            bevy_host,
        }
    }

    /// Acquire a real isolated reservation in the test process for direct
    pub fn base_command(&self, scene: &str) -> Command {
        let mut cmd = Command::new(BIN);
        cmd.arg("ending")
            .arg(scene)
            .arg("--root")
            .arg(&self.checkout.source)
            .arg("--gate-bin")
            .arg(&self.gate_bin)
            .arg("--bevy-host")
            .arg(&self.bevy_host)
            .env("PSIV_HEAVY_LOCK", &self.lock_file)
            .env("HOME", &self.checkout.home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.checkout.home.join("gitconfig"))
            .env("GIT_CEILING_DIRECTORIES", &self.checkout.dir)
            .env_remove(BEVY_HOST_ENV)
            .env_remove(GATE_BINARY_ENV)
            .env_remove(HEAVY_LOCK_HELD_ENV)
            .env_remove(HEAVY_LOCK_CLASS_ENV)
            .env_remove(HEAVY_LOCK_SLOTS_ENV)
            .env_remove(ORACLE_HOST_ENV);
        cmd
    }

    pub fn run_ending(
        &self,
        scene: &str,
        receipt_name: &str,
        extra_args: &[&str],
    ) -> (Output, PathBuf) {
        let receipt = self.checkout.dir.join(receipt_name);
        let mut cmd = self.base_command(scene);
        cmd.arg("--no-build")
            .arg("--receipt-dir")
            .arg(&receipt)
            .args(extra_args);
        let output = cmd.output().expect("run psiv-native-verify ending");
        (output, receipt)
    }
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
