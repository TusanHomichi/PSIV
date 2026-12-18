use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use bevy::input::InputPlugin;
use bevy::prelude::*;
use bevy::time::{TimePlugin, TimeUpdateStrategy};
use kit_bevy_host::{AdapterBackend, AdapterDeviceType, AdapterReceipt};
use psiv_frame::animation::DebugCampReceiptPin;
use psiv_frame::harness::{HarnessStepper, InputProbe};
use psiv_frame::{HEIGHT, WIDTH};
use serde_json::{Value, json};

use crate::controls::default_sandbox_pack;
use crate::isolation::{hash_directory_tree, set_dir_private_mode, sha256_hex};
use crate::live_planes::{
    LivePlaneTextures, LivePlanesResource, install_live_planes_display, sync_live_planes_in_world,
};
use crate::session_host::PsivSessionResource;

use super::runner::{boot_capture_resource, run_plan_loop};
use super::{CAPTURE_BACKEND, CAPTURE_PATH, CapturePlan, CaptureReceipt};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn unique_temp(label: &str) -> PathBuf {
    let sequence = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    fs::canonicalize(std::env::temp_dir())
        .expect("resolve the test machine temporary directory")
        .join(format!(
            "psiv-bevy-capture-test-{label}-{}-{}-{sequence}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system clock")
                .as_nanos()
        ))
}

fn make_private_dir(path: &Path) {
    fs::create_dir_all(path).unwrap();
    set_dir_private_mode(path).unwrap();
}

fn lavapipe_receipt() -> AdapterReceipt {
    AdapterReceipt {
        name: "llvmpipe (synthetic)".into(),
        backend: AdapterBackend::Vulkan,
        device_type: AdapterDeviceType::Cpu,
        driver: "llvmpipe".into(),
        driver_info: "Mesa".into(),
    }
}

fn env_lookup_from(env: &BTreeMap<String, OsString>) -> impl FnMut(&str) -> Option<OsString> + '_ {
    move |name| env.get(name).cloned()
}

fn build_non_gpu_capture_app(plan: &CapturePlan, stepper: &HarnessStepper) -> App {
    let resource =
        boot_capture_resource(&plan.pack_dir, &plan.save_dir, stepper, plan.seed.as_ref())
            .expect("boot capture session resource");
    let live = LivePlanesResource::load(
        resource.session().runtime().dialogue_pack(),
        resource.pack(),
    )
    .expect("load live planes");
    let mut app = App::new();
    app.add_plugins((TimePlugin, InputPlugin))
        .insert_resource(Time::<Fixed>::from_hz(60.0))
        .insert_resource(TimeUpdateStrategy::FixedTimesteps(0))
        .init_resource::<Assets<Image>>();
    install_live_planes_display(
        &mut app,
        NonZeroU32::new(WIDTH as u32).unwrap(),
        NonZeroU32::new(HEIGHT as u32).unwrap(),
    )
    .expect("install live planes display");
    app.insert_resource(live);
    app.insert_resource(resource);
    app
}

/// Extracts a deterministic 320x224 RGB24 snapshot from the active live-plane
/// CPU image buffer (`stage` on title/battle, `field` otherwise) after running
/// the real `sync_live_planes_in_world` pass.
fn non_gpu_live_plane_rgb24(app: &mut App) -> Result<Vec<u8>, String> {
    sync_live_planes_in_world(app.world_mut())?;
    let on_title_or_battle = {
        let state = app.world().resource::<PsivSessionResource>();
        state.session().title().is_some() || state.presenter().battle_active()
    };
    let textures = app.world().resource::<LivePlaneTextures>();
    let handle = if on_title_or_battle {
        &textures.stage
    } else {
        &textures.field
    };
    let images = app.world().resource::<Assets<Image>>();
    let rgba = images
        .get(handle)
        .and_then(|img| img.data.as_deref())
        .ok_or_else(|| "live-plane image buffer missing".to_owned())?;
    let mut rgb = Vec::with_capacity(WIDTH * HEIGHT * 3);
    for px in rgba.as_chunks::<4>().0 {
        rgb.extend_from_slice(&px[..3]);
    }
    Ok(rgb)
}

fn setup_valid_fixture(
    label: &str,
    schedule_entries: Value,
    extra_env: &[(&str, &str)],
) -> (PathBuf, PathBuf, PathBuf, BTreeMap<String, OsString>) {
    let root = unique_temp(label);
    let receipt_dir = root.join("receipts");
    let save_dir = receipt_dir.join("group-saves");
    make_private_dir(&receipt_dir);
    make_private_dir(&save_dir);

    let schedule_path = receipt_dir.join("group-schedule.json");
    fs::write(
        &schedule_path,
        serde_json::to_vec_pretty(&schedule_entries).unwrap(),
    )
    .unwrap();

    let mut env = BTreeMap::new();
    env.insert(
        "PSIV_RUNTIME_PACK".into(),
        default_sandbox_pack().into_os_string(),
    );
    env.insert("PSIV_SAVE_DIR".into(), save_dir.clone().into_os_string());
    env.insert(
        "PSIV_DEBUG_SHOT_SCHEDULE".into(),
        schedule_path.into_os_string(),
    );
    for (k, v) in extra_env {
        env.insert((*k).to_owned(), OsString::from(*v));
    }

    let receipt_path = receipt_dir.join("group-receipt.json");
    (root, receipt_dir, receipt_path, env)
}

#[test]
fn pre_step_capture_coinciding_ticks_single_readback_lossless_png_and_exact_receipt_schema() {
    let pack_hash_before = hash_directory_tree(&default_sandbox_pack()).unwrap();
    let root = unique_temp("field-multi");
    let receipt_dir = root.join("receipts");
    let save_dir = receipt_dir.join("group-saves");
    make_private_dir(&receipt_dir);
    make_private_dir(&save_dir);

    let canonical_dir = fs::canonicalize(&receipt_dir).unwrap();
    let shot_t1 = canonical_dir.join("pair1-t1.png");
    let state_t1 = canonical_dir.join("pair1-state.json");
    let shot_t25_a = canonical_dir.join("pair2a-t25.png");
    let state_t25_a = canonical_dir.join("pair2a-state.json");
    let shot_t25_b = canonical_dir.join("pair2b-t25.png");
    let state_t25_b = canonical_dir.join("pair2b-state.json");
    let shot_t40 = canonical_dir.join("pair3-t40.png");
    let state_t40 = canonical_dir.join("pair3-state.json");

    let schedule_path = canonical_dir.join("group-schedule.json");
    let schedule_json = json!([
        {"tick": 1, "shot": shot_t1.to_str().unwrap(), "state": state_t1.to_str().unwrap()},
        {"tick": 25, "shot": shot_t25_a.to_str().unwrap(), "state": state_t25_a.to_str().unwrap()},
        {"tick": 25, "shot": shot_t25_b.to_str().unwrap(), "state": state_t25_b.to_str().unwrap()},
        {"tick": 40, "shot": shot_t40.to_str().unwrap(), "state": state_t40.to_str().unwrap()},
    ]);
    fs::write(
        &schedule_path,
        serde_json::to_vec_pretty(&schedule_json).unwrap(),
    )
    .unwrap();

    let mut env = BTreeMap::new();
    env.insert(
        "PSIV_RUNTIME_PACK".into(),
        default_sandbox_pack().into_os_string(),
    );
    env.insert("PSIV_SAVE_DIR".into(), save_dir.into_os_string());
    env.insert(
        "PSIV_DEBUG_SHOT_SCHEDULE".into(),
        schedule_path.into_os_string(),
    );

    let receipt_path = canonical_dir.join("group-receipt.json");
    let plan = CapturePlan::prepare(&receipt_path, env_lookup_from(&env)).unwrap();
    let mut stepper = HarnessStepper::new(plan.selectors.clone(), plan.schedule.clone());
    let mut app = build_non_gpu_capture_app(&plan, &stepper);

    // Strict software Renderer must be structurally disabled on capture host.
    assert!(
        app.world()
            .resource::<PsivSessionResource>()
            .compose_expected_frame()
            .is_err()
    );
    assert!(
        app.world_mut()
            .resource_mut::<PsivSessionResource>()
            .compose_warm_frame()
            .is_err()
    );

    let mut readback_calls = 0usize;
    let receipt = run_plan_loop(
        &plan,
        &mut stepper,
        &mut app,
        lavapipe_receipt(),
        |app| {
            readback_calls += 1;
            non_gpu_live_plane_rgb24(app)
        },
        true,
    )
    .expect("capture succeeds");

    // Long empty stretches skipped: only 3 unique capture ticks -> 3 syncs & 3 readbacks.
    assert_eq!(readback_calls, 3);
    assert_eq!(receipt.readbacks, 3);
    assert_eq!(
        app.world()
            .resource::<LivePlanesResource>()
            .counters()
            .sync_passes,
        3
    );
    assert_eq!(receipt.backend, CAPTURE_BACKEND);
    assert_eq!(receipt.path, CAPTURE_PATH);
    assert_eq!(receipt.captures.len(), 4);
    assert_eq!(
        receipt.captures.iter().map(|c| c.tick).collect::<Vec<_>>(),
        vec![1, 25, 25, 40]
    );

    // Coinciding tick 25 entries share identical RGB hash, PNG bytes, and state JSON.
    assert_eq!(
        receipt.captures[1].rgb_sha256,
        receipt.captures[2].rgb_sha256
    );
    assert_eq!(
        fs::read(&shot_t25_a).unwrap(),
        fs::read(&shot_t25_b).unwrap()
    );
    assert_eq!(
        fs::read(&state_t25_a).unwrap(),
        fs::read(&state_t25_b).unwrap()
    );

    // Every PNG decodes losslessly as 320x224 RGB24 matching rgb_sha256, and every
    // state dump proves pre-step capture timing (tick == T, main_frame_count == T - 1).
    for entry in &receipt.captures {
        assert_eq!(entry.rgb_sha256.len(), 64);
        assert!(
            entry
                .rgb_sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        );
        let png_bytes = fs::read(&entry.shot).unwrap();
        let decoded = psiv_pack::png::decode(&png_bytes).expect("valid lossless PNG");
        assert_eq!(decoded.width, WIDTH);
        assert_eq!(decoded.height, HEIGHT);
        assert_eq!(decoded.colour, 2);
        assert_eq!(sha256_hex(&decoded.pixels), entry.rgb_sha256);

        let state_path = entry.state.as_deref().expect("field state path present");
        let state_val: Value =
            serde_json::from_slice(&fs::read(state_path).unwrap()).expect("valid state JSON");
        assert_eq!(state_val["tick"].as_u64(), Some(entry.tick));
        assert_eq!(
            state_val["main_frame_count"].as_u64(),
            Some(entry.tick - 1),
            "pre-step capture before tick T must observe post-(T-1) runtime"
        );
    }

    // Exact signature JSON keys on disk (no extra or missing keys).
    let raw_receipt: Value =
        serde_json::from_slice(&fs::read(&receipt_path).unwrap()).expect("parse receipt JSON");
    let top_keys: BTreeSet<&str> = raw_receipt
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        top_keys,
        BTreeSet::from(["adapter", "backend", "captures", "path", "readbacks"])
    );
    for item in raw_receipt["captures"].as_array().unwrap() {
        let item_keys: BTreeSet<&str> = item
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            item_keys,
            BTreeSet::from(["rgb_sha256", "shot", "state", "tick"])
        );
    }
    let parsed: CaptureReceipt = serde_json::from_value(raw_receipt).unwrap();
    assert_eq!(parsed, receipt);

    assert_eq!(
        hash_directory_tree(&default_sandbox_pack()).unwrap(),
        pack_hash_before
    );
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn title_capture_stays_on_title_and_emits_null_state_without_writing_state_file() {
    let root = unique_temp("title-shot");
    let receipt_dir = root.join("receipts");
    let save_dir = receipt_dir.join("title-saves");
    make_private_dir(&receipt_dir);
    make_private_dir(&save_dir);
    let canonical_dir = fs::canonicalize(&receipt_dir).unwrap();

    let shot_path = canonical_dir.join("title-t2.png");
    let state_path = canonical_dir.join("title-state.json");
    let schedule_path = canonical_dir.join("title-schedule.json");
    fs::write(
        &schedule_path,
        serde_json::to_vec_pretty(&json!([
            {"tick": 2, "shot": shot_path.to_str().unwrap(), "state": state_path.to_str().unwrap()}
        ]))
        .unwrap(),
    )
    .unwrap();

    let mut env = BTreeMap::new();
    env.insert(
        "PSIV_RUNTIME_PACK".into(),
        default_sandbox_pack().into_os_string(),
    );
    env.insert("PSIV_SAVE_DIR".into(), save_dir.into_os_string());
    env.insert(
        "PSIV_DEBUG_SHOT_SCHEDULE".into(),
        schedule_path.into_os_string(),
    );
    env.insert("PSIV_DEBUG_TITLE_SHOT".into(), OsString::from("1"));

    let receipt_path = canonical_dir.join("title-receipt.json");
    let plan = CapturePlan::prepare(&receipt_path, env_lookup_from(&env)).unwrap();
    let mut stepper = HarnessStepper::new(plan.selectors.clone(), plan.schedule.clone());
    let mut app = build_non_gpu_capture_app(&plan, &stepper);

    assert!(
        app.world()
            .resource::<PsivSessionResource>()
            .session()
            .title()
            .is_some(),
        "PSIV_DEBUG_TITLE_SHOT=1 must keep session on Title"
    );

    let receipt = run_plan_loop(
        &plan,
        &mut stepper,
        &mut app,
        lavapipe_receipt(),
        non_gpu_live_plane_rgb24,
        true,
    )
    .expect("title capture succeeds");

    assert_eq!(receipt.readbacks, 1);
    assert_eq!(receipt.captures.len(), 1);
    assert_eq!(receipt.captures[0].tick, 2);
    assert_eq!(receipt.captures[0].state, None);
    assert!(shot_path.is_file());
    assert!(
        !state_path.exists(),
        "title captures do not emit state dumps"
    );

    let encoded = fs::read(&shot_path).unwrap();
    let decoded = psiv_pack::png::decode(&encoded).unwrap();
    assert_eq!(
        (decoded.width, decoded.height, decoded.colour),
        (WIDTH, HEIGHT, 2)
    );
    assert_eq!(sha256_hex(&decoded.pixels), receipt.captures[0].rgb_sha256);

    let raw: Value = serde_json::from_slice(&fs::read(&receipt_path).unwrap()).unwrap();
    assert!(raw["captures"][0]["state"].is_null());

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn camp_selector_derives_debug_camp_receipt_pin_and_neutral_style() {
    let root = unique_temp("camp-pin");
    let receipt_dir = root.join("receipts");
    let save_dir = receipt_dir.join("camp-saves");
    make_private_dir(&receipt_dir);
    make_private_dir(&save_dir);
    let canonical_dir = fs::canonicalize(&receipt_dir).unwrap();
    let shot = canonical_dir.join("camp-t1.png");
    let schedule = canonical_dir.join("camp-schedule.json");
    fs::write(
        &schedule,
        serde_json::to_vec_pretty(&json!([{"tick": 1, "shot": shot.to_str().unwrap()}])).unwrap(),
    )
    .unwrap();

    let mut env = BTreeMap::new();
    env.insert(
        "PSIV_RUNTIME_PACK".into(),
        default_sandbox_pack().into_os_string(),
    );
    env.insert("PSIV_SAVE_DIR".into(), save_dir.into_os_string());
    env.insert("PSIV_DEBUG_SHOT_SCHEDULE".into(), schedule.into_os_string());
    env.insert("PSIV_DEBUG_CAMP".into(), OsString::from("1"));

    let plan = CapturePlan::prepare(
        &canonical_dir.join("camp-receipt.json"),
        env_lookup_from(&env),
    )
    .unwrap();
    let stepper = HarnessStepper::new(plan.selectors.clone(), plan.schedule.clone());
    assert_eq!(
        stepper.render_options().debug_camp_receipt,
        Some(DebugCampReceiptPin::tape_22())
    );
    assert_eq!(
        stepper.render_options().style,
        psiv_frame::display::PresentationStyle::Retail
    );
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn opening_probe_conflicts_are_refused_before_capture_side_effects() {
    let root = unique_temp("opening-probe-conflicts");
    let receipt_dir = root.join("receipts");
    make_private_dir(&receipt_dir);
    let canonical_dir = fs::canonicalize(&receipt_dir).unwrap();
    let save_dir = canonical_dir.join("opening-saves");
    make_private_dir(&save_dir);
    let shot_path = canonical_dir.join("opening-t3360.png");
    let state_path = canonical_dir.join("opening-t3360.json");
    let schedule_path = canonical_dir.join("opening-schedule.json");
    fs::write(
        &schedule_path,
        serde_json::to_vec_pretty(&json!([{
            "tick": 3360,
            "shot": shot_path.to_str().unwrap(),
            "state": state_path.to_str().unwrap(),
        }]))
        .unwrap(),
    )
    .unwrap();
    let base_env = |extra: &[(&str, &str)]| {
        let mut env = BTreeMap::new();
        env.insert(
            "PSIV_RUNTIME_PACK".into(),
            default_sandbox_pack().into_os_string(),
        );
        env.insert("PSIV_SAVE_DIR".into(), save_dir.clone().into_os_string());
        env.insert(
            "PSIV_DEBUG_SHOT_SCHEDULE".into(),
            schedule_path.clone().into_os_string(),
        );
        env.insert("PSIV_DEBUG_TITLE_SHOT".into(), "1".into());
        env.insert("PSIV_DEBUG_TITLE_AUTOSTART".into(), "1".into());
        env.insert("PSIV_DEBUG_AUTOCLOSE_SCENE".into(), "1".into());
        for &(key, value) in extra {
            env.insert(key.to_owned(), OsString::from(value));
        }
        env
    };
    let receipt_path = canonical_dir.join("opening-receipt.json");
    let valid = base_env(&[("PSIV_DEBUG_OPENING_INPUT", "up")]);
    let plan = CapturePlan::prepare(&receipt_path, env_lookup_from(&valid))
        .expect("valid opening probe capture plan");
    assert_eq!(
        plan.selectors.input_probe(),
        Ok(Some(InputProbe::OpeningUp))
    );

    let mut invalid = base_env(&[]);
    invalid.insert("PSIV_DEBUG_OPENING_INPUT".into(), "sideways".into());
    let error = CapturePlan::prepare(&receipt_path, env_lookup_from(&invalid)).unwrap_err();
    assert!(error.contains("input probe refused"), "{error}");

    let mut missing_autostart = base_env(&[("PSIV_DEBUG_OPENING_INPUT", "up")]);
    missing_autostart.remove("PSIV_DEBUG_TITLE_AUTOSTART");
    let error =
        CapturePlan::prepare(&receipt_path, env_lookup_from(&missing_autostart)).unwrap_err();
    assert!(error.contains("PSIV_DEBUG_TITLE_AUTOSTART"), "{error}");

    let retail_pace = base_env(&[
        ("PSIV_DEBUG_OPENING_INPUT", "up"),
        ("PSIV_DEBUG_RETAIL_PACE", "1"),
    ]);
    let error = CapturePlan::prepare(&receipt_path, env_lookup_from(&retail_pace)).unwrap_err();
    assert!(error.contains("PSIV_DEBUG_RETAIL_PACE"), "{error}");

    assert!(!receipt_path.exists());
    assert!(!shot_path.exists());
    assert!(!state_path.exists());
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn opening_probe_plan_loop_delivers_up_to_the_field_and_idle_control_stays() {
    let root = unique_temp("opening-plan-loop");
    let receipt_dir = root.join("receipts");
    make_private_dir(&receipt_dir);
    let canonical_dir = fs::canonicalize(&receipt_dir).unwrap();

    let run = |label: &str, enable_probe: bool| -> Value {
        let save_dir = canonical_dir.join(format!("{label}-saves"));
        make_private_dir(&save_dir);
        let shot_path = canonical_dir.join(format!("{label}-t3360.png"));
        let state_path = canonical_dir.join(format!("{label}-t3360.json"));
        let schedule_path = canonical_dir.join(format!("{label}-schedule.json"));
        fs::write(
            &schedule_path,
            serde_json::to_vec_pretty(&json!([{
                "tick": 3360,
                "shot": shot_path.to_str().unwrap(),
                "state": state_path.to_str().unwrap(),
            }]))
            .unwrap(),
        )
        .unwrap();
        let mut env = BTreeMap::new();
        env.insert(
            "PSIV_RUNTIME_PACK".into(),
            default_sandbox_pack().into_os_string(),
        );
        env.insert("PSIV_SAVE_DIR".into(), save_dir.into_os_string());
        env.insert(
            "PSIV_DEBUG_SHOT_SCHEDULE".into(),
            schedule_path.into_os_string(),
        );
        env.insert("PSIV_DEBUG_TITLE_SHOT".into(), "1".into());
        env.insert("PSIV_DEBUG_TITLE_AUTOSTART".into(), "1".into());
        env.insert("PSIV_DEBUG_AUTOCLOSE_SCENE".into(), "1".into());
        if enable_probe {
            env.insert("PSIV_DEBUG_OPENING_INPUT".into(), "up".into());
        }
        let receipt_path = canonical_dir.join(format!("{label}-receipt.json"));
        let plan = CapturePlan::prepare(&receipt_path, env_lookup_from(&env))
            .expect("opening capture plan prepares");
        let probe = plan
            .selectors
            .input_probe()
            .expect("opening selectors validate");
        assert_eq!(probe, enable_probe.then_some(InputProbe::OpeningUp));
        let mut stepper = HarnessStepper::new(plan.selectors.clone(), plan.schedule.clone());
        let mut app = build_non_gpu_capture_app(&plan, &stepper);
        let receipt = run_plan_loop(
            &plan,
            &mut stepper,
            &mut app,
            lavapipe_receipt(),
            non_gpu_live_plane_rgb24,
            true,
        )
        .expect("opening capture succeeds");
        assert_eq!(receipt.captures.len(), 1);
        assert_eq!(receipt.captures[0].tick, 3360);
        assert!(shot_path.is_file());
        serde_json::from_slice(&fs::read(&state_path).expect("state file")).expect("state JSON")
    };

    let probed = run("probe", true);
    assert_eq!(probed["tick"], json!(3360));
    assert_eq!(probed["map"], json!(16));
    assert_eq!(probed["cell"], json!([10, 6]));
    assert_eq!(probed["scene_active"], json!(false));

    let idle = run("idle", false);
    assert_eq!(idle["tick"], json!(3360));
    assert_eq!(idle["map"], json!(16));
    assert_eq!(idle["cell"], json!([10, 7]));
    assert_eq!(idle["scene_active"], json!(false));

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn refuses_psiv_settings_and_bad_save_dir_before_side_effects() {
    let (root, receipt_dir, receipt_path, base_env) =
        setup_valid_fixture("neg-env", json!([{"tick": 1, "shot": "/placeholder"}]), &[]);
    let canonical_dir = fs::canonicalize(&receipt_dir).unwrap();
    let shot = canonical_dir.join("a-t1.png");
    let schedule_path = canonical_dir.join("group-schedule.json");
    fs::write(
        &schedule_path,
        serde_json::to_vec_pretty(&json!([{"tick": 1, "shot": shot.to_str().unwrap()}])).unwrap(),
    )
    .unwrap();

    // 1. PSIV_SETTINGS present (even empty) -> refused.
    for val in ["", "/tmp/custom-settings.json"] {
        let mut env = base_env.clone();
        env.insert("PSIV_SETTINGS".into(), OsString::from(val));
        let err = CapturePlan::prepare(&receipt_path, env_lookup_from(&env)).unwrap_err();
        assert!(err.contains("PSIV_SETTINGS"), "unexpected err: {err}");
    }

    // 2. Missing PSIV_SAVE_DIR -> refused.
    {
        let mut env = base_env.clone();
        env.remove("PSIV_SAVE_DIR");
        assert!(CapturePlan::prepare(&receipt_path, env_lookup_from(&env)).is_err());
    }

    // 3. Non-existent PSIV_SAVE_DIR -> refused without creating it.
    {
        let missing = canonical_dir.join("missing-saves");
        let mut env = base_env.clone();
        env.insert("PSIV_SAVE_DIR".into(), missing.clone().into_os_string());
        assert!(CapturePlan::prepare(&receipt_path, env_lookup_from(&env)).is_err());
        assert!(!missing.exists());
    }

    // 4. Non-empty PSIV_SAVE_DIR -> refused without modifying sentinel.
    {
        let nonempty = canonical_dir.join("nonempty-saves");
        make_private_dir(&nonempty);
        let sentinel = nonempty.join("slot_1.sram");
        fs::write(&sentinel, b"keep-save").unwrap();
        let mut env = base_env.clone();
        env.insert("PSIV_SAVE_DIR".into(), nonempty.into_os_string());
        assert!(CapturePlan::prepare(&receipt_path, env_lookup_from(&env)).is_err());
        assert_eq!(fs::read(&sentinel).unwrap(), b"keep-save");
    }

    // 5. External PSIV_SAVE_DIR (outside receipt parent) -> refused.
    {
        let external = root.join("external-saves");
        make_private_dir(&external);
        let mut env = base_env.clone();
        env.insert("PSIV_SAVE_DIR".into(), external.into_os_string());
        assert!(CapturePlan::prepare(&receipt_path, env_lookup_from(&env)).is_err());
    }

    // 6. PSIV_SAVE_DIR equal to receipt parent -> refused.
    {
        let mut env = base_env.clone();
        env.insert(
            "PSIV_SAVE_DIR".into(),
            canonical_dir.clone().into_os_string(),
        );
        assert!(CapturePlan::prepare(&receipt_path, env_lookup_from(&env)).is_err());
    }

    // 7. Non-private PSIV_SAVE_DIR (0755) -> refused on Unix.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let world_dir = canonical_dir.join("world-saves");
        fs::create_dir(&world_dir).unwrap();
        fs::set_permissions(&world_dir, fs::Permissions::from_mode(0o755)).unwrap();
        let mut env = base_env.clone();
        env.insert("PSIV_SAVE_DIR".into(), world_dir.into_os_string());
        assert!(CapturePlan::prepare(&receipt_path, env_lookup_from(&env)).is_err());
    }

    // 8. Symlink PSIV_SAVE_DIR -> refused on Unix.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let target = root.join("symlink-save-target");
        make_private_dir(&target);
        let link = canonical_dir.join("link-saves");
        symlink(&target, &link).unwrap();
        let mut env = base_env.clone();
        env.insert("PSIV_SAVE_DIR".into(), link.into_os_string());
        assert!(CapturePlan::prepare(&receipt_path, env_lookup_from(&env)).is_err());
    }

    assert!(!receipt_path.exists());
    assert!(!shot.exists());
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn refuses_overlaps_symlinks_duplicates_external_writes_and_bad_schedules() {
    let root = unique_temp("neg-paths");
    let synth_pack = root.join("pack");
    let receipt_dir = root.join("receipts");
    let save_dir = receipt_dir.join("saves");
    let outside = root.join("outside");
    let sub_dir = receipt_dir.join("sub");
    make_private_dir(&synth_pack);
    fs::write(synth_pack.join("manifest.json"), b"{}").unwrap();
    make_private_dir(&receipt_dir);
    make_private_dir(&save_dir);
    make_private_dir(&outside);
    make_private_dir(&sub_dir);

    let canonical_pack = fs::canonicalize(&synth_pack).unwrap();
    let canonical_dir = fs::canonicalize(&receipt_dir).unwrap();
    let canonical_outside = fs::canonicalize(&outside).unwrap();
    let canonical_sub = fs::canonicalize(&sub_dir).unwrap();
    let receipt_path = canonical_dir.join("out-receipt.json");
    let schedule_path = canonical_dir.join("schedule.json");

    let base_env = |sched: &Path| {
        let mut env = BTreeMap::new();
        env.insert(
            "PSIV_RUNTIME_PACK".into(),
            canonical_pack.clone().into_os_string(),
        );
        env.insert("PSIV_SAVE_DIR".into(), save_dir.clone().into_os_string());
        env.insert(
            "PSIV_DEBUG_SHOT_SCHEDULE".into(),
            sched.as_os_str().to_os_string(),
        );
        env
    };

    let write_sched = |val: &Value| {
        fs::write(&schedule_path, serde_json::to_vec_pretty(val).unwrap()).unwrap();
    };

    // Tick 0 refused.
    write_sched(&json!([{"tick": 0, "shot": canonical_dir.join("z.png").to_str().unwrap()}]));
    assert!(
        CapturePlan::prepare(&receipt_path, env_lookup_from(&base_env(&schedule_path))).is_err()
    );

    // Relative shot path refused.
    write_sched(&json!([{"tick": 1, "shot": "rel.png"}]));
    assert!(
        CapturePlan::prepare(&receipt_path, env_lookup_from(&base_env(&schedule_path))).is_err()
    );

    // External shot path refused.
    write_sched(
        &json!([{"tick": 1, "shot": canonical_outside.join("escape.png").to_str().unwrap()}]),
    );
    assert!(
        CapturePlan::prepare(&receipt_path, env_lookup_from(&base_env(&schedule_path))).is_err()
    );

    // Subdirectory shot path (not direct child) refused.
    write_sched(&json!([{"tick": 1, "shot": canonical_sub.join("nested.png").to_str().unwrap()}]));
    assert!(
        CapturePlan::prepare(&receipt_path, env_lookup_from(&base_env(&schedule_path))).is_err()
    );

    // Parent traversal (`..`) refused.
    let traversal = format!("{}/sub/../escape.png", canonical_dir.display());
    write_sched(&json!([{"tick": 1, "shot": traversal}]));
    assert!(
        CapturePlan::prepare(&receipt_path, env_lookup_from(&base_env(&schedule_path))).is_err()
    );

    // Shot colliding with --receipt refused.
    write_sched(&json!([{"tick": 1, "shot": receipt_path.to_str().unwrap()}]));
    assert!(
        CapturePlan::prepare(&receipt_path, env_lookup_from(&base_env(&schedule_path))).is_err()
    );

    // State colliding with --receipt refused.
    write_sched(&json!([{
        "tick": 1,
        "shot": canonical_dir.join("ok.png").to_str().unwrap(),
        "state": receipt_path.to_str().unwrap(),
    }]));
    assert!(
        CapturePlan::prepare(&receipt_path, env_lookup_from(&base_env(&schedule_path))).is_err()
    );

    // Duplicate canonical output (double-slash alias and shot == state) refused.
    let dup_a = canonical_dir.join("dup.png");
    let dup_b = format!("{}//dup.png", canonical_dir.display());
    write_sched(&json!([
        {"tick": 1, "shot": dup_a.to_str().unwrap()},
        {"tick": 2, "shot": dup_b},
    ]));
    assert!(
        CapturePlan::prepare(&receipt_path, env_lookup_from(&base_env(&schedule_path))).is_err()
    );
    write_sched(&json!([{
        "tick": 1,
        "shot": dup_a.to_str().unwrap(),
        "state": dup_a.to_str().unwrap(),
    }]));
    assert!(
        CapturePlan::prepare(&receipt_path, env_lookup_from(&base_env(&schedule_path))).is_err()
    );

    // Pre-existing shot file refused without modifying sentinel.
    let existing_shot = canonical_dir.join("existing.png");
    fs::write(&existing_shot, b"sentinel").unwrap();
    write_sched(&json!([{"tick": 1, "shot": existing_shot.to_str().unwrap()}]));
    assert!(
        CapturePlan::prepare(&receipt_path, env_lookup_from(&base_env(&schedule_path))).is_err()
    );
    assert_eq!(fs::read(&existing_shot).unwrap(), b"sentinel");

    // Pre-existing receipt file refused without modifying sentinel.
    let existing_receipt = canonical_dir.join("preexisting-receipt.json");
    fs::write(&existing_receipt, b"keep-receipt").unwrap();
    write_sched(&json!([{"tick": 1, "shot": canonical_dir.join("fresh.png").to_str().unwrap()}]));
    assert!(
        CapturePlan::prepare(
            &existing_receipt,
            env_lookup_from(&base_env(&schedule_path))
        )
        .is_err()
    );
    assert_eq!(fs::read(&existing_receipt).unwrap(), b"keep-receipt");

    // Receipt parent overlapping pack (inside pack, exact pack, parent of pack) refused.
    for bad_receipt in [
        canonical_pack.join("receipt.json"),
        root.join("receipt.json"),
    ] {
        assert!(
            CapturePlan::prepare(&bad_receipt, env_lookup_from(&base_env(&schedule_path))).is_err()
        );
    }

    // Invalid PSIV_DEBUG_EVENT_FRAME (<30 or non-decimal) and PSIV_LOAD_SLOT refused.
    for (key, val) in [
        ("PSIV_DEBUG_EVENT_FRAME", "29"),
        ("PSIV_DEBUG_EVENT_FRAME", "abc"),
        ("PSIV_LOAD_SLOT", "4"),
    ] {
        let mut env = base_env(&schedule_path);
        env.insert(key.into(), OsString::from(val));
        assert!(CapturePlan::prepare(&receipt_path, env_lookup_from(&env)).is_err());
    }

    // Symlink tests on Unix: symlink receipt parent, dangling symlink output, symlink schedule.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;

        let link_parent = root.join("link-receipts");
        symlink(&canonical_dir, &link_parent).unwrap();
        assert!(
            CapturePlan::prepare(
                &link_parent.join("r.json"),
                env_lookup_from(&base_env(&schedule_path))
            )
            .is_err()
        );

        let dangling_shot = canonical_dir.join("dangling.png");
        symlink(canonical_outside.join("never"), &dangling_shot).unwrap();
        write_sched(&json!([{"tick": 1, "shot": dangling_shot.to_str().unwrap()}]));
        assert!(
            CapturePlan::prepare(&receipt_path, env_lookup_from(&base_env(&schedule_path)))
                .is_err()
        );

        let link_sched = canonical_dir.join("link-schedule.json");
        write_sched(
            &json!([{"tick": 1, "shot": canonical_dir.join("clean.png").to_str().unwrap()}]),
        );
        symlink(&schedule_path, &link_sched).unwrap();
        assert!(
            CapturePlan::prepare(&receipt_path, env_lookup_from(&base_env(&link_sched))).is_err()
        );
    }

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn refuses_non_software_vulkan_adapter_and_readback_failure_without_publishing_receipt() {
    let root = unique_temp("neg-runtime");
    let receipt_dir = root.join("receipts");
    let save_dir = receipt_dir.join("saves");
    make_private_dir(&receipt_dir);
    make_private_dir(&save_dir);
    let canonical_dir = fs::canonicalize(&receipt_dir).unwrap();

    let shot_path = canonical_dir.join("a-t1.png");
    let schedule_path = canonical_dir.join("schedule.json");
    fs::write(
        &schedule_path,
        serde_json::to_vec_pretty(&json!([{"tick": 1, "shot": shot_path.to_str().unwrap()}]))
            .unwrap(),
    )
    .unwrap();

    let mut env = BTreeMap::new();
    env.insert(
        "PSIV_RUNTIME_PACK".into(),
        default_sandbox_pack().into_os_string(),
    );
    env.insert("PSIV_SAVE_DIR".into(), save_dir.into_os_string());
    env.insert(
        "PSIV_DEBUG_SHOT_SCHEDULE".into(),
        schedule_path.into_os_string(),
    );

    let receipt_path = canonical_dir.join("out-receipt.json");
    let plan = CapturePlan::prepare(&receipt_path, env_lookup_from(&env)).unwrap();

    // 1. Hardware GPU adapter receipt must be refused before any capture or receipt write.
    let mut stepper = HarnessStepper::new(plan.selectors.clone(), plan.schedule.clone());
    let mut app = build_non_gpu_capture_app(&plan, &stepper);
    let hardware_adapter = AdapterReceipt {
        name: "Hardware GPU".into(),
        backend: AdapterBackend::Vulkan,
        device_type: AdapterDeviceType::DiscreteGpu,
        driver: "radv".into(),
        driver_info: "Mesa".into(),
    };
    assert!(
        run_plan_loop(
            &plan,
            &mut stepper,
            &mut app,
            hardware_adapter,
            non_gpu_live_plane_rgb24,
            true,
        )
        .is_err()
    );
    assert!(!receipt_path.exists());
    assert!(!shot_path.exists());

    // 2. Readback error must fail closed without publishing receipt or shot.
    let mut stepper2 = HarnessStepper::new(plan.selectors.clone(), plan.schedule.clone());
    let mut app2 = build_non_gpu_capture_app(&plan, &stepper2);
    assert!(
        run_plan_loop(
            &plan,
            &mut stepper2,
            &mut app2,
            lavapipe_receipt(),
            |_| Err("simulated GPU readback failure".into()),
            true,
        )
        .is_err()
    );
    assert!(!receipt_path.exists());
    assert!(!shot_path.exists());

    fs::remove_dir_all(&root).unwrap();
}

mod paths;
mod save;
