//! Hermetic zero-ROM integration tests and negative controls for the headless
//! Bevy (`live_planes`, software Vulkan) Ending verifier (`staff` and
//! `credits`).
//!
//! Zero live runs, zero ROM/pack inputs, zero real Bevy, zero Godot, zero
//! Xvfb, zero network, zero Python: every external tool is a tiny POSIX
//! `/bin/sh` fixture inside a per-test scratch directory.

mod controls;
mod ownership;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use psiv_data::capture::{
    BEVY_BACKEND_NAME, BEVY_LIVE_PLANES_PATH, CaptureEntryReceipt, CaptureReceipt,
};
use psiv_native_verify::certification::{BevyAdapterReceipt, collect_git_provenance};
use psiv_native_verify::ending::{
    Ending, EndingError, EndingOutcome, EndingRunConfig, EndingScene, run_ending_with_plan,
};
use psiv_native_verify::run_root::sha256_file;
use psiv_native_verify::sha256;
use psiv_pack::png::encode_rgb;
use serde_json::{Value, json};

use crate::pipeline_and_controls::{setup_fake_oracle_copying, write_oracle_and_capture_fixtures};
use crate::{
    EndingFixture, SyntheticPair, fixture_env, sh_single_quote, synthetic_credits_captures,
    synthetic_credits_pairs, synthetic_credits_plan, synthetic_staff_captures,
    synthetic_staff_pairs, synthetic_staff_plan, write_executable,
};

pub(super) const RETAIL_W: usize = 320;
pub(super) const RETAIL_H: usize = 224;

pub(super) fn canonical_dir(path: &Path) -> PathBuf {
    fs::canonicalize(path).expect("canonicalize test directory")
}

pub(super) fn valid_adapter() -> BevyAdapterReceipt {
    BevyAdapterReceipt {
        name: "llvmpipe (LLVM 19.1.7, 256 bits)".to_owned(),
        backend: "Vulkan".to_owned(),
        device_type: "Cpu".to_owned(),
        driver: "llvmpipe".to_owned(),
        driver_info: "Mesa 25.0.0 (LLVM 19.1.7)".to_owned(),
    }
}

pub(super) fn rgb24_sha256(png: &[u8]) -> String {
    let rgb = psiv_compare::read_rgb(png).expect("decode synthetic PNG as RGB24");
    sha256(&rgb.pixels)
}

pub(super) fn flip_pixel_lsb(png: &[u8], x: usize, y: usize) -> (Vec<u8>, String) {
    let mut rgb = psiv_compare::read_rgb(png).expect("decode PNG for pixel flip");
    assert_eq!((rgb.width, rgb.height), (RETAIL_W, RETAIL_H));
    let offset = (y * rgb.width + x) * 3;
    rgb.pixels[offset] ^= 1;
    let encoded = encode_rgb(rgb.width as u32, rgb.height as u32, &rgb.pixels)
        .expect("re-encode 320x224 PNG");
    let digest = sha256(&rgb.pixels);
    (encoded, digest)
}

pub(super) fn normalize_bevy_captures(mut captures: Value) -> Value {
    let rows = captures
        .as_array_mut()
        .expect("synthetic captures must be a JSON array");
    for row in rows {
        let obj = row
            .as_object_mut()
            .expect("synthetic capture row must be a JSON object");
        for value in obj.values_mut() {
            if let Some(n) = value.as_f64()
                && n >= 0.0
                && n < u64::MAX as f64
                && n.fract() == 0.0
            {
                *value = json!(n as u64);
            }
        }
        // Place every synthetic phase after the debug event has started.
        obj.insert("tick".into(), json!(obj["tick"].as_u64().unwrap() + 100));
        obj.insert("viewport".to_owned(), json!([RETAIL_W, RETAIL_H]));
    }
    captures
}

pub(super) fn scene_pairs(scene: EndingScene) -> Vec<SyntheticPair> {
    match scene {
        EndingScene::Staff => synthetic_staff_pairs(),
        EndingScene::Credits => synthetic_credits_pairs(),
    }
}

pub(super) fn scene_plan(scene: EndingScene, pairs: &[SyntheticPair]) -> Ending<'_, SyntheticPair> {
    match scene {
        EndingScene::Staff => synthetic_staff_plan(pairs),
        EndingScene::Credits => synthetic_credits_plan(pairs),
    }
}

pub(super) fn scene_bevy_captures(scene: EndingScene, pairs: &[SyntheticPair]) -> Value {
    match scene {
        EndingScene::Staff => normalize_bevy_captures(synthetic_staff_captures(pairs)),
        EndingScene::Credits => normalize_bevy_captures(synthetic_credits_captures(pairs)),
    }
}

pub(super) fn build_bevy_receipt(
    receipt_dir: &Path,
    pairs: &[SyntheticPair],
    captures: &Value,
    adapter: BevyAdapterReceipt,
) -> Value {
    let rows = captures.as_array().expect("captures JSON must be an array");
    assert_eq!(
        rows.len(),
        pairs.len(),
        "captures and pairs length mismatch"
    );
    let state_path = receipt_dir
        .join("captures.json")
        .to_str()
        .expect("UTF-8 captures.json path")
        .to_owned();
    let entries: Vec<CaptureEntryReceipt> = pairs
        .iter()
        .zip(rows)
        .map(|(pair, row)| {
            let tick = row["tick"]
                .as_u64()
                .or_else(|| row["tick"].as_f64().map(|f| f as u64))
                .expect("capture row tick");
            let shot = receipt_dir
                .join(format!("{}.png", pair.label))
                .to_str()
                .expect("UTF-8 shot path")
                .to_owned();
            CaptureEntryReceipt {
                tick,
                shot,
                state: Some(state_path.clone()),
                rgb_sha256: rgb24_sha256(&pair.png),
            }
        })
        .collect();
    let readbacks = entries.len() as u64;
    let receipt = CaptureReceipt {
        backend: BEVY_BACKEND_NAME.to_owned(),
        path: BEVY_LIVE_PLANES_PATH.to_owned(),
        adapter,
        captures: entries,
        source_save: None,
        readbacks,
    };
    serde_json::to_value(receipt).expect("serialize CaptureReceipt")
}

pub(super) struct FakeBevyHostOpts<'a> {
    pub fixtures: &'a Path,
    pub captures_json: Option<&'a Value>,
    pub bevy_receipt_json: Option<&'a Value>,
    pub raw_captures: Option<&'a str>,
    pub raw_bevy_receipt: Option<&'a str>,
    pub argv_log: Option<&'a Path>,
    pub env_log: Option<&'a Path>,
    pub saves_probe_log: Option<&'a Path>,
    pub extra_body: &'a str,
    pub exit_code: i32,
}

impl<'a> FakeBevyHostOpts<'a> {
    pub(super) fn new(fixtures: &'a Path) -> Self {
        Self {
            fixtures,
            captures_json: None,
            bevy_receipt_json: None,
            raw_captures: None,
            raw_bevy_receipt: None,
            argv_log: None,
            env_log: None,
            saves_probe_log: None,
            extra_body: "",
            exit_code: 0,
        }
    }

    pub(super) fn with_captures(mut self, captures: &'a Value) -> Self {
        self.captures_json = Some(captures);
        self
    }

    pub(super) fn with_bevy_receipt(mut self, receipt: &'a Value) -> Self {
        self.bevy_receipt_json = Some(receipt);
        self
    }

    pub(super) fn with_raw_captures(mut self, raw: &'a str) -> Self {
        self.raw_captures = Some(raw);
        self
    }

    pub(super) fn with_raw_bevy_receipt(mut self, raw: &'a str) -> Self {
        self.raw_bevy_receipt = Some(raw);
        self
    }

    pub(super) fn with_argv_log(mut self, path: &'a Path) -> Self {
        self.argv_log = Some(path);
        self
    }

    pub(super) fn with_env_log(mut self, path: &'a Path) -> Self {
        self.env_log = Some(path);
        self
    }

    pub(super) fn with_saves_probe_log(mut self, path: &'a Path) -> Self {
        self.saves_probe_log = Some(path);
        self
    }

    pub(super) fn with_extra(mut self, extra_body: &'a str) -> Self {
        self.extra_body = extra_body;
        self
    }

    pub(super) fn with_exit(mut self, exit_code: i32) -> Self {
        self.exit_code = exit_code;
        self
    }
}

pub(super) fn setup_fake_bevy_host(dir: &Path, name: &str, opts: &FakeBevyHostOpts<'_>) -> PathBuf {
    let captures_snippet = if let Some(raw) = opts.raw_captures {
        let src = dir.join(format!("{name}-captures.raw"));
        fs::write(&src, raw).expect("write raw captures fixture");
        format!(
            "cp {} \"$out_dir/captures.json\"\n",
            sh_single_quote(&src.to_string_lossy())
        )
    } else if let Some(val) = opts.captures_json {
        let src = dir.join(format!("{name}-captures.json"));
        fs::write(
            &src,
            serde_json::to_string_pretty(val).expect("encode captures"),
        )
        .expect("write captures fixture");
        format!(
            "cp {} \"$out_dir/captures.json\"\n",
            sh_single_quote(&src.to_string_lossy())
        )
    } else {
        String::new()
    };

    let receipt_snippet = if let Some(raw) = opts.raw_bevy_receipt {
        let src = dir.join(format!("{name}-bevy.raw"));
        fs::write(&src, raw).expect("write raw bevy receipt fixture");
        format!(
            "cp {} \"$receipt_out\"\n",
            sh_single_quote(&src.to_string_lossy())
        )
    } else if let Some(val) = opts.bevy_receipt_json {
        let src = dir.join(format!("{name}-bevy.json"));
        fs::write(
            &src,
            serde_json::to_string_pretty(val).expect("encode bevy receipt"),
        )
        .expect("write bevy receipt fixture");
        format!(
            "cp {} \"$receipt_out\"\n",
            sh_single_quote(&src.to_string_lossy())
        )
    } else {
        String::new()
    };

    let argv_snippet = opts.argv_log.map_or_else(String::new, |p| {
        format!(
            "{{\n  printf '%s\\n' \"$#\"\n  for a in \"$@\"; do printf '%s\\n' \"$a\"; done\n}} > {}\n",
            sh_single_quote(&p.to_string_lossy())
        )
    });
    let env_snippet = opts.env_log.map_or_else(String::new, |p| {
        format!("env | sort > {}\n", sh_single_quote(&p.to_string_lossy()))
    });
    let saves_snippet = opts.saves_probe_log.map_or_else(String::new, |p| {
        format!(
            "if [ -n \"${{PSIV_SAVE_DIR:-}}\" ] && [ -d \"$PSIV_SAVE_DIR\" ]; then\n\
               save_count=\"$(find \"$PSIV_SAVE_DIR\" -mindepth 1 -maxdepth 1 | wc -l | tr -d ' ')\"\n\
               printf 'DIR=1\\nCOUNT=%s\\n' \"$save_count\" > {dst}\n\
             else\n\
               printf 'DIR=0\\nCOUNT=-1\\n' > {dst}\n\
             fi\n",
            dst = sh_single_quote(&p.to_string_lossy()),
        )
    });

    let bin = dir.join(format!("bin/{name}"));
    write_executable(
        &bin,
        &format!(
            "#!/bin/sh\n\
             set -eu\n\
             {argv_snippet}\
             {env_snippet}\
             {saves_snippet}\
             receipt_out=''\n\
             while [ \"$#\" -gt 0 ]; do\n\
               case \"$1\" in\n\
                 --receipt) receipt_out=\"$2\"; shift 2 ;;\n\
                 --ending) shift 2 ;;\n\
                 *) shift ;;\n\
               esac\n\
             done\n\
             out_dir=\"${{receipt_out%/*}}\"\n\
             for png in {fx}/*.png; do\n\
               base=\"$(basename \"$png\")\"\n\
               case \"$base\" in\n\
                 frame_*.png) ;;\n\
                 *) cp \"$png\" \"$out_dir/$base\" ;;\n\
               esac\n\
             done\n\
             {captures_snippet}\
             {receipt_snippet}\
             {extra}\n\
             exit {code}\n",
            fx = sh_single_quote(&opts.fixtures.to_string_lossy()),
            extra = opts.extra_body,
            code = opts.exit_code,
        ),
    );
    bin
}

/// Place decoy `godot`, `Xvfb`, and `xvfb-run` executables in a directory so
/// any accidental Godot/display invocation trips `marker` and fails loudly.
fn setup_decoy_external_tools(dir: &Path, marker: &Path) -> (PathBuf, PathBuf) {
    let bin_dir = dir.join("decoy-bin");
    fs::create_dir_all(&bin_dir).expect("create decoy bin dir");
    for tool in ["godot", "Xvfb", "xvfb-run"] {
        let path = bin_dir.join(tool);
        write_executable(
            &path,
            &format!(
                "#!/bin/sh\n\
                 printf '%s %s\\n' {tool_q} \"$*\" >> {marker_q}\n\
                 echo \"unexpected external {tool} invocation\" >&2\n\
                 exit 99\n",
                tool_q = sh_single_quote(tool),
                marker_q = sh_single_quote(&marker.to_string_lossy()),
            ),
        );
    }
    let decoy_godot = bin_dir.join("godot");
    (bin_dir, decoy_godot)
}

fn path_with_prefix(prefix: &Path) -> String {
    let base = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_owned());
    format!("{}:{base}", prefix.display())
}

fn assert_only_bevy_ending_env(env_text: &str, expected_pack: &Path, expected_saves: &Path) {
    let vars: BTreeMap<&str, &str> = env_text
        .lines()
        .filter_map(|line| line.split_once('='))
        .collect();

    let psiv_keys: BTreeSet<&str> = vars
        .keys()
        .copied()
        .filter(|key| key.starts_with("PSIV_"))
        .collect();
    assert_eq!(
        psiv_keys,
        BTreeSet::from([
            "PSIV_DEBUG_EVENT",
            "PSIV_DEBUG_ROUTE",
            "PSIV_DEBUG_SCENE_TICKS",
            "PSIV_RUNTIME_PACK",
            "PSIV_SAVE_DIR",
        ]),
        "unexpected PSIV_* keys in Bevy host env: {psiv_keys:?}"
    );

    assert_eq!(vars.get("PSIV_DEBUG_EVENT"), Some(&"0x8021"));
    assert_eq!(vars.get("PSIV_DEBUG_ROUTE"), Some(&"1"));
    assert_eq!(vars.get("PSIV_DEBUG_SCENE_TICKS"), Some(&"1"));
    assert_eq!(
        vars.get("PSIV_RUNTIME_PACK").copied(),
        expected_pack.to_str()
    );
    assert_eq!(vars.get("PSIV_SAVE_DIR").copied(), expected_saves.to_str());

    for forbidden in [
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "XAUTHORITY",
        "LIBGL_ALWAYS_SOFTWARE",
    ] {
        assert!(
            !vars.contains_key(forbidden),
            "{forbidden} leaked into Bevy host env"
        );
    }
    assert!(
        !vars.keys().any(|key| key.starts_with("WGPU_")),
        "WGPU_* leaked into Bevy host env: {vars:?}"
    );
}

fn assert_healthy_bevy_receipt(
    outcome: &EndingOutcome,
    plan: &Ending<'_, SyntheticPair>,
    pairs: &[SyntheticPair],
    repo_root: &Path,
    fake_host: &Path,
    canonical_pack: &Path,
    expected_adapter: &BevyAdapterReceipt,
) {
    assert!(outcome.comparisons_path.is_file());
    assert!(outcome.receipt_path.is_file());
    let receipt: Value = serde_json::from_str(
        &fs::read_to_string(&outcome.receipt_path).expect("read receipt.json"),
    )
    .expect("parse receipt.json");
    assert_eq!(receipt, outcome.receipt);
    assert_eq!(receipt["pass"], json!(true));
    assert_eq!(receipt["backend"], json!("bevy"));
    assert!(
        receipt.get("run_root").is_none(),
        "Bevy receipt must omit run_root: {receipt}"
    );
    assert!(
        receipt.get("exit_leaks").is_none(),
        "Bevy receipt must omit exit_leaks: {receipt}"
    );

    let bevy = receipt["bevy"]
        .as_object()
        .expect("Bevy receipt must contain a bevy metadata object");
    assert_eq!(
        bevy.get("host"),
        Some(&json!(fake_host.to_str().expect("UTF-8 host path")))
    );
    assert_eq!(
        bevy.get("host_sha256"),
        Some(&json!(sha256_file(fake_host).expect("hash fake Bevy host")))
    );
    assert_eq!(
        bevy.get("runtime_pack"),
        Some(&json!(canonical_pack.to_str().expect("UTF-8 pack path")))
    );
    assert_eq!(
        bevy.get("adapter"),
        Some(&serde_json::to_value(expected_adapter).expect("encode expected adapter"))
    );
    assert_eq!(bevy.get("readbacks"), Some(&json!(pairs.len() as u64)));

    assert_eq!(receipt["region"], json!(plan.region));
    let results = receipt["results"]
        .as_array()
        .expect("receipt results array");
    assert_eq!(results.len(), pairs.len());
    for (row, pair) in results.iter().zip(pairs) {
        assert_eq!(row["label"], json!(pair.label));
        assert_eq!(row["oracle_frame"], json!(pair.frame));
        assert_eq!(row["oracle_sha256"], json!(pair.digest));
        assert_eq!(row["capture_sha256"], json!(pair.digest));
        assert_eq!(row["rmse"], json!("0.000000"));
        assert_eq!(row["viewport"], json!([RETAIL_W, RETAIL_H]));
        assert!(
            row["comparison"]
                .as_str()
                .is_some_and(|report| !report.is_empty()),
            "missing comparison report for {}",
            pair.label
        );
    }

    let control = &receipt[plan.control_key];
    let control_rmse: f64 = control["rmse"]
        .as_str()
        .expect("control rmse string")
        .parse()
        .expect("control rmse f64");
    assert!(control_rmse.is_finite() && control_rmse > 0.0);
    assert!(
        control["comparison"]
            .as_str()
            .is_some_and(|report| !report.is_empty()),
        "missing negative-control comparison report"
    );

    let inputs = receipt["inputs"].as_object().expect("receipt inputs");
    assert_eq!(inputs.len(), plan.inputs.len());
    for &rel in plan.inputs {
        let expected = sha256(&fs::read(repo_root.join(rel)).expect("read receipt input"));
        assert_eq!(
            inputs[rel],
            json!(expected),
            "input hash mismatch for {rel}"
        );
    }
    assert!(receipt["git"].is_object());
    assert!(receipt["elapsed_s"].as_f64().is_some());
}

#[test]
fn healthy_staff_and_credits_bevy_runs_verify_argv_env_receipt_and_no_godot() {
    for scene in [EndingScene::Staff, EndingScene::Credits] {
        let fixture = EndingFixture::new(&format!("ending-bevy-healthy-{}", scene.as_str()));
        let scratch = canonical_dir(&fixture.checkout.dir);
        let repo_root = canonical_dir(&fixture.checkout.source);
        let canonical_pack = canonical_dir(&repo_root.join("runtime-pack"));

        let pairs = scene_pairs(scene);
        let plan = scene_plan(scene, &pairs);
        let captures = scene_bevy_captures(scene, &pairs);
        let png_fixtures = write_oracle_and_capture_fixtures(&scratch, &pairs);
        let fake_oracle = setup_fake_oracle_copying(&scratch, &png_fixtures);

        let receipt_dir = scratch.join("receipt");
        let adapter = valid_adapter();
        let bevy_receipt = build_bevy_receipt(&receipt_dir, &pairs, &captures, adapter.clone());

        let argv_log = scratch.join("bevy-argv.log");
        let env_log = scratch.join("bevy-env.log");
        let saves_probe_log = scratch.join("bevy-saves.log");
        let decoy_marker = scratch.join("decoy-invoked.log");
        let (decoy_bin_dir, decoy_godot) = setup_decoy_external_tools(&scratch, &decoy_marker);

        let fake_host = setup_fake_bevy_host(
            &scratch,
            "fake-bevy-host",
            &FakeBevyHostOpts::new(&png_fixtures)
                .with_captures(&captures)
                .with_bevy_receipt(&bevy_receipt)
                .with_argv_log(&argv_log)
                .with_env_log(&env_log)
                .with_saves_probe_log(&saves_probe_log),
        );

        let mut inherited = BTreeMap::new();
        inherited.insert("PATH".to_owned(), path_with_prefix(&decoy_bin_dir));
        inherited.insert("LANG".to_owned(), "C".to_owned());
        inherited.insert(
            "VK_ICD_FILENAMES".to_owned(),
            "/isolated/test-lvp-icd.json".to_owned(),
        );
        inherited.insert(
            "VK_DRIVER_FILES".to_owned(),
            "/isolated/test-driver.json".to_owned(),
        );
        inherited.insert("DISPLAY".to_owned(), ":99".to_owned());
        inherited.insert("WAYLAND_DISPLAY".to_owned(), "wayland-0".to_owned());
        inherited.insert("XAUTHORITY".to_owned(), "/tmp/stale-xauth".to_owned());
        inherited.insert("LIBGL_ALWAYS_SOFTWARE".to_owned(), "1".to_owned());
        inherited.insert("WGPU_BACKEND".to_owned(), "gl".to_owned());
        inherited.insert("WGPU_ADAPTER_NAME".to_owned(), "hostile-gpu".to_owned());
        inherited.insert("WGPU_POWER_PREF".to_owned(), "high".to_owned());
        inherited.insert(
            "PSIV_SETTINGS".to_owned(),
            "/tmp/user-settings.json".to_owned(),
        );
        inherited.insert("PSIV_DEBUG_SHOT".to_owned(), "/bad/shot.png".to_owned());
        inherited.insert("PSIV_DEBUG_CUSTOM".to_owned(), "leak".to_owned());
        inherited.insert("PSIV_LOAD_SLOT".to_owned(), "2".to_owned());
        inherited.insert(
            "PSIV_CAPTURE_SOURCE_SAVE".to_owned(),
            "/stale/saves/slot_2.sram".to_owned(),
        );
        inherited.insert("PSIV_AUTOSTART".to_owned(), "must-be-stripped".to_owned());
        inherited.insert("PSIV_RETAIL_PACE".to_owned(), "1".to_owned());
        inherited.insert(
            "PSIV_HEAVY_LOCK_HELD".to_owned(),
            "/stale/heavy.lock".to_owned(),
        );
        inherited.insert("PSIV_STAFF_OUTPUT".to_owned(), "/stale/staff".to_owned());
        inherited.insert(
            "PSIV_CREDITS_OUTPUT".to_owned(),
            "/stale/credits".to_owned(),
        );
        inherited.insert("PSIV_RUNTIME_PACK".to_owned(), "/stale/pack".to_owned());
        inherited.insert("PSIV_SAVE_DIR".to_owned(), "/stale/saves".to_owned());
        inherited.insert("PSIV_BEVY_HOST".to_owned(), "/stale/host".to_owned());
        inherited.insert(
            "PSIV_GODOT".to_owned(),
            decoy_godot.to_string_lossy().into_owned(),
        );
        inherited.insert("PSIV_DEBUG_EVENT".to_owned(), "0x9999".to_owned());
        inherited.insert("PSIV_DEBUG_ROUTE".to_owned(), "0".to_owned());
        inherited.insert("PSIV_DEBUG_SCENE_TICKS".to_owned(), "0".to_owned());

        let config = EndingRunConfig::for_bevy(&repo_root, &fake_host)
            .expect("EndingRunConfig::for_bevy")
            .with_oracle_host(&fake_oracle)
            .with_inherited_env(inherited);

        let provenance = collect_git_provenance(&repo_root);
        let outcome = run_ending_with_plan(&plan, &receipt_dir, provenance, &config)
            .expect("healthy Bevy ending run must pass");

        // 1. Final receipt contract.
        assert_healthy_bevy_receipt(
            &outcome,
            &plan,
            &pairs,
            &repo_root,
            &fake_host,
            &canonical_pack,
            &adapter,
        );

        // 2. Exact Bevy invocation argv: `--ending <kind> --receipt <abs DIR/bevy.json>`.
        let argv_lines: Vec<String> = fs::read_to_string(&argv_log)
            .expect("read bevy-argv.log")
            .lines()
            .map(str::to_owned)
            .collect();
        let expected_receipt_arg = receipt_dir.join("bevy.json");
        assert!(expected_receipt_arg.is_absolute());
        assert_eq!(
            argv_lines,
            vec![
                "4".to_owned(),
                "--ending".to_owned(),
                scene.as_str().to_owned(),
                "--receipt".to_owned(),
                expected_receipt_arg.to_string_lossy().into_owned(),
            ]
        );

        // 3. Environment neutralization, Vulkan ICD preservation, and fresh empty DIR/saves.
        let env_text = fs::read_to_string(&env_log).expect("read bevy-env.log");
        assert_only_bevy_ending_env(&env_text, &canonical_pack, &receipt_dir.join("saves"));
        assert!(env_text.contains("LANG=C\n"));
        assert!(env_text.contains("VK_ICD_FILENAMES=/isolated/test-lvp-icd.json\n"));
        assert!(env_text.contains("VK_DRIVER_FILES=/isolated/test-driver.json\n"));
        let saves_probe = fs::read_to_string(&saves_probe_log).expect("read bevy-saves.log");
        assert_eq!(saves_probe, "DIR=1\nCOUNT=0\n");

        // 4. Zero Godot/Xvfb invocations and no Godot/run-root artifacts.
        assert!(
            !decoy_marker.exists(),
            "external Godot/Xvfb tool invoked: {:?}",
            fs::read_to_string(&decoy_marker)
        );
        assert!(receipt_dir.join("oracle.log").is_file());
        assert!(receipt_dir.join("bevy.json").is_file());
        assert!(receipt_dir.join("captures.json").is_file());
        assert!(receipt_dir.join("saves").is_dir());
        assert!(!receipt_dir.join("run-root").exists());
        assert!(!receipt_dir.join("godot.log").exists());
        assert!(!receipt_dir.join("xvfb.log").exists());
        assert!(!receipt_dir.join(".driver").exists());
    }
}

#[test]
fn bevy_ending_runs_without_godot_files_driver_extension_and_respects_staff_crop_region() {
    let fixture = EndingFixture::new("ending-bevy-no-godot-and-region");
    let scratch = canonical_dir(&fixture.checkout.dir);
    let repo_root = canonical_dir(&fixture.checkout.source);
    let canonical_pack = canonical_dir(&repo_root.join("runtime-pack"));

    // Remove every Godot-only file from the checkout: Bevy ending must not require them.
    fs::remove_file(repo_root.join(".godot-version")).expect("remove .godot-version");
    fs::remove_dir_all(repo_root.join("godot")).expect("remove godot/");
    fs::remove_dir_all(repo_root.join("tools")).expect("remove tools/");
    fs::remove_file(&fixture.checkout.library).expect("remove synthetic gdextension library");

    let pairs = synthetic_staff_pairs();
    let plan = synthetic_staff_plan(&pairs);
    let captures = scene_bevy_captures(EndingScene::Staff, &pairs);
    let png_fixtures = write_oracle_and_capture_fixtures(&scratch, &pairs);
    let fake_oracle = setup_fake_oracle_copying(&scratch, &png_fixtures);

    // Flip a pixel at (0, 0), strictly outside staff's [24, 64, 256, 88] region,
    // and record its matching RGB24 SHA-256 in bevy.json. Exact comparison over
    // the staff region must still pass with rmse == "0.000000".
    let (outside_png, outside_rgb_sha) = flip_pixel_lsb(&pairs[1].png, 0, 0);
    let outside_file_sha = sha256(&outside_png);
    fs::write(png_fixtures.join("fall.png"), &outside_png).expect("write outside-flipped fall.png");

    let receipt_dir = scratch.join("receipt");
    let minimal_adapter = BevyAdapterReceipt {
        name: "llvmpipe".to_owned(),
        backend: "Vulkan".to_owned(),
        device_type: "Cpu".to_owned(),
        driver: String::new(),
        driver_info: String::new(),
    };
    let mut bevy_receipt =
        build_bevy_receipt(&receipt_dir, &pairs, &captures, minimal_adapter.clone());
    bevy_receipt["captures"][1]["rgb_sha256"] = json!(outside_rgb_sha);
    // Per kit adapter contract, driver and driver_info may be omitted.
    let adapter_obj = bevy_receipt["adapter"].as_object_mut().unwrap();
    adapter_obj.remove("driver");
    adapter_obj.remove("driver_info");

    let decoy_marker = scratch.join("decoy-invoked.log");
    let (decoy_bin_dir, _) = setup_decoy_external_tools(&scratch, &decoy_marker);
    let mut env = BTreeMap::new();
    env.insert("PATH".to_owned(), path_with_prefix(&decoy_bin_dir));

    let fake_host = setup_fake_bevy_host(
        &scratch,
        "fake-bevy-no-godot",
        &FakeBevyHostOpts::new(&png_fixtures)
            .with_captures(&captures)
            .with_bevy_receipt(&bevy_receipt),
    );

    let config = EndingRunConfig::for_bevy(&repo_root, &fake_host)
        .expect("for_bevy must not require Godot files")
        .with_oracle_host(&fake_oracle)
        .with_inherited_env(env);
    let outcome = run_ending_with_plan(
        &plan,
        &receipt_dir,
        collect_git_provenance(&repo_root),
        &config,
    )
    .expect("Bevy ending should pass without Godot files and ignore out-of-region pixel");

    assert_eq!(outcome.receipt["pass"], json!(true));
    assert_eq!(outcome.receipt["backend"], json!("bevy"));
    assert_eq!(
        outcome.receipt["bevy"]["runtime_pack"],
        json!(canonical_pack.to_str().unwrap())
    );
    assert_eq!(
        outcome.receipt["bevy"]["adapter"],
        serde_json::to_value(&minimal_adapter).unwrap()
    );
    assert_eq!(outcome.receipt["results"][1]["rmse"], json!("0.000000"));
    assert_eq!(
        outcome.receipt["results"][1]["capture_sha256"],
        json!(outside_file_sha)
    );
    assert!(!decoy_marker.exists());
    assert!(!receipt_dir.join("run-root").exists());
    assert!(!receipt_dir.join(".driver").exists());
}

#[test]
fn for_bevy_rejects_missing_or_invalid_runtime_pack_and_unexecutable_host() {
    let fixture = EndingFixture::new("ending-bevy-config-refusals");
    let scratch = canonical_dir(&fixture.checkout.dir);
    let repo_root = canonical_dir(&fixture.checkout.source);

    let dummy_host = scratch.join("bin/dummy-bevy-host");
    write_executable(&dummy_host, "#!/bin/sh\nexit 0\n");

    // 1. Missing root/runtime-pack.
    let no_pack_root = scratch.join("no-pack-root");
    fs::create_dir_all(&no_pack_root).expect("create no-pack root");
    assert!(
        EndingRunConfig::for_bevy(&no_pack_root, &dummy_host).is_err(),
        "for_bevy must fail when runtime-pack is missing"
    );

    // 2. root/runtime-pack is a regular file instead of a directory.
    let file_pack_root = scratch.join("file-pack-root");
    fs::create_dir_all(&file_pack_root).expect("create file-pack root");
    fs::write(file_pack_root.join("runtime-pack"), b"not a directory\n")
        .expect("write file runtime-pack");
    assert!(
        EndingRunConfig::for_bevy(&file_pack_root, &dummy_host).is_err(),
        "for_bevy must fail when runtime-pack is not a directory"
    );

    // 3. Missing or non-executable host cannot pass (refused either by for_bevy or runner).
    let pairs = synthetic_staff_pairs();
    let plan = synthetic_staff_plan(&pairs);
    let png_fixtures = write_oracle_and_capture_fixtures(&scratch, &pairs);
    let fake_oracle = setup_fake_oracle_copying(&scratch, &png_fixtures);

    let missing_host = scratch.join("bin/missing-host");
    let non_exec_host = scratch.join("bin/non-exec-host");
    fs::create_dir_all(non_exec_host.parent().unwrap()).unwrap();
    fs::write(&non_exec_host, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&non_exec_host, fs::Permissions::from_mode(0o644)).unwrap();

    for (label, bad_host) in [
        ("missing-host", missing_host),
        ("non-exec-host", non_exec_host),
    ] {
        let receipt_dir = scratch.join(format!("receipt-{label}"));
        let result = EndingRunConfig::for_bevy(&repo_root, &bad_host)
            .map_err(EndingError::Validation)
            .and_then(|cfg| {
                let cfg = cfg
                    .with_oracle_host(&fake_oracle)
                    .with_inherited_env(fixture_env());
                run_ending_with_plan(
                    &plan,
                    &receipt_dir,
                    collect_git_provenance(&repo_root),
                    &cfg,
                )
            });
        assert!(result.is_err(), "{label} must fail");
        assert!(!receipt_dir.join("receipt.json").exists());
    }
}
