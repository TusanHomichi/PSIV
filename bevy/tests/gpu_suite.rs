//! Software-Vulkan (lavapipe) GPU integration tests exercising the real
//! `psiv-bevy-preview` executable (`CARGO_BIN_EXE_psiv-bevy-preview`) and its
//! distinct-process SAVE -> CONTINUE persistence and mutation controls.
//!
//! Run on a warm host with `VK_DRIVER_FILES=.../lvp_icd.x86_64.json` and
//! `cargo test --offline -- --ignored`.

#[path = "gpu_suite/continue_resave.rs"]
mod continue_resave;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use psiv_bevy_preview::controls::{
    ContinueExpectation, ContinueReaderReceipt, MUTATIONS_RECEIPT_FILE, READER_RECEIPT_FILE,
    ROUNDTRIP_RECEIPT_FILE, SaveContinueRoundtripReceipt, SaveMutationsReceipt, SuiteReceipt,
    default_sandbox_pack, read_json_receipt, run_verify_all_with_exe, verify_continue_invariants,
    verify_post_walk_invariants,
};

fn bin() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_psiv-bevy-preview"))
}

fn unique_temp(label: &str) -> PathBuf {
    fs::canonicalize(std::env::temp_dir())
        .unwrap()
        .join(format!(
            "psiv-bevy-gpu-suite-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system clock")
                .as_nanos()
        ))
}

fn exact_reader(out: &Path) -> Command {
    let mut cmd = Command::new(bin());
    cmd.arg("--pack")
        .arg(default_sandbox_pack())
        .arg("--scratch")
        .arg(out)
        .args(["continue-reader", "--expect", "load-exact"]);
    cmd
}

#[test]
fn exact_reader_requires_a_source_before_creating_scratch() {
    let out = unique_temp("missing-exact-source");
    let result = exact_reader(&out).output().unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("requires --seed-slot-0"));
    assert!(!out.exists());
}

#[test]
#[ignore = "requires software Vulkan (lavapipe) ICD on warm host"]
fn exact_reader_checks_every_map_pixel_in_a_small_room() {
    // The sandbox hall occupies only 192x160 of the 320x224 viewport.
    let pack = default_sandbox_pack();
    let data = psiv_data::GameData::load(&pack).unwrap();
    let battles = psiv_data::BattleFiles::load(&pack).unwrap();
    let field = psiv_runtime::Session::start(data.clone())
        .with_battles(battles.clone())
        .field()
        .unwrap();
    let mut save = psiv_core::RetailSlot::from_bytes(&field.snapshot_sram_bytes().unwrap(), 0)
        .unwrap()
        .decode()
        .unwrap();
    save.location.map_index = 0x011;
    save.location.char_x = 6 * 16;
    save.location.char_y = 5 * 16;
    let hall = psiv_runtime::Session::start(data)
        .with_battles(battles)
        .from_save(save)
        .unwrap();
    let original = hall.snapshot_sram_bytes().unwrap();
    let root = unique_temp("exact-hall");
    fs::create_dir(&root).unwrap();
    psiv_bevy_preview::isolation::set_dir_private_mode(&root).unwrap();
    let source = root.join("hall.sram");
    fs::write(&source, &original).unwrap();
    let out = root.join("read");
    let result = exact_reader(&out)
        .arg("--seed-slot-0")
        .arg(&source)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let reader: ContinueReaderReceipt = read_json_receipt(&out.join(READER_RECEIPT_FILE)).unwrap();
    assert_eq!(reader.expectation, ContinueExpectation::LoadExact);
    let loaded = reader.loaded_state.unwrap();
    assert_eq!(loaded.map_id, 0x011);
    assert_eq!(loaded.cell, [6, 5]);
    assert_eq!(Some(loaded.slot_bytes_sha256), reader.seeded_sha256);
    assert!(reader.loaded_rgb_sha256.is_some() && reader.walked_state.is_none());
    assert_eq!(fs::read(&source).unwrap(), original);
    fs::remove_dir_all(&root).unwrap();
}

fn check_exact_reader(root: &Path, roundtrip: &SaveContinueRoundtripReceipt) {
    let original = fs::read(&roundtrip.writer.slot_file).unwrap();
    let out = root.join("continued-exact");
    let result = exact_reader(&out)
        .arg("--seed-slot-0")
        .arg(&roundtrip.writer.slot_file)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let reader: ContinueReaderReceipt = read_json_receipt(&out.join(READER_RECEIPT_FILE)).unwrap();
    assert_ne!(reader.pid, roundtrip.writer.pid);
    assert_eq!(reader.expectation, ContinueExpectation::LoadExact);
    assert_eq!(reader.pack_sha256, roundtrip.writer.pack_sha256);
    assert_eq!(reader.loaded_rgb_sha256, roundtrip.reader.loaded_rgb_sha256);
    assert_eq!(reader.loaded_state, roundtrip.reader.loaded_state);
    assert_eq!(
        reader.loaded_state.unwrap().slot_bytes_sha256,
        roundtrip.writer.disk_sha256
    );
    assert!(reader.walked_state.is_none() && reader.walked_rgb_sha256.is_none());
    assert_eq!(fs::read(&roundtrip.writer.slot_file).unwrap(), original);

    // Re-encoding the decoded payload alone omits the native dungeon-exit
    // metadata. The title still loads it, but a byte-exact check must fail.
    let slot = psiv_core::RetailSlot::from_bytes(&original, 0).unwrap();
    let input = psiv_core::RetailSlot::encode(&slot.decode().unwrap(), 0).unwrap();
    assert!(slot.dungeon_exit().is_some() && input.dungeon_exit().is_none());
    let source = root.join("payload-only.sram");
    fs::write(&source, input.as_bytes()).unwrap();
    let out = root.join("reject-normalized");
    let result = exact_reader(&out)
        .arg("--seed-slot-0")
        .arg(&source)
        .output()
        .unwrap();
    assert!(!result.status.success());
    let error = String::from_utf8_lossy(&result.stderr);
    assert!(
        error.contains("did not reproduce slot 1 byte for byte"),
        "{error}"
    );
    assert!(!out.join(READER_RECEIPT_FILE).exists());
    assert_eq!(fs::read(source).unwrap(), input.as_bytes());
}

#[test]
#[ignore = "requires software Vulkan (lavapipe) ICD on warm host"]
fn verify_all_controls_under_lavapipe() {
    let out = unique_temp("cli-verify-all");
    let output = Command::new(bin())
        .arg("--pack")
        .arg(default_sandbox_pack())
        .arg("--scratch")
        .arg(&out)
        .arg("verify-all")
        .output()
        .expect("spawn psiv-bevy-preview verify-all");

    assert!(
        output.status.success(),
        "verify-all failed (status={}):\nstdout:\n{}\nstderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let receipt: SuiteReceipt =
        read_json_receipt(&out.join("receipt.json")).expect("read typed SuiteReceipt");
    receipt
        .adapter
        .verify(kit_bevy_host::AdapterPolicy::SoftwareVulkan)
        .expect("software Vulkan adapter");
    assert!(
        receipt.all_passed,
        "expected all controls to pass: {receipt:?}"
    );
    assert_eq!(receipt.verdicts.len(), 13);
    assert!(receipt.verdicts.iter().all(|v| v.passed));
    assert!(
        receipt
            .verdicts
            .iter()
            .any(|v| v.name == "cache-lifecycle" && v.passed)
    );
    assert!(
        receipt
            .verdicts
            .iter()
            .any(|v| v.name == "live-planes-flow" && v.passed)
    );
    assert!(
        receipt
            .verdicts
            .iter()
            .any(|v| v.name == "neg-stale-observation" && v.passed)
    );
    assert!(
        receipt
            .verdicts
            .iter()
            .any(|v| v.name == "neg-live-planes-errors" && v.passed)
    );

    let roundtrip: SaveContinueRoundtripReceipt =
        read_json_receipt(&out.join("pos-save-continue").join(ROUNDTRIP_RECEIPT_FILE))
            .expect("read typed SaveContinueRoundtripReceipt");
    assert_ne!(roundtrip.writer.pid, roundtrip.orchestrator_pid);
    assert_ne!(roundtrip.reader.pid, roundtrip.orchestrator_pid);
    assert_ne!(roundtrip.writer.pid, roundtrip.reader.pid);
    check_exact_reader(&out, &roundtrip);
    let loaded = roundtrip
        .reader
        .loaded_state
        .as_ref()
        .expect("reader loaded_state");
    let walked = roundtrip
        .reader
        .walked_state
        .as_ref()
        .expect("reader walked_state");
    verify_continue_invariants(&roundtrip.writer.saved_state, loaded).expect("continue invariants");
    verify_post_walk_invariants(loaded, walked, [11, 8], "Down").expect("post-walk invariants");

    let mutations: SaveMutationsReceipt =
        read_json_receipt(&out.join("neg-save-mutations").join(MUTATIONS_RECEIPT_FILE))
            .expect("read typed SaveMutationsReceipt");
    for reader in [
        &mutations.missing_reader,
        &mutations.corrupt_reader,
        &mutations.wrong_slot_reader,
    ] {
        assert_eq!(reader.title_window, "NoSave");
        assert_eq!(reader.title_slots, [false, false, false]);
        assert!(reader.loaded_state.is_none());
    }
    assert_ne!(mutations.corrupt_writer.pid, mutations.corrupt_reader.pid);
    assert_ne!(
        mutations.wrong_slot_writer.pid,
        mutations.wrong_slot_reader.pid
    );

    fs::remove_dir_all(&out).unwrap();
}

#[test]
#[ignore = "requires software Vulkan (lavapipe) ICD on warm host"]
fn verify_all_library_entrypoint_with_bin_exe_under_lavapipe() {
    let out = unique_temp("lib-verify-all");
    let receipt =
        run_verify_all_with_exe(bin(), &default_sandbox_pack(), &out).expect("verify-all suite");
    receipt
        .adapter
        .verify(kit_bevy_host::AdapterPolicy::SoftwareVulkan)
        .expect("software Vulkan adapter");
    assert!(receipt.all_passed);
    assert_eq!(receipt.verdicts.len(), 13);
    assert!(receipt.verdicts.iter().all(|v| v.passed));
    assert!(
        receipt
            .verdicts
            .iter()
            .any(|v| v.name == "cache-lifecycle" && v.passed)
    );
    assert!(
        receipt
            .verdicts
            .iter()
            .any(|v| v.name == "live-planes-flow" && v.passed)
    );
    assert!(
        receipt
            .verdicts
            .iter()
            .any(|v| v.name == "neg-stale-observation" && v.passed)
    );
    assert!(
        receipt
            .verdicts
            .iter()
            .any(|v| v.name == "neg-live-planes-errors" && v.passed)
    );
    fs::remove_dir_all(&out).unwrap();
}

#[test]
#[ignore = "requires a native platform graphics adapter"]
fn platform_sandbox_field_matches_software_at_boot_and_after_the_wipe() {
    use kit_bevy_host::{AdapterBackend, AdapterPolicy};
    use psiv_bevy_preview::bevy_host::verify_covered_rect_exact;
    use psiv_bevy_preview::session_host::{BootConfig, DisplayPath, FULL_RECT, PsivPreviewHost};

    let (policy, backend) = if cfg!(target_os = "macos") {
        (AdapterPolicy::Auto, AdapterBackend::Metal)
    } else if cfg!(windows) {
        (AdapterPolicy::PlatformFallback, AdapterBackend::Dx12)
    } else {
        (AdapterPolicy::PlatformFallback, AdapterBackend::Vulkan)
    };
    let scratch = unique_temp("platform field");
    let mut host = PsivPreviewHost::with_adapter(
        BootConfig {
            pack_dir: default_sandbox_pack(),
            scratch_dir: scratch.clone(),
            start_at_title: false,
            enable_battles: false,
            mount_battle_stage: false,
            attach_save_store: true,
            seed_slot_0: None,
            display_path: DisplayPath::LivePlanes,
        },
        policy,
    )
    .expect("boot platform host");
    let adapter = host.adapter_receipt();
    adapter.verify(policy).unwrap();
    assert_eq!(adapter.backend, backend, "{adapter:?}");
    println!("platform adapter {adapter:?}");

    let before = host.clock();
    let expected = host.software_frame().unwrap();
    let rgb = host.rgb24().unwrap();
    assert!(host.live_planes_snapshot().unwrap().field_visible);
    verify_covered_rect_exact(&expected, &rgb, FULL_RECT).unwrap();
    assert_eq!(before, host.clock());
    assert!(rgb.iter().all(|&channel| channel == 0), "initial cover");

    // The initial cover is black. A blank GPU target could pass that check alone.
    host.fast_step_n(&[], 24).unwrap();
    let idle = host.clock();
    let expected = host.software_frame().unwrap();
    let rgb = host.rgb24().unwrap();
    assert!(host.live_planes_snapshot().unwrap().field_visible);
    verify_covered_rect_exact(&expected, &rgb, FULL_RECT).unwrap();
    assert_ne!(rgb.iter().copied().max(), rgb.iter().copied().min());
    assert_eq!(idle, host.clock());
    host.paths().verify_all_untouched().unwrap();
    drop(host);
    fs::remove_dir_all(scratch).unwrap();
}
