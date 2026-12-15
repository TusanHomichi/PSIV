//! Shared zero-ROM fixture helpers for Godot BioPlant ORDER `--replay` tests.

use std::collections::BTreeMap;
use std::fs::{self, DirBuilder, Permissions};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Output;

use psiv_compare::{HEIGHT, WIDTH, read_rgb};
use psiv_native_verify::order::{EXPECTED_VIEWPORT, MENU_REGION_SPECS};
use psiv_native_verify::run_root::RunRoot;
use psiv_native_verify::sha256;
use psiv_native_verify::tape::evidence::{
    FileIdentity, MappedExtension, SourceIdentity, TapeReceipt, collect_file_identities,
    host_power_at, pack_manifest_sha256, round_elapsed_s, source_identity, write_receipt,
};
use psiv_native_verify::tape::{ReplayEnvInputs, build_replay_env};
use psiv_pack::png::encode_rgb;
use psiv_runtime::tape::{Tape, TapeStart, fnv1a64};
use serde_json::{Map, Value, json};

use crate::HANDOFF_TICK;

use super::super::super::presentation_helpers::{run_cli, solid_rgb_png};
use super::super::fixture::{
    BIOPLANT_MAP, OrderBevyHarness, menu_capture_pngs, order_state_extras,
};

pub(super) const ORDER_FRAMES: u64 = 447;
pub(super) const VIEWPORT_W: u32 = EXPECTED_VIEWPORT.0 as u32;
pub(super) const VIEWPORT_H: u32 = EXPECTED_VIEWPORT.1 as u32;
const BORDER_RGB: [u8; 3] = [15, 25, 35];

fn create_private_dir(path: &Path) {
    DirBuilder::new()
        .mode(0o700)
        .create(path)
        .unwrap_or_else(|e| panic!("create 0700 dir {}: {e}", path.display()));
    fs::set_permissions(path, Permissions::from_mode(0o700))
        .unwrap_or_else(|e| panic!("chmod 0700 {}: {e}", path.display()));
}

fn native_1280x800_from_retail(retail: &[u8], border: [u8; 3]) -> Vec<u8> {
    let mut pixels = vec![0_u8; EXPECTED_VIEWPORT.0 * EXPECTED_VIEWPORT.1 * 3];
    for chunk in pixels.as_chunks_mut::<3>().0 {
        *chunk = border;
    }
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let src = (y * WIDTH + x) * 3;
            let rgb = &retail[src..src + 3];
            for dy in 0..3 {
                for dx in 0..3 {
                    let dst = ((64 + y * 3 + dy) * EXPECTED_VIEWPORT.0 + (160 + x * 3 + dx)) * 3;
                    pixels[dst..dst + 3].copy_from_slice(rgb);
                }
            }
        }
    }
    pixels
}

pub(super) fn upscale_retail_png_to_godot(retail_png: &[u8]) -> Vec<u8> {
    let rgb = read_rgb(retail_png).expect("decode 320x224 retail PNG");
    assert_eq!((rgb.width, rgb.height), (WIDTH, HEIGHT));
    let viewport = native_1280x800_from_retail(&rgb.pixels, BORDER_RGB);
    encode_rgb(VIEWPORT_W, VIEWPORT_H, &viewport).expect("encode 1280x800 Godot PNG")
}

fn json_to_godot_floats(value: Value) -> Value {
    match value {
        Value::Number(num) => {
            if let Some(u) = num.as_u64() {
                json!(u as f64)
            } else if let Some(i) = num.as_i64() {
                json!(i as f64)
            } else {
                Value::Number(num)
            }
        }
        Value::Array(items) => Value::Array(items.into_iter().map(json_to_godot_floats).collect()),
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(k, v)| (k, json_to_godot_floats(v)))
                .collect(),
        ),
        other => other,
    }
}

fn godot_observation_state(mut state: Map<String, Value>, frame: u64) -> Map<String, Value> {
    let leader = state
        .remove("leader_sheet")
        .expect("order fixture state missing leader_sheet");
    state.remove("scene_active");
    state.insert("leader".to_owned(), leader);
    state.insert("scene".to_owned(), Value::Bool(false));
    state.insert("map".to_owned(), json!(BIOPLANT_MAP));
    state.insert("cell".to_owned(), json!([68, 66]));
    state.insert("tick".to_owned(), json!(HANDOFF_TICK + frame));
    match json_to_godot_floats(Value::Object(state)) {
        Value::Object(map) => map,
        other => panic!("expected Godot state object, got {other}"),
    }
}

pub(super) fn write_pretty_json(path: &Path, value: &Value) {
    let mut text = serde_json::to_string_pretty(value).expect("encode pretty JSON");
    text.push('\n');
    fs::write(path, text).unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
}

pub(super) struct GodotReplay {
    pub dir: PathBuf,
    pub native_report: Value,
    pub receipt: TapeReceipt,
}

impl GodotReplay {
    pub fn write_files(&self) {
        write_pretty_json(&self.dir.join("native.json"), &self.native_report);
        write_receipt(&self.dir, &self.receipt).expect("write receipt.json");
    }

    /// Synchronize `receipt.native_report` with `self.native_report` without
    /// recomputing `pass` so negative controls verify the validator does not
    /// trust a stale `pass: true`.
    pub fn sync_and_write(&mut self) {
        self.receipt.native_report = Some(self.native_report.clone());
        self.write_files();
    }

    pub fn observation_mut(&mut self, label: &str) -> &mut Map<String, Value> {
        self.native_report["observations"]
            .as_array_mut()
            .expect("observations array")
            .iter_mut()
            .find(|row| row["label"].as_str() == Some(label))
            .and_then(Value::as_object_mut)
            .unwrap_or_else(|| panic!("missing observation row {label}"))
    }

    pub fn observation_state_mut(&mut self, label: &str) -> &mut Map<String, Value> {
        self.observation_mut(label)
            .get_mut("state")
            .and_then(Value::as_object_mut)
            .unwrap_or_else(|| panic!("observation {label} missing state object"))
    }
}

pub(super) struct OrderGodotHarness {
    pub order: OrderBevyHarness,
    pub run_root: RunRoot,
    pub godot_bin: PathBuf,
    pub pack: PathBuf,
    pub pack_sha: String,
    pub code_identity: BTreeMap<String, FileIdentity>,
    pub source_id: SourceIdentity,
    pub tape_sha: String,
    pub first_pad: u8,
    pub last_pad: u8,
    pub default_pngs: BTreeMap<String, Vec<u8>>,
}

impl OrderGodotHarness {
    pub fn new(label: &str) -> Self {
        let order = OrderBevyHarness::new(label);
        let tape_bytes = fs::read(&order.tape_path).expect("read prepared order.tape");
        let tape_sha = sha256(&tape_bytes);
        let tape_text = std::str::from_utf8(&tape_bytes).expect("UTF-8 order.tape");
        let tape = Tape::parse(tape_text).expect("parse prepared order.tape");
        assert_eq!(
            tape.start,
            TapeStart::Save {
                hash: fnv1a64(&order.source),
            },
            "prepared order.tape must bind source FNV-1a"
        );
        assert_eq!(
            tape.pads.len() as u64,
            ORDER_FRAMES,
            "prepared order.tape must be 447 frames"
        );
        let first_pad = tape.pads[0];
        let last_pad = tape.pads[tape.pads.len() - 1];

        let checkout = &order.bevy.checkout;
        let run_root = checkout.create("run-root").expect("create Godot run root");
        let driver = checkout.dir.join("native_tape.gd");
        let verifier = checkout.dir.join("psiv-native-verify");
        let godot_bin = checkout.dir.join("godot-bin");
        fs::write(&driver, b"# synthetic driver\n").expect("write synthetic driver");
        fs::write(&verifier, b"synthetic verifier").expect("write synthetic verifier");
        fs::write(&godot_bin, b"synthetic godot").expect("write synthetic godot");

        let code_identity = collect_file_identities([
            ("extension", run_root.library.as_path()),
            ("driver", driver.as_path()),
            ("verifier", verifier.as_path()),
            ("godot", godot_bin.as_path()),
        ])
        .expect("collect Godot code identities");
        let source_id = source_identity(&checkout.source).expect("collect Git source identity");
        let pack = checkout.default_pack_target();
        let pack_sha = pack_manifest_sha256(&pack).expect("pack manifest sha256");

        let default_pngs = build_default_godot_pngs(&order);
        assert_eq!(default_pngs.len(), 7);
        assert!(!default_pngs.contains_key("order-cancelled"));

        Self {
            order,
            run_root,
            godot_bin,
            pack,
            pack_sha,
            code_identity,
            source_id,
            tape_sha,
            first_pad,
            last_pad,
            default_pngs,
        }
    }

    pub fn build_replay(&self, name: &str) -> GodotReplay {
        let root_dir = std::path::absolute(
            self.order
                .bevy
                .checkout
                .dir
                .join(format!("godot-replay-{name}")),
        )
        .expect("absolute replay dir");
        create_private_dir(&root_dir);
        let obs_dir = root_dir.join("observations");
        let saves_dir = root_dir.join("saves");
        create_private_dir(&obs_dir);
        create_private_dir(&saves_dir);

        let live_slot = saves_dir.join("slot_1.sram");
        let snapshot = root_dir.join("slot_1.snapshot.sram");
        fs::write(&live_slot, &self.order.ordered).expect("write saves/slot_1.sram");
        fs::write(&snapshot, &self.order.ordered).expect("write slot_1.snapshot.sram");

        let obs_manifest = root_dir.join("observations.json");
        write_pretty_json(&obs_manifest, &json!(self.order.requests));

        let godot_log = root_dir.join("godot.log");
        let run_log = root_dir.join("godot-run.log");
        fs::write(&godot_log, b"").expect("write godot.log");
        fs::write(&run_log, b"").expect("write godot-run.log");

        let mut extras = order_state_extras();
        let mut obs_rows = Vec::with_capacity(self.order.requests.len());
        for req in &self.order.requests {
            let raw_state = extras
                .remove(&req.label)
                .unwrap_or_else(|| panic!("missing order state for {}", req.label));
            let state = godot_observation_state(raw_state, req.frame);
            let mut row = Map::new();
            row.insert("label".to_owned(), Value::String(req.label.clone()));
            row.insert("frame".to_owned(), json!(req.frame));
            row.insert("state".to_owned(), Value::Object(state));
            if req.capture == Some(true) {
                let png = self
                    .default_pngs
                    .get(&req.label)
                    .unwrap_or_else(|| panic!("missing 1280x800 PNG for {}", req.label));
                let shot_path = obs_dir.join(format!("{}.png", req.label));
                fs::write(&shot_path, png).expect("write observation PNG");
                row.insert(
                    "capture".to_owned(),
                    Value::String(shot_path.to_string_lossy().into_owned()),
                );
                row.insert("capture_file_sha256".to_owned(), Value::String(sha256(png)));
            }
            obs_rows.push(Value::Object(row));
        }

        let native_path = root_dir.join("native.json");
        let native_report = json!({
            "tape": self.order.tape_path.to_string_lossy(),
            "result": "pass",
            "start_kind": "save",
            "frames_declared": ORDER_FRAMES.to_string(),
            "frames_consumed": ORDER_FRAMES,
            "source_fnv_hex": format!("{:016x}", fnv1a64(&self.order.source)),
            "source_hash_verified_before_copy": true,
            "source_copied": true,
            "source_bytes": self.order.source.len(),
            "title_input_edges": 2,
            "title_handoff_shell_tick": HANDOFF_TICK,
            "first_gameplay_shell_tick": HANDOFF_TICK + 1,
            "first_gameplay_session_frame": 1,
            "first_pad": self.first_pad,
            "last_pad": self.last_pad,
            "stop_shell_tick": HANDOFF_TICK + ORDER_FRAMES,
            "post_stop_callbacks_checked": 4,
            "post_stop_session_frames": ORDER_FRAMES,
            "camp_save_acks": [1, 0, 0],
            "snapshot_bytes": self.order.ordered.len(),
            "endpoint": {
                "map": f64::from(BIOPLANT_MAP),
                "cell": [68.0, 66.0],
                "title": false,
                "scene": false,
            },
            "endpoint_line": format!("map {BIOPLANT_MAP} cell [68, 66]"),
            "observations": obs_rows,
        });

        let (full_env, removed) = build_replay_env(
            &BTreeMap::new(),
            &ReplayEnvInputs {
                runtime_pack: &self.run_root.pack(),
                saves: &saves_dir,
                tape: &self.order.tape_path,
                source_save: Some(&self.order.source_path),
                expect_save: None,
                expect_written_save: None,
                expect_map: None,
                expect_cell: None,
                native_report: &native_path,
                snapshot: &snapshot,
                capture: None,
                checkpoints: None,
                observations_file: Some(&obs_manifest),
                observation_dir: &obs_dir,
                stop_at: None,
                rss_every: None,
                probe_save: None,
                drop_pad_at: None,
            },
        )
        .expect("build replay env");
        let effective_psiv_env: BTreeMap<String, String> = full_env
            .into_iter()
            .filter(|(k, _)| k.starts_with("PSIV_"))
            .collect();

        let ext = &self.code_identity["extension"];
        let mapped = MappedExtension {
            pid: 4321,
            path: ext.path.clone(),
            device_in_proc_maps: "08:01".to_owned(),
            inode: ext.inode,
            segment: "7f000000-7f001000".to_owned(),
            observed_at_utc: "2026-12-14T00:00:00.000000+00:00".to_owned(),
        };
        let source_sha = sha256(&self.order.source);
        let ordered_sha = sha256(&self.order.ordered);

        let receipt = TapeReceipt {
            command: vec![
                self.godot_bin.to_string_lossy().into_owned(),
                "--path".to_owned(),
                self.run_root.project().to_string_lossy().into_owned(),
            ],
            exit_code: 0,
            elapsed_s: round_elapsed_s(1.2345).expect("round elapsed_s"),
            started_at_utc: "2026-12-14T00:00:00.000000+00:00".to_owned(),
            ended_at_utc: "2026-12-14T00:00:01.234500+00:00".to_owned(),
            code_identity_before: self.code_identity.clone(),
            code_identity_after: self.code_identity.clone(),
            source_identity_before: self.source_id.clone(),
            source_identity_after: Some(self.source_id.clone()),
            identity_stable: false,
            mapped_extension: Some(mapped),
            mapped_library_matches_preflight: false,
            pack_manifest_sha256_before: self.pack_sha.clone(),
            tape_sha256_before: self.tape_sha.clone(),
            effective_psiv_env,
            removed_inherited_psiv_keys: removed,
            run_root: self.run_root.record.clone(),
            tape: self.order.tape_path.to_string_lossy().into_owned(),
            tape_sha256: Some(self.tape_sha.clone()),
            source_save: Some(self.order.source_path.to_string_lossy().into_owned()),
            source_sha256_before: Some(source_sha.clone()),
            source_sha256_after: Some(source_sha),
            live_slot_sha256: Some(ordered_sha.clone()),
            expected_save: None,
            expected_sha256: None,
            expected_written_save: None,
            expected_written_sha256: None,
            ordinary_save_matches: false,
            ordinary_save_acknowledged: false,
            snapshot_sha256: Some(ordered_sha),
            pack: self.pack.to_string_lossy().into_owned(),
            pack_manifest_sha256: Some(self.pack_sha.clone()),
            launch_pack_unverified: false,
            native_report: Some(native_report.clone()),
            godot_log: godot_log.to_string_lossy().into_owned(),
            run_log: run_log.to_string_lossy().into_owned(),
            capture: None,
            exit_leaks: Vec::new(),
            checkpoints_file: None,
            checkpoint_saves_sha256: BTreeMap::new(),
            checkpoint_saves_stable: true,
            checkpoints_passed: true,
            observations: self.order.requests.clone(),
            observations_passed: true,
            host_power: host_power_at(
                &self.order.bevy.checkout.dir.join("no-sys"),
                &self.order.bevy.checkout.dir.join("no-proc"),
            ),
            rss_probe_save: None,
            rss_probe_save_sha256_before: None,
            rss_probe_save_sha256_after: None,
            rss: None,
            interrupted: None,
            evidence_errors: Vec::new(),
            pass: false,
        }
        .finalize();
        assert!(
            receipt.pass && receipt.compute_pass(),
            "synthetic Godot TapeReceipt must satisfy compute_pass()"
        );
        assert!(receipt.ordinary_save_acknowledged);
        assert!(receipt.identity_stable);
        assert!(receipt.mapped_library_matches_preflight);

        let replay = GodotReplay {
            dir: root_dir,
            native_report,
            receipt,
        };
        replay.write_files();
        replay
    }

    pub fn run_order_verify_with(
        &self,
        backend_args: &[&str],
        source: &Path,
        replay: &Path,
        oracle_ram: &Path,
        oracle_frames: &Path,
        out: &Path,
    ) -> Output {
        let mut args = vec!["order"];
        args.extend_from_slice(backend_args);
        args.extend_from_slice(&[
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
        ]);
        run_cli(&args)
    }

    pub fn run_order_default(&self, replay: &Path, out: &Path) -> Output {
        self.run_order_verify_with(
            &[],
            &self.order.source_path,
            replay,
            &self.order.oracle_ram_path,
            &self.order.oracle_frames,
            out,
        )
    }

    pub fn fresh_verdict_path(&self, name: &str) -> PathBuf {
        self.order.fresh_verdict_path(&format!("godot-{name}"))
    }

    #[track_caller]
    pub fn assert_order_rejected(&self, replay: &Path, case: &str) {
        let out = self.fresh_verdict_path(case);
        self.assert_order_rejected_with(
            &[],
            &self.order.source_path,
            replay,
            &self.order.oracle_ram_path,
            &self.order.oracle_frames,
            &out,
            case,
        );
    }

    #[track_caller]
    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors order CLI flags directly for negative-control assertions"
    )]
    pub fn assert_order_rejected_with(
        &self,
        backend_args: &[&str],
        source: &Path,
        replay: &Path,
        oracle_ram: &Path,
        oracle_frames: &Path,
        out: &Path,
        case: &str,
    ) {
        let output = self.run_order_verify_with(
            backend_args,
            source,
            replay,
            oracle_ram,
            oracle_frames,
            out,
        );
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

    pub fn write_legacy_route_fixture(&self, name: &str) -> (PathBuf, PathBuf) {
        let dir = self
            .order
            .bevy
            .checkout
            .dir
            .join(format!("legacy-godot-{name}"));
        fs::create_dir_all(&dir).expect("create legacy route dir");
        let ordered_path = dir.join("ordered.sram");
        fs::write(&ordered_path, &self.order.ordered).expect("write legacy ordered.sram");

        let extras = order_state_extras();
        let mut checkpoints = Vec::with_capacity(self.order.requests.len());
        for req in &self.order.requests {
            let state = godot_observation_state(extras[&req.label].clone(), req.frame);
            checkpoints.push(json!({
                "name": req.label,
                "state": Value::Object(state),
            }));
        }
        let route_path = dir.join("route.json");
        write_pretty_json(
            &route_path,
            &json!({
                "complete": true,
                "battles": 0,
                "checkpoints": checkpoints,
            }),
        );
        for spec in MENU_REGION_SPECS {
            fs::write(
                dir.join(format!("{}.png", spec.label)),
                &self.default_pngs[spec.label],
            )
            .expect("write legacy 1280x800 PNG");
        }
        (ordered_path, route_path)
    }
}

fn build_default_godot_pngs(order: &OrderBevyHarness) -> BTreeMap<String, Vec<u8>> {
    let captured_labels: Vec<&str> = order
        .requests
        .iter()
        .filter(|req| req.capture == Some(true))
        .map(|req| req.label.as_str())
        .collect();
    let solid_viewport = solid_rgb_png(VIEWPORT_W, VIEWPORT_H, BORDER_RGB);
    let mut out = BTreeMap::new();
    for &label in &captured_labels {
        out.insert(label.to_owned(), solid_viewport.clone());
    }
    for (capture_idx, retail_png, _) in menu_capture_pngs(&order.requests, None) {
        let label = captured_labels[capture_idx];
        out.insert(label.to_owned(), upscale_retail_png_to_godot(&retail_png));
    }
    out
}
