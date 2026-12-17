//! Launchable synthetic positive and negative controls over the committed
//! zero-ROM MIT `packs/sandbox/` pack.
//!
//! Every control drives `PsivPreviewHost` exclusively through real Bevy
//! `KeyboardInput` edges, verifies bit-exact RGB24 GPU readback against cold
//! independent `psiv_frame::software::Renderer::compose_frame` expected frames,
//! enforces software-Vulkan adapter policy, verifies warm `RenderCaches`
//! persistence/invalidation and clock-free idempotent readback, and enforces
//! fail-closed refusals on unsupported modes, stale observations, save
//! mutations, and isolation violations.

mod camp;
mod continue_resave;
mod field_status;
mod flash_attack;
mod live_planes;
mod negative;
mod receipt;
mod save_flow;
mod seeded;

use std::path::{Path, PathBuf};

use bevy::prelude::KeyCode;
use psiv_frame::software::RenderResidency;
use psiv_frame::{HEIGHT, Rect, WIDTH};
use psiv_runtime::{Button, CampPage, TitlePhase, TitleWindow};

use crate::bevy_host::{HostTelemetry, verify_rgb24_exact};
use crate::isolation::{IsolatedRoot, sha256_hex};
use crate::keymap::primary_key;
use crate::session_host::{BootConfig, DisplayPath, FULL_RECT, PsivPreviewHost, SimClock};

pub use camp::{CampFixture, run_camp_fixture};
pub use continue_resave::{ResaveOptions, run_continue_resave};
pub use field_status::{StatusFixture, run_field_status};
pub use flash_attack::run_flash_attack;
pub use live_planes::{run_live_planes_flow, run_neg_live_planes_errors};
pub use negative::{
    run_neg_corrupted_readback, run_neg_existing_scratch, run_neg_no_store_save,
    run_neg_scratch_in_pack, run_neg_stale_observation, run_neg_unsupported_battle,
};
pub use receipt::{
    AdapterBackend, AdapterDeviceType, AdapterPolicy, AdapterReceipt, ContinueExpectation,
    ContinueReaderReceipt, ControlKind, ControlVerdict, SaveContinueRoundtripReceipt,
    SaveMutationsReceipt, SaveWriterReceipt, SavedStateReceipt, SuiteReceipt, direction_name,
    read_json_receipt, title_window_name, verify_continue_invariants, verify_post_walk_invariants,
    write_json_receipt,
};
pub use save_flow::{
    MUTATIONS_RECEIPT_FILE, READER_RECEIPT_FILE, ROUNDTRIP_RECEIPT_FILE, WRITER_RECEIPT_FILE,
    run_continue_reader, run_neg_save_mutations, run_neg_save_mutations_with_exe,
    run_save_continue_roundtrip, run_save_continue_roundtrip_with_exe, run_save_writer,
};

pub(crate) const SANDBOX_TOWN_MAP: u16 = 0x010;
pub(crate) const SANDBOX_HALL_MAP: u16 = 0x011;
pub(crate) const SANDBOX_HALL_RECT: Rect = Rect::new(0, 0, 192, 160);

/// Positive control 1: Title -> START -> SandboxTown field -> Guide NPC dialogue
/// through real keyboard edges, shared `Renderer` / observed field APIs, fast
/// stepping, bit-exact 1:1 nearest RGB24 readback, double-readback idempotence,
/// and flat ECS/Image telemetry.
///
/// # Errors
///
/// Returns an error if any state, pixel, clock, adapter, isolation, or telemetry
/// assertion fails.
pub fn run_title_field_dialogue(
    pack_dir: &Path,
    scratch_dir: &Path,
) -> Result<ControlVerdict, String> {
    let mut host = PsivPreviewHost::new(BootConfig {
        pack_dir: pack_dir.to_path_buf(),
        scratch_dir: scratch_dir.to_path_buf(),
        start_at_title: true,
        enable_battles: true,
        mount_battle_stage: false,
        attach_save_store: true,
        seed_slot_0: None,
        display_path: DisplayPath::StrictCompose,
    })?;
    host.adapter_receipt()
        .verify(AdapterPolicy::SoftwareVulkan)
        .map_err(|e| e.to_string())?;

    let base_telemetry = host.telemetry();

    // 1. Title screen (Sega -> Reveal -> PressStart -> Menu -> START) via real keyboard edges.
    let title_rgb = assert_idempotent_exact_readback(&mut host, "title-initial", true)?;
    let title_hash = sha256_hex(&title_rgb);

    // Press Enter on Sega -> Reveal (zero-lag single step!).
    host.step(&[primary_key(Button::Speak)])?;
    if host.session().title().map(|t| t.phase) != Some(TitlePhase::Reveal) {
        return Err("expected TitlePhase::Reveal on the same step as Speak press".into());
    }
    host.step(&[])?;
    host.step(&[primary_key(Button::Speak)])?;
    if host.session().title().map(|t| t.phase) != Some(TitlePhase::PressStart) {
        return Err("expected TitlePhase::PressStart after second Speak press".into());
    }
    host.step(&[])?;
    host.step(&[primary_key(Button::Speak)])?;
    let menu_view = host
        .session()
        .title()
        .ok_or_else(|| "expected TitlePhase::Menu".to_owned())?;
    if menu_view.phase != TitlePhase::Menu || menu_view.window != TitleWindow::NoSave {
        return Err(format!("unexpected title menu state: {menu_view:?}"));
    }
    let menu_rgb = assert_idempotent_exact_readback(&mut host, "title-menu", true)?;
    if menu_rgb == title_rgb {
        return Err("title menu pixels did not change from initial Sega frame".into());
    }

    // Confirm START -> SandboxTown (0x010) at (10, 7).
    host.step(&[])?;
    host.step(&[primary_key(Button::Speak)])?;
    host.step(&[])?;
    if host.session().title().is_some() {
        return Err("START did not leave Title".into());
    }
    if host.session().runtime().map_id().0 != SANDBOX_TOWN_MAP {
        return Err(format!(
            "expected SandboxTown (0x010), got {:#x}",
            host.session().runtime().map_id().0
        ));
    }

    // 2. Fast-step through the 18-tick GameStart fade without rendering.
    let uploads_before_fast = host.state().render_uploads();
    host.fast_step_n(&[], 24)?;
    if host.state().render_uploads() != uploads_before_fast {
        return Err("fast_step unexpectedly triggered a frame render/upload".into());
    }
    if host.presenter().display().transition().is_some() {
        return Err("GameStart fade did not clear after 24 neutral fast steps".into());
    }
    let field_rgb = assert_idempotent_exact_readback(&mut host, "sandbox-field-idle", true)?;

    // 3. Walk to (12, 7), face Guide NPC #1 at (12, 6), and open dialogue via real keyboard edges.
    walk_to_cell_fast(&mut host, 12, 7)?;
    pulse_fast(&mut host, Button::Up, 2, 2)?;
    pulse_fast(&mut host, Button::Speak, 2, 12)?;
    if !host.session().runtime().dialogue_open() {
        return Err("Guide NPC #1 dialogue did not open via Enter press".into());
    }
    let lines = host
        .session()
        .runtime()
        .dialogue_view()
        .map(|v| v.lines)
        .unwrap_or_default();
    let dialogue_rgb = assert_idempotent_exact_readback(&mut host, "sandbox-field-dialogue", true)?;
    if dialogue_rgb == field_rgb {
        return Err("dialogue frame pixels matched idle field pixels".into());
    }

    let end_telemetry = host.telemetry();
    assert_flat_telemetry(base_telemetry, end_telemetry)?;
    host.paths().verify_all_untouched()?;

    Ok(ControlVerdict {
        name: "title-to-field-dialogue".into(),
        kind: ControlKind::Positive,
        passed: true,
        detail: format!(
            "title_sha256={} field_sha256={} dialogue_sha256={} lines={lines:?} entities={} images={}",
            &title_hash[..12],
            &sha256_hex(&field_rgb)[..12],
            &sha256_hex(&dialogue_rgb)[..12],
            end_telemetry.spawned_entities,
            end_telemetry.image_assets,
        ),
    })
}

/// Positive control 2: Proves `fast_step` (sim-only, no render) followed by
/// `rgb24()` yields bit-identical pixels, clocks, full SRAM state, and NPC
/// dialogue to dense `step()` every frame across both directional holds and
/// discrete button edges.
///
/// # Errors
///
/// Returns an error before any write if `scratch_root` violates isolation, or
/// if clocks, cells, facing, dialogue, SRAM bytes, or RGB24 pixels diverge.
pub fn run_fast_vs_dense_equivalence(
    pack_dir: &Path,
    scratch_root: &Path,
) -> Result<ControlVerdict, String> {
    let root = IsolatedRoot::create(pack_dir, scratch_root)?;
    let mut dense = PsivPreviewHost::new(BootConfig {
        pack_dir: root.pack_dir().to_path_buf(),
        scratch_dir: root.child_path("dense")?,
        start_at_title: false,
        enable_battles: true,
        mount_battle_stage: false,
        attach_save_store: true,
        seed_slot_0: None,
        display_path: DisplayPath::StrictCompose,
    })?;
    let mut fast = PsivPreviewHost::new(BootConfig {
        pack_dir: root.pack_dir().to_path_buf(),
        scratch_dir: root.child_path("fast")?,
        start_at_title: false,
        enable_battles: true,
        mount_battle_stage: false,
        attach_save_store: true,
        seed_slot_0: None,
        display_path: DisplayPath::StrictCompose,
    })?;
    dense
        .adapter_receipt()
        .verify(AdapterPolicy::SoftwareVulkan)
        .map_err(|e| e.to_string())?;
    fast.adapter_receipt()
        .verify(AdapterPolicy::SoftwareVulkan)
        .map_err(|e| e.to_string())?;

    let right = [primary_key(Button::Right)];
    let up = [primary_key(Button::Up)];
    let speak = [primary_key(Button::Speak)];
    let neutral: [KeyCode; 0] = [];
    // Walk 2 cells right from (10,7) -> (12,7), turn Up toward Guide NPC #1 at (12,6),
    // and open dialogue with a discrete Speak press edge.
    let script: [(&[KeyCode], usize); 7] = [
        (&neutral, 22),
        (&right, 16),
        (&neutral, 2),
        (&up, 1),
        (&neutral, 1),
        (&speak, 1),
        (&neutral, 12),
    ];

    let fast_uploads_before = fast.state().render_uploads();
    for (keys, count) in script {
        for _ in 0..count {
            dense.step(keys)?;
            fast.fast_step(keys)?;
        }
    }
    if fast.state().render_uploads() != fast_uploads_before {
        return Err("fast host uploaded frames during fast_step sequence".into());
    }
    if dense.state().render_uploads() <= fast_uploads_before {
        return Err("dense host did not upload frames during dense step sequence".into());
    }
    if dense.clock() != fast.clock() {
        return Err(format!(
            "clock divergence: dense={:?}, fast={:?}",
            dense.clock(),
            fast.clock()
        ));
    }
    if dense.session().runtime().state().cell() != fast.session().runtime().state().cell()
        || dense.session().runtime().state().facing() != fast.session().runtime().state().facing()
    {
        return Err(format!(
            "field pose divergence: dense={:?}/{:?}, fast={:?}/{:?}",
            dense.session().runtime().state().cell(),
            dense.session().runtime().state().facing(),
            fast.session().runtime().state().cell(),
            fast.session().runtime().state().facing(),
        ));
    }
    if !dense.session().runtime().dialogue_open() || !fast.session().runtime().dialogue_open() {
        return Err("expected Guide NPC #1 dialogue to open on both dense and fast hosts".into());
    }
    if dense.session().runtime().dialogue_view().map(|v| v.lines)
        != fast.session().runtime().dialogue_view().map(|v| v.lines)
    {
        return Err("dialogue text lines diverged between dense and fast hosts".into());
    }
    let dense_slot = dense
        .session()
        .runtime()
        .slot_bytes(0)
        .map_err(|e| format!("dense slot_bytes failed: {e}"))?;
    let fast_slot = fast
        .session()
        .runtime()
        .slot_bytes(0)
        .map_err(|e| format!("fast slot_bytes failed: {e}"))?;
    if dense_slot != fast_slot {
        return Err("serialized SRAM state diverged between dense and fast hosts".into());
    }

    let dense_rgb = assert_idempotent_exact_readback(&mut dense, "dense-end", true)?;
    let fast_rgb = assert_idempotent_exact_readback(&mut fast, "fast-end", true)?;
    verify_rgb24_exact(&dense_rgb, &fast_rgb, WIDTH, HEIGHT)?;
    root.verify_pack_untouched()?;

    Ok(ControlVerdict {
        name: "fast-vs-dense-equivalence".into(),
        kind: ControlKind::Positive,
        passed: true,
        detail: format!(
            "steps={} cell=({},{}) dialogue=true rgb_sha256={} dense_uploads={} fast_uploads={}",
            fast.clock().steps,
            fast.session().runtime().state().cell().x,
            fast.session().runtime().state().cell().y,
            &sha256_hex(&fast_rgb)[..12],
            dense.state().render_uploads(),
            fast.state().render_uploads(),
        ),
    })
}

/// Positive control 4: Exercises warm `RenderCaches` persistence across real
/// frames, clean repeated GPU readback, forced zero-tick warm rerender,
/// explicit cache invalidation + zero-tick cold-to-warm rerender, skipped draws
/// across real map warps (`SandboxTown` -> `SandboxHall` -> `SandboxTown`), and
/// Camp open/close, comparing every GPU readback bit-for-bit against cold
/// independent `Renderer::compose_frame` expected frames.
///
/// # Errors
///
/// Returns an error if any cache persistence/invalidation, clock, coverage,
/// pixel, telemetry, or isolation invariant fails.
pub fn run_cache_lifecycle(pack_dir: &Path, scratch_dir: &Path) -> Result<ControlVerdict, String> {
    let mut host = PsivPreviewHost::new(BootConfig {
        pack_dir: pack_dir.to_path_buf(),
        scratch_dir: scratch_dir.to_path_buf(),
        start_at_title: false,
        enable_battles: false,
        mount_battle_stage: false,
        attach_save_store: true,
        seed_slot_0: None,
        display_path: DisplayPath::StrictCompose,
    })?;
    host.adapter_receipt()
        .verify(AdapterPolicy::SoftwareVulkan)
        .map_err(|e| e.to_string())?;
    let base_telemetry = host.telemetry();

    // 1. Real dense frames warm and persist RenderCaches with zero invalidations.
    for _ in 0..24 {
        host.step(&[])?;
    }
    if host.presenter().display().transition().is_some() {
        return Err("GameStart fade did not clear after 24 dense steps".into());
    }
    if !host.state().caches_warm() || host.state().cache_invalidations() != 0 {
        return Err(format!(
            "expected warm caches with zero invalidations after dense field steps: warm={} invalidations={}",
            host.state().caches_warm(),
            host.state().cache_invalidations()
        ));
    }
    let town_rgb = assert_idempotent_exact_readback(&mut host, "cache-town-warm", true)?;

    // 2. Forced zero-tick warm rerender re-composes & uploads without invalidating caches.
    let clock_before = host.clock();
    let uploads_before = host.state().render_uploads();
    let forced_warm = host.force_rerender_rgb24()?;
    if host.clock() != clock_before {
        return Err(format!(
            "force_rerender_rgb24 advanced clock: {clock_before:?} -> {:?}",
            host.clock()
        ));
    }
    if host.state().render_uploads() != uploads_before + 1 {
        return Err(format!(
            "force_rerender_rgb24 expected render_uploads={}, got {}",
            uploads_before + 1,
            host.state().render_uploads()
        ));
    }
    if !host.state().caches_warm() || host.state().cache_invalidations() != 0 {
        return Err("force_rerender_rgb24 unexpectedly invalidated warm caches".into());
    }
    verify_rgb24_exact(&town_rgb, &forced_warm, WIDTH, HEIGHT)
        .map_err(|e| format!("force_rerender_rgb24 diverged from warm frame: {e}"))?;

    // 3. Explicit cache invalidation + zero-tick cold-to-warm rerender.
    host.invalidate_caches();
    if host.state().caches_warm()
        || host.state().cache_invalidations() != 1
        || host.state().render_residency() != RenderResidency::default()
    {
        return Err("invalidate_caches() did not clear warm cache state".into());
    }
    let after_invalidate = host.rerender_rgb24()?;
    if host.clock() != clock_before {
        return Err(format!(
            "post-invalidation rerender_rgb24 advanced clock: {clock_before:?} -> {:?}",
            host.clock()
        ));
    }
    if host.state().render_uploads() != uploads_before + 2
        || !host.state().caches_warm()
        || host.state().cache_invalidations() != 1
    {
        return Err(format!(
            "post-invalidation rerender did not rebuild warm caches cleanly: uploads={} warm={} invalidations={}",
            host.state().render_uploads(),
            host.state().caches_warm(),
            host.state().cache_invalidations()
        ));
    }
    verify_rgb24_exact(&town_rgb, &after_invalidate, WIDTH, HEIGHT)
        .map_err(|e| format!("post-invalidation rerender diverged from expected frame: {e}"))?;

    // 4. Skipped draws across real map warps (SandboxTown -> SandboxHall -> SandboxTown).
    let uploads_before_skip = host.state().render_uploads();
    for _ in 0..300 {
        if host.session().runtime().map_id().0 == SANDBOX_HALL_MAP {
            break;
        }
        host.fast_step(&[primary_key(Button::Up)])?;
    }
    if host.session().runtime().map_id().0 != SANDBOX_HALL_MAP {
        return Err(format!(
            "expected warp into SandboxHall (0x011), got {:#x}",
            host.session().runtime().map_id().0
        ));
    }
    for _ in 0..100 {
        if host.presenter().display().transition().is_none() {
            break;
        }
        host.fast_step(&[])?;
    }
    if host.presenter().display().transition().is_some() {
        return Err("SandboxHall doorway fade did not clear after 100 fast steps".into());
    }
    if host.state().render_uploads() != uploads_before_skip {
        return Err("skipped-draw warp unexpectedly uploaded intermediate frames".into());
    }
    let hall_rgb =
        assert_readback_region(&mut host, "cache-hall-after-skip", Some(SANDBOX_HALL_RECT))?;
    if hall_rgb == town_rgb {
        return Err("SandboxHall pixels matched stale SandboxTown pixels".into());
    }

    for _ in 0..200 {
        if host.session().runtime().map_id().0 == SANDBOX_TOWN_MAP {
            break;
        }
        host.fast_step(&[primary_key(Button::Down)])?;
    }
    if host.session().runtime().map_id().0 != SANDBOX_TOWN_MAP {
        return Err(format!(
            "expected return warp into SandboxTown (0x010), got {:#x}",
            host.session().runtime().map_id().0
        ));
    }
    for _ in 0..100 {
        if host.presenter().display().transition().is_none() {
            break;
        }
        host.fast_step(&[])?;
    }
    if host.presenter().display().transition().is_some() {
        return Err("SandboxTown return doorway fade did not clear after 100 fast steps".into());
    }
    let town_return_rgb = assert_idempotent_exact_readback(&mut host, "cache-town-return", true)?;
    if town_return_rgb == hall_rgb {
        return Err("returned SandboxTown pixels matched stale SandboxHall pixels".into());
    }

    // 5. Camp overlay open and close over returned SandboxTown.
    host.step(&[primary_key(Button::Start)])?;
    if host.session().camp_view().map(|v| v.page) != Some(CampPage::SystemRoot) {
        return Err("Tab did not open CampPage::SystemRoot".into());
    }
    let camp_rgb = assert_idempotent_exact_readback(&mut host, "cache-town-camp", true)?;
    if camp_rgb == town_return_rgb {
        return Err("Camp overlay did not change pixels over SandboxTown".into());
    }
    host.step(&[])?;
    host.step(&[primary_key(Button::Cancel)])?;
    if host.session().camp_view().is_some() {
        return Err("Cancel did not close CampPage::SystemRoot".into());
    }
    let closed_rgb = assert_idempotent_exact_readback(&mut host, "cache-town-camp-closed", true)?;
    if closed_rgb == camp_rgb {
        return Err("closing Camp left stale camp pixels on screen".into());
    }
    if host.state().cache_invalidations() != 1 {
        return Err(format!(
            "expected exactly 1 explicit cache invalidation across lifecycle, got {}",
            host.state().cache_invalidations()
        ));
    }

    let end_telemetry = host.telemetry();
    assert_flat_telemetry(base_telemetry, end_telemetry)?;
    host.paths().verify_all_untouched()?;

    Ok(ControlVerdict {
        name: "cache-lifecycle".into(),
        kind: ControlKind::Positive,
        passed: true,
        detail: format!(
            "town={} hall={} return={} camp={} uploads={} invalidations={}",
            &sha256_hex(&town_rgb)[..12],
            &sha256_hex(&hall_rgb)[..12],
            &sha256_hex(&town_return_rgb)[..12],
            &sha256_hex(&camp_rgb)[..12],
            host.state().render_uploads(),
            host.state().cache_invalidations(),
        ),
    })
}

/// Runs every positive and negative synthetic control in isolated subdirectories
/// of `out_dir` and writes `receipt.json`.
///
/// # Errors
///
/// Returns an error if the executable cannot be resolved, if `out_dir` violates
/// isolation, or if adapter verification or receipt writing fails.
pub fn run_verify_all(pack_dir: &Path, out_dir: &Path) -> Result<SuiteReceipt, String> {
    let exe = resolve_host_exe()?;
    run_verify_all_with_exe(&exe, pack_dir, out_dir)
}

/// Like [`run_verify_all`], using an explicit host executable path for spawning
/// distinct OS processes in persistence and mutation controls.
///
/// # Errors
///
/// Returns an error before any write if `out_dir` violates isolation, or if the
/// software-Vulkan adapter probe or receipt writing fails.
pub fn run_verify_all_with_exe(
    exe: &Path,
    pack_dir: &Path,
    out_dir: &Path,
) -> Result<SuiteReceipt, String> {
    let root = IsolatedRoot::create(pack_dir, out_dir)?;

    let adapter = {
        let mut probe = PsivPreviewHost::new(BootConfig {
            pack_dir: root.pack_dir().to_path_buf(),
            scratch_dir: root.child_path("adapter-probe")?,
            start_at_title: true,
            enable_battles: false,
            mount_battle_stage: false,
            attach_save_store: true,
            seed_slot_0: None,
            display_path: DisplayPath::StrictCompose,
        })?;
        let adapter = probe.adapter_receipt().clone();
        let _ = probe.rgb24()?;
        probe.paths().verify_all_untouched()?;
        adapter
    };
    adapter
        .verify(AdapterPolicy::SoftwareVulkan)
        .map_err(|e| e.to_string())?;

    let pack = root.pack_dir();
    let verdicts = vec![
        settle_verdict(
            "title-to-field-dialogue",
            ControlKind::Positive,
            run_title_field_dialogue(pack, &root.child_path("pos-title-field-dialogue")?),
        ),
        settle_verdict(
            "fast-vs-dense-equivalence",
            ControlKind::Positive,
            run_fast_vs_dense_equivalence(pack, &root.child_path("pos-fast-vs-dense")?),
        ),
        settle_verdict(
            "save-continue-roundtrip",
            ControlKind::Positive,
            run_save_continue_roundtrip_with_exe(exe, pack, &root.child_path("pos-save-continue")?),
        ),
        settle_verdict(
            "cache-lifecycle",
            ControlKind::Positive,
            run_cache_lifecycle(pack, &root.child_path("pos-cache-lifecycle")?),
        ),
        settle_verdict(
            "live-planes-flow",
            ControlKind::Positive,
            run_live_planes_flow(pack, &root.child_path("pos-live-planes-flow")?),
        ),
        settle_verdict(
            "neg-unsupported-battle",
            ControlKind::Negative,
            run_neg_unsupported_battle(pack, &root.child_path("neg-unsupported-battle")?),
        ),
        settle_verdict(
            "neg-stale-observation",
            ControlKind::Negative,
            run_neg_stale_observation(pack, &root.child_path("neg-stale-observation")?),
        ),
        settle_verdict(
            "neg-scratch-in-pack",
            ControlKind::Negative,
            run_neg_scratch_in_pack(pack, &root.child_path("neg-scratch-in-pack")?),
        ),
        settle_verdict(
            "neg-existing-scratch",
            ControlKind::Negative,
            run_neg_existing_scratch(pack, &root.child_path("neg-existing-scratch")?),
        ),
        settle_verdict(
            "neg-corrupted-readback",
            ControlKind::Negative,
            run_neg_corrupted_readback(pack, &root.child_path("neg-corrupted-readback")?),
        ),
        settle_verdict(
            "neg-no-store-save",
            ControlKind::Negative,
            run_neg_no_store_save(pack, &root.child_path("neg-no-store-save")?),
        ),
        settle_verdict(
            "neg-save-mutations",
            ControlKind::Negative,
            run_neg_save_mutations_with_exe(exe, pack, &root.child_path("neg-save-mutations")?),
        ),
        settle_verdict(
            "neg-live-planes-errors",
            ControlKind::Negative,
            run_neg_live_planes_errors(pack, &root.child_path("neg-live-planes-errors")?),
        ),
    ];

    root.verify_pack_untouched()?;

    let all_passed = verdicts.iter().all(|v| v.passed);
    let receipt = SuiteReceipt {
        pack: pack.display().to_string(),
        pack_sha256: root.pack_sha256().to_owned(),
        adapter,
        all_passed,
        verdicts,
    };
    write_json_receipt(&root.root_dir().join("receipt.json"), &receipt)?;
    Ok(receipt)
}

fn settle_verdict(
    name: &str,
    kind: ControlKind,
    result: Result<ControlVerdict, String>,
) -> ControlVerdict {
    match result {
        Ok(verdict) => verdict,
        Err(detail) => ControlVerdict {
            name: name.to_owned(),
            kind,
            passed: false,
            detail,
        },
    }
}

pub(crate) fn resolve_host_exe() -> Result<PathBuf, String> {
    if let Some(override_bin) = std::env::var_os("PSIV_BEVY_PREVIEW_BIN") {
        let path = PathBuf::from(override_bin);
        if path.is_file() {
            return Ok(path);
        }
        return Err(format!(
            "PSIV_BEVY_PREVIEW_BIN does not point to an executable file: {}",
            path.display()
        ));
    }
    std::env::current_exe().map_err(|e| format!("cannot resolve current executable: {e}"))
}

pub(crate) fn assert_idempotent_exact_readback(
    host: &mut PsivPreviewHost,
    label: &str,
    require_full_coverage: bool,
) -> Result<Vec<u8>, String> {
    assert_readback_region(host, label, require_full_coverage.then_some(FULL_RECT))
}

// Coverage describes the software renderer's claim. Both GPU reads and the
// RGB comparison always include the entire 320x224 output, including margins.
fn assert_readback_region(
    host: &mut PsivPreviewHost,
    label: &str,
    required: Option<Rect>,
) -> Result<Vec<u8>, String> {
    let before: SimClock = host.clock();
    let expected = host.software_frame()?;
    if let Some(region) = required {
        expected
            .covered(region)
            .map_err(|e| format!("{label}: software frame coverage gap: {e}"))?;
    }
    let first = host.rgb24()?;
    let after_first = host.clock();
    if after_first != before {
        return Err(format!(
            "{label}: first rgb24() advanced clock {before:?} -> {after_first:?}"
        ));
    }
    verify_rgb24_exact(expected.rgb(), &first, WIDTH, HEIGHT)
        .map_err(|e| format!("{label}: GPU readback diverged from software Renderer: {e}"))?;

    let uploads_after_first = host.state().render_uploads();
    let invalidations_after_first = host.state().cache_invalidations();
    let second = host.rerender_rgb24()?;
    let after_second = host.clock();
    if after_second != before {
        return Err(format!(
            "{label}: second rgb24() advanced clock {before:?} -> {after_second:?}"
        ));
    }
    if host.state().render_uploads() != uploads_after_first {
        return Err(format!(
            "{label}: second rgb24() triggered a redundant texture upload"
        ));
    }
    if host.state().cache_invalidations() != invalidations_after_first {
        return Err(format!(
            "{label}: clean rerender_rgb24() unexpectedly invalidated warm caches"
        ));
    }
    if second != first {
        return Err(format!("{label}: second rgb24() was not bit-identical"));
    }
    Ok(first)
}

pub(crate) fn assert_flat_telemetry(
    before: HostTelemetry,
    after: HostTelemetry,
) -> Result<(), String> {
    if before != after {
        return Err(format!(
            "host telemetry drifted across frames: before={before:?}, after={after:?}"
        ));
    }
    Ok(())
}

pub(crate) fn pulse_fast(
    host: &mut PsivPreviewHost,
    button: Button,
    hold: usize,
    release: usize,
) -> Result<(), String> {
    let key = [primary_key(button)];
    host.fast_step_n(&key, hold)?;
    host.fast_step_n(&[], release)?;
    Ok(())
}

pub(crate) fn walk_to_cell_fast(
    host: &mut PsivPreviewHost,
    target_x: u16,
    target_y: u16,
) -> Result<(), String> {
    for _ in 0..600 {
        let cell = host.session().runtime().state().cell();
        if cell.x == target_x && cell.y == target_y {
            return Ok(());
        }
        let dir = if cell.x < target_x {
            Button::Right
        } else if cell.x > target_x {
            Button::Left
        } else if cell.y < target_y {
            Button::Down
        } else {
            Button::Up
        };
        host.fast_step(&[primary_key(dir)])?;
    }
    let cell = host.session().runtime().state().cell();
    Err(format!(
        "timed out walking to ({target_x}, {target_y}); stopped at ({}, {})",
        cell.x, cell.y
    ))
}

pub(crate) fn walk_to_cell_dense(
    host: &mut PsivPreviewHost,
    target_x: u16,
    target_y: u16,
) -> Result<(), String> {
    for _ in 0..600 {
        let field = host.session().runtime().state();
        if field.cell().x == target_x && field.cell().y == target_y && !field.is_stepping() {
            host.step(&[])?;
            return Ok(());
        }
        let dir = if field.cell().x < target_x {
            Button::Right
        } else if field.cell().x > target_x {
            Button::Left
        } else if field.cell().y < target_y {
            Button::Down
        } else {
            Button::Up
        };
        host.step(&[primary_key(dir)])?;
    }
    let cell = host.session().runtime().state().cell();
    Err(format!(
        "timed out dense-walking to ({target_x}, {target_y}); stopped at ({}, {})",
        cell.x, cell.y
    ))
}

/// Default path to the archived zero-ROM MIT sandbox pack next to this crate.
#[must_use]
pub fn default_sandbox_pack() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../packs/sandbox")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_state(facing: &str) -> SavedStateReceipt {
        SavedStateReceipt {
            map_id: 0x010,
            map_symbol: "SandboxTown".into(),
            cell: [11, 7],
            facing: facing.into(),
            party_members: vec![0],
            money: 200,
            vehicle_index: 0,
            message_speed: 3,
            battle_speed: 2,
            game_cleared: false,
            inventory_sha256: "aa".repeat(32),
            flags_sha256: "bb".repeat(32),
            snapshot_sha256: "cc".repeat(32),
            payload_sha256: "dd".repeat(32),
            slot_bytes_sha256: "ee".repeat(32),
            checksum: 0x1234,
        }
    }

    #[test]
    fn adapter_policy_requires_software_vulkan_cpu() {
        let ok = AdapterReceipt {
            name: "llvmpipe".into(),
            backend: AdapterBackend::Vulkan,
            device_type: AdapterDeviceType::Cpu,
            driver: "llvmpipe".into(),
            driver_info: "Mesa".into(),
        };
        assert!(ok.verify(AdapterPolicy::SoftwareVulkan).is_ok());

        for (backend, device_type) in [
            (AdapterBackend::Vulkan, AdapterDeviceType::DiscreteGpu),
            (AdapterBackend::Vulkan, AdapterDeviceType::IntegratedGpu),
            (AdapterBackend::Vulkan, AdapterDeviceType::VirtualGpu),
            (AdapterBackend::Vulkan, AdapterDeviceType::Other),
            (AdapterBackend::Metal, AdapterDeviceType::Cpu),
            (AdapterBackend::Dx12, AdapterDeviceType::Cpu),
            (AdapterBackend::Gl, AdapterDeviceType::Cpu),
            (AdapterBackend::BrowserWebGpu, AdapterDeviceType::Cpu),
            (AdapterBackend::Noop, AdapterDeviceType::Cpu),
        ] {
            let bad = AdapterReceipt {
                name: "other".into(),
                backend,
                device_type,
                driver: String::new(),
                driver_info: String::new(),
            };
            assert!(bad.verify(AdapterPolicy::SoftwareVulkan).is_err());
        }
    }

    #[test]
    fn deserialized_receipt_enforces_typed_adapter_policy() {
        let ok_json = r#"{"name":"llvmpipe","backend":"Vulkan","device_type":"Cpu","driver":"llvmpipe","driver_info":"Mesa"}"#;
        let ok: AdapterReceipt = serde_json::from_str(ok_json).unwrap();
        assert_eq!(ok.backend, AdapterBackend::Vulkan);
        assert_eq!(ok.device_type, AdapterDeviceType::Cpu);
        assert!(ok.verify(AdapterPolicy::SoftwareVulkan).is_ok());

        let serialized = serde_json::to_value(&ok).unwrap();
        assert_eq!(serialized["backend"], "Vulkan");
        assert_eq!(serialized["device_type"], "Cpu");

        // Deserialized valid non-software-Vulkan receipts must still fail closed under SoftwareVulkan.
        for disallowed_json in [
            r#"{"name":"RADV","backend":"Vulkan","device_type":"DiscreteGpu"}"#,
            r#"{"name":"WARP","backend":"Dx12","device_type":"Cpu"}"#,
            r#"{"name":"Noop","backend":"Noop","device_type":"Cpu"}"#,
        ] {
            let decoded: AdapterReceipt = serde_json::from_str(disallowed_json).unwrap();
            assert!(
                decoded.verify(AdapterPolicy::SoftwareVulkan).is_err(),
                "expected SoftwareVulkan to reject deserialized {decoded:?}"
            );
        }

        // Negative controls: untyped, lowercase, unknown, or extra-field JSON must fail deserialization.
        for malformed_json in [
            r#"{"name":"x","backend":"vulkan","device_type":"Cpu"}"#,
            r#"{"name":"x","backend":"Vulkan","device_type":"cpu"}"#,
            r#"{"name":"x","backend":"SoftwareVulkan","device_type":"Cpu"}"#,
            r#"{"name":"x","backend":"Vulkan","device_type":"Cpu","extra":true}"#,
        ] {
            assert!(
                serde_json::from_str::<AdapterReceipt>(malformed_json).is_err(),
                "expected malformed receipt to fail deserialization: {malformed_json}"
            );
        }
    }

    #[test]
    fn continue_and_walk_invariants_reject_state_and_facing_mutations() {
        let saved = sample_state("Right");
        let loaded = sample_state("Down");
        assert!(verify_continue_invariants(&saved, &loaded).is_ok());

        // Retail CONTINUE always restores Down; a different facing must fail.
        let bad_facing = sample_state("Right");
        assert!(verify_continue_invariants(&saved, &bad_facing).is_err());

        // Mutating any persisted field must fail.
        let mut bad_speed = loaded.clone();
        bad_speed.message_speed = 2;
        assert!(verify_continue_invariants(&saved, &bad_speed).is_err());

        let mut bad_party = loaded.clone();
        bad_party.party_members = vec![0, 1];
        assert!(verify_continue_invariants(&saved, &bad_party).is_err());

        // Post-walk must change location + SRAM payload/slot digests while preserving snapshot.
        let mut walked = loaded.clone();
        walked.cell = [11, 8];
        walked.payload_sha256 = "11".repeat(32);
        walked.slot_bytes_sha256 = "22".repeat(32);
        assert!(verify_post_walk_invariants(&loaded, &walked, [11, 8], "Down").is_ok());

        // Unchanged slot_bytes after walk must fail.
        let mut stale_walk = walked.clone();
        stale_walk.slot_bytes_sha256 = loaded.slot_bytes_sha256.clone();
        assert!(verify_post_walk_invariants(&loaded, &stale_walk, [11, 8], "Down").is_err());

        // Mutated snapshot during walk must fail.
        let mut drifted_walk = walked;
        drifted_walk.snapshot_sha256 = "99".repeat(32);
        assert!(verify_post_walk_invariants(&loaded, &drifted_walk, [11, 8], "Down").is_err());
    }

    #[test]
    fn typed_suite_receipt_roundtrips_json() {
        let receipt = SuiteReceipt {
            pack: "/sandbox".into(),
            pack_sha256: "00".repeat(32),
            adapter: AdapterReceipt {
                name: "llvmpipe".into(),
                backend: AdapterBackend::Vulkan,
                device_type: AdapterDeviceType::Cpu,
                driver: "llvmpipe".into(),
                driver_info: "Mesa".into(),
            },
            all_passed: false,
            verdicts: vec![
                ControlVerdict {
                    name: "pos".into(),
                    kind: ControlKind::Positive,
                    passed: true,
                    detail: "ok".into(),
                },
                ControlVerdict {
                    name: "neg".into(),
                    kind: ControlKind::Negative,
                    passed: false,
                    detail: "failed".into(),
                },
            ],
        };
        let encoded = serde_json::to_vec_pretty(&receipt).unwrap();
        let decoded: SuiteReceipt = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(decoded, receipt);
        assert!(
            decoded
                .adapter
                .verify(AdapterPolicy::SoftwareVulkan)
                .is_ok()
        );
    }
}
