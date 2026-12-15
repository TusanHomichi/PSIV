//! Distinct-process dense-input SAVE -> CONTINUE persistence and mutation
//! controls over PSIV's retail SRAM invariants.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use psiv_core::{
    Cell, Direction, RETAIL_HEADER_PHYSICAL_BYTES, RETAIL_SLOT_COUNT, RETAIL_SLOT_FILE_BYTES,
    RetailSlot, SaveError,
};
use psiv_runtime::{Button, CampPage, TitlePhase, TitleWindow};

use crate::isolation::{IsolatedRoot, set_dir_private_mode, sha256_hex};
use crate::keymap::primary_key;
use crate::session_host::{BootConfig, DisplayPath, PsivPreviewHost};

use super::receipt::{
    AdapterPolicy, ContinueExpectation, ContinueReaderReceipt, ControlKind, ControlVerdict,
    SaveContinueRoundtripReceipt, SaveMutationsReceipt, SaveWriterReceipt, SavedStateReceipt,
    read_json_receipt, title_window_name, verify_continue_invariants, verify_post_walk_invariants,
    write_json_receipt,
};
use super::{
    SANDBOX_TOWN_MAP, assert_idempotent_exact_readback, resolve_host_exe, walk_to_cell_dense,
};

/// File name written inside a `save-writer` isolated scratch directory.
pub const WRITER_RECEIPT_FILE: &str = "writer_receipt.json";
/// File name written inside a `continue-reader` isolated scratch directory.
pub const READER_RECEIPT_FILE: &str = "reader_receipt.json";
/// File name written inside a `save-continue` isolated scratch root.
pub const ROUNDTRIP_RECEIPT_FILE: &str = "roundtrip_receipt.json";
/// File name written inside a `neg-save-mutations` isolated scratch root.
pub const MUTATIONS_RECEIPT_FILE: &str = "mutations_receipt.json";

/// Standalone writer process role: boots at Title, starts a new game, walks to
/// `(11, 7)` facing `Right`, changes `MSG.SPEED` (`2 -> 3`), and saves `slot`
/// using exclusively normal dense keyboard input (`step()`).
///
/// # Errors
///
/// Returns an error before any write if isolation fails, or if any dense input,
/// save latch, SRAM invariant, GPU readback, or pack-immutability check fails.
pub fn run_save_writer(
    pack_dir: &Path,
    scratch_dir: &Path,
    slot: usize,
) -> Result<SaveWriterReceipt, String> {
    if slot >= RETAIL_SLOT_COUNT {
        return Err(format!(
            "save slot index {slot} out of range (0..{RETAIL_SLOT_COUNT})"
        ));
    }
    let mut writer = PsivPreviewHost::new(BootConfig {
        pack_dir: pack_dir.to_path_buf(),
        scratch_dir: scratch_dir.to_path_buf(),
        start_at_title: true,
        enable_battles: true,
        mount_battle_stage: false,
        attach_save_store: true,
        seed_slot_0: None,
        display_path: DisplayPath::StrictCompose,
    })?;

    let adapter = writer.adapter_receipt().clone();
    adapter
        .verify(AdapterPolicy::SoftwareVulkan)
        .map_err(|e| e.to_string())?;

    // 1. Title -> START via normal dense keyboard edges (zero fast_step).
    step_title_to_menu_dense(&mut writer)?;
    let menu = writer
        .session()
        .title()
        .ok_or_else(|| "writer expected TitlePhase::Menu".to_owned())?;
    if menu.window != TitleWindow::NoSave {
        return Err(format!(
            "writer expected TitleWindow::NoSave on fresh store, got {:?}",
            menu.window
        ));
    }
    writer.step(&[primary_key(Button::Speak)])?;
    if writer.session().title().is_some() {
        return Err("writer START did not leave Title".into());
    }
    if writer.session().runtime().map_id().0 != SANDBOX_TOWN_MAP {
        return Err(format!(
            "writer expected SandboxTown (0x010), got {:#x}",
            writer.session().runtime().map_id().0
        ));
    }
    clear_field_transition_dense(&mut writer, "writer GameStart")?;

    // 2. Walk to (11, 7) facing Right (non-default position and non-Down facing).
    walk_to_cell_dense(&mut writer, 11, 7)?;
    let field = writer.session().runtime().state();
    if field.cell() != Cell::new(11, 7) || field.facing() != Direction::Right || field.is_stepping()
    {
        return Err(format!(
            "writer expected settled cell (11,7) facing Right, got {:?} {:?} stepping={}",
            field.cell(),
            field.facing(),
            field.is_stepping()
        ));
    }

    // 3. Mutate persistent StateSnapshot via System menu (MSG.SPEED 2 -> 3).
    if writer.session().runtime().game().message_speed() != 2 {
        return Err(format!(
            "expected default MSG.SPEED 2, got {}",
            writer.session().runtime().game().message_speed()
        ));
    }
    writer.step(&[primary_key(Button::Start)])?;
    if writer.session().camp_view().map(|v| v.page) != Some(CampPage::SystemRoot) {
        return Err(format!(
            "expected CampPage::SystemRoot after Tab, got {:?}",
            writer.session().camp_view().map(|v| v.page)
        ));
    }
    writer.step(&[])?;
    writer.step(&[primary_key(Button::Down)])?;
    if writer.session().camp_view().map(|v| v.system_selection) != Some(1) {
        return Err("Down did not move System menu cursor to MSG.SPEED".into());
    }
    writer.step(&[])?;
    writer.step(&[primary_key(Button::Speak)])?;
    if writer.session().camp_view().map(|v| v.page) != Some(CampPage::SystemMessageSpeed) {
        return Err("Enter did not open CampPage::SystemMessageSpeed".into());
    }
    writer.step(&[])?;
    writer.step(&[primary_key(Button::Right)])?;
    if writer.session().runtime().game().message_speed() != 3 {
        return Err(format!(
            "Right did not increment MSG.SPEED to 3, got {}",
            writer.session().runtime().game().message_speed()
        ));
    }
    writer.step(&[])?;
    writer.step(&[primary_key(Button::Speak)])?;
    if writer.session().camp_view().is_some() {
        return Err("Enter on MSG.SPEED did not close System menu".into());
    }
    writer.step(&[])?;

    // 4. Open System menu again and perform SAVE to `slot` via dense keyboard input.
    writer.step(&[primary_key(Button::Start)])?;
    if writer.session().camp_view().map(|v| v.page) != Some(CampPage::SystemRoot) {
        return Err("second Tab did not open CampPage::SystemRoot".into());
    }
    writer.step(&[])?;
    let camp_rgb = assert_idempotent_exact_readback(&mut writer, "writer-camp-system-root", true)?;
    writer.step(&[primary_key(Button::Speak)])?;
    if writer.session().camp_view().map(|v| v.page) != Some(CampPage::SaveSlots) {
        return Err("Enter did not open CampPage::SaveSlots".into());
    }
    writer.step(&[])?;
    for expected_slot in 1..=slot {
        writer.step(&[primary_key(Button::Down)])?;
        if writer.session().camp_view().map(|v| v.save_selection) != Some(expected_slot) {
            return Err(format!(
                "Down did not advance SaveSlots selection to {expected_slot}"
            ));
        }
        writer.step(&[])?;
    }

    // Confirm SAVE and inspect save latches on the EXACT press frame.
    writer.step(&[primary_key(Button::Speak)])?;
    if writer.session().camp_view().map(|v| v.page) != Some(CampPage::SaveResult) {
        return Err(format!(
            "expected CampPage::SaveResult after SAVE confirm, got {:?}",
            writer.session().camp_view().map(|v| v.page)
        ));
    }
    if writer.state().last_camp_save_written() != Some(slot)
        || writer.state().last_camp_save_error().is_some()
    {
        return Err(format!(
            "expected slot {slot} save ack on confirm frame, got written={:?} error={:?}",
            writer.state().last_camp_save_written(),
            writer.state().last_camp_save_error()
        ));
    }

    // Release key: both save latches MUST clear on the very next frame.
    writer.step(&[])?;
    if writer.state().last_camp_save_written().is_some()
        || writer.state().last_camp_save_error().is_some()
    {
        return Err(format!(
            "save latches remained sticky after confirm frame: written={:?} error={:?}",
            writer.state().last_camp_save_written(),
            writer.state().last_camp_save_error()
        ));
    }

    // 5. Verify on-disk SRAM bytes against PSIV's own serializer and decoder.
    let slot_file = writer
        .paths()
        .save_dir()
        .join(format!("slot_{}.sram", slot + 1));
    let disk_bytes = fs::read(&slot_file)
        .map_err(|e| format!("expected save file at {}: {e}", slot_file.display()))?;
    if disk_bytes.len() != RETAIL_SLOT_FILE_BYTES {
        return Err(format!(
            "save file length {} != expected {RETAIL_SLOT_FILE_BYTES}",
            disk_bytes.len()
        ));
    }
    let expected_bytes = writer
        .session()
        .runtime()
        .slot_bytes(slot)
        .map_err(|e| format!("Runtime::slot_bytes({slot}) failed: {e}"))?;
    if disk_bytes != expected_bytes {
        return Err("on-disk SRAM file bytes diverged from Runtime::slot_bytes".into());
    }
    let decoded = RetailSlot::from_bytes(&disk_bytes, slot)
        .map_err(|e| format!("RetailSlot::from_bytes({slot}) rejected saved file: {e}"))?
        .decode()
        .map_err(|e| format!("RetailSlot::decode() rejected saved file: {e}"))?;
    if decoded.location.map_index != SANDBOX_TOWN_MAP
        || decoded.location.char_x != 11 * 16
        || decoded.location.char_y != 7 * 16
    {
        return Err(format!(
            "decoded SRAM location mismatch: {:?}",
            decoded.location
        ));
    }
    if decoded.snapshot != writer.session().runtime().game().snapshot() {
        return Err("decoded SRAM StateSnapshot diverged from live writer GameState".into());
    }

    let saved_state = SavedStateReceipt::capture(writer.session().runtime(), slot)?;
    if writer.state().render_uploads() == 0 {
        return Err("writer dense stepping produced zero frame uploads".into());
    }
    writer.paths().verify_all_untouched()?;

    let receipt = SaveWriterReceipt {
        pid: std::process::id(),
        slot,
        slot_file: slot_file.display().to_string(),
        disk_bytes_len: disk_bytes.len(),
        disk_sha256: sha256_hex(&disk_bytes),
        pack_sha256: writer.paths().pack_sha256().to_owned(),
        adapter,
        steps: writer.clock().steps,
        render_uploads: writer.state().render_uploads(),
        camp_rgb_sha256: sha256_hex(&camp_rgb),
        saved_state,
    };
    write_json_receipt(
        &writer.paths().scratch_dir().join(WRITER_RECEIPT_FILE),
        &receipt,
    )?;
    Ok(receipt)
}

// Clamped rooms smaller than the screen start at the origin and have
// uncovered margins. A wrapping plane supplies every pixel. The walking
// control keeps its full-frame coverage requirement on every map.
fn loaded_region(
    expectation: ContinueExpectation,
    bounds: psiv_core::CameraBounds,
) -> psiv_frame::Rect {
    let full = super::FULL_RECT;
    if expectation == ContinueExpectation::LoadExact
        && bounds.edges == psiv_core::CameraEdges::Clamped
    {
        psiv_frame::Rect::new(
            0,
            0,
            bounds.width.min(full.width),
            bounds.height.min(full.height),
        )
    } else {
        full
    }
}

/// Standalone reader process role: boots fresh at Title with an optional
/// read-only seeded slot 0, drives Title via normal dense keyboard input, and
/// verifies a continuation with a one-cell walk, a byte-exact continuation
/// before moving, or a refusal at Title.
///
/// # Errors
///
/// Returns an error before any write if isolation fails, or if Title state,
/// CONTINUE invariants, post-walk invariants, GPU readback, or immutability fail.
pub fn run_continue_reader(
    pack_dir: &Path,
    scratch_dir: &Path,
    seed_slot_0: Option<&Path>,
    expectation: ContinueExpectation,
) -> Result<ContinueReaderReceipt, String> {
    if expectation == ContinueExpectation::LoadExact && seed_slot_0.is_none() {
        return Err("load-exact requires --seed-slot-0".into());
    }
    let mut reader = PsivPreviewHost::new(BootConfig {
        pack_dir: pack_dir.to_path_buf(),
        scratch_dir: scratch_dir.to_path_buf(),
        start_at_title: true,
        enable_battles: true,
        mount_battle_stage: false,
        attach_save_store: true,
        seed_slot_0: seed_slot_0.map(Path::to_path_buf),
        display_path: DisplayPath::StrictCompose,
    })?;

    let adapter = reader.adapter_receipt().clone();
    adapter
        .verify(AdapterPolicy::SoftwareVulkan)
        .map_err(|e| e.to_string())?;

    step_title_to_menu_dense(&mut reader)?;
    let menu_view = reader
        .session()
        .title()
        .ok_or_else(|| "reader expected TitlePhase::Menu".to_owned())?;
    let title_rgb = assert_idempotent_exact_readback(&mut reader, "reader-title-menu", true)?;

    let (loaded_state, walked_state, loaded_rgb_sha256, walked_rgb_sha256) = match expectation {
        ContinueExpectation::RefuseAtTitle => {
            if menu_view.window != TitleWindow::NoSave
                || menu_view.slots != [false; RETAIL_SLOT_COUNT]
            {
                return Err(format!(
                    "expected Title refusal (NoSave, all slots false), got window={:?} slots={:?}",
                    menu_view.window, menu_view.slots
                ));
            }
            if reader
                .session()
                .title_slot_summaries()
                .iter()
                .any(Option::is_some)
            {
                return Err(
                    "expected empty title_slot_summaries on refused/missing/corrupt save".into(),
                );
            }
            (None, None, None, None)
        }
        ContinueExpectation::LoadAndWalk | ContinueExpectation::LoadExact => {
            if menu_view.window != TitleWindow::SaveOptions
                || menu_view.slots != [true, false, false]
                || menu_view.cursor != 0
            {
                return Err(format!(
                    "expected TitleWindow::SaveOptions with slot 0 occupied and cursor 0, got {menu_view:?}"
                ));
            }
            let summaries = reader.session().title_slot_summaries();
            if !summaries[0]
                .as_ref()
                .is_some_and(|summary| summary.occupied)
            {
                return Err("expected occupied title_slot_summaries()[0] before CONTINUE".into());
            }

            // CONTINUE -> Slots (cursor 0) -> Continue(0) via dense keyboard input.
            reader.step(&[primary_key(Button::Speak)])?;
            let slots_view = reader
                .session()
                .title()
                .ok_or_else(|| "expected TitlePhase::Slots after CONTINUE".to_owned())?;
            if slots_view.phase != TitlePhase::Slots
                || slots_view.window != TitleWindow::Slots
                || slots_view.cursor != 0
            {
                return Err(format!("unexpected TitlePhase::Slots view: {slots_view:?}"));
            }
            reader.step(&[])?;
            let _ = assert_idempotent_exact_readback(&mut reader, "reader-title-slots", true)?;

            reader.step(&[primary_key(Button::Speak)])?;
            if reader.session().title().is_some() {
                return Err(format!(
                    "expected Title CONTINUE to enter field, still at {:?}",
                    reader.session().title()
                ));
            }
            reader.step(&[])?;

            let loaded = SavedStateReceipt::capture(reader.session().runtime(), 0)?;
            if loaded.facing != "Down" {
                return Err(format!(
                    "expected retail CONTINUE default facing Down, got {}",
                    loaded.facing
                ));
            }
            clear_field_transition_dense(&mut reader, "reader CONTINUE")?;
            let camera = reader.session().runtime().camera();
            let region = loaded_region(expectation, camera.bounds_on(camera.active_plane()));
            let loaded_rgb =
                super::assert_readback_region(&mut reader, "reader-continue-loaded", Some(region))?;

            if expectation == ContinueExpectation::LoadExact {
                // A step can restore android HP or advance an ailment. Check
                // the settled session and the staged file before any movement.
                let seed = reader
                    .paths()
                    .seeded_slots()
                    .get(&0)
                    .ok_or("missing staged slot 1")?;
                let bytes = reader
                    .session()
                    .runtime()
                    .slot_bytes(0)
                    .map_err(|e| e.to_string())?;
                if loaded.slot_bytes_sha256 != seed.sha256
                    || sha256_hex(&bytes) != seed.sha256
                    || bytes
                        != crate::isolation::read_regular_non_symlink_bytes(
                            &seed.dest,
                            "staged slot 1",
                        )?
                {
                    return Err("CONTINUE did not reproduce slot 1 byte for byte".into());
                }
                (Some(loaded), None, Some(sha256_hex(&loaded_rgb)), None)
            } else {
                let target_x = loaded.cell[0];
                let target_y = loaded.cell[1]
                    .checked_add(1)
                    .ok_or_else(|| "post-CONTINUE walk y overflow".to_owned())?;
                walk_to_cell_dense(&mut reader, target_x, target_y)?;
                let walked = SavedStateReceipt::capture(reader.session().runtime(), 0)?;
                let walked_rgb =
                    assert_idempotent_exact_readback(&mut reader, "reader-continue-walked", true)?;
                verify_post_walk_invariants(&loaded, &walked, [target_x, target_y], "Down")?;
                if loaded_rgb == walked_rgb {
                    return Err("post-CONTINUE walk did not change rendered GPU pixels".into());
                }

                (
                    Some(loaded),
                    Some(walked),
                    Some(sha256_hex(&loaded_rgb)),
                    Some(sha256_hex(&walked_rgb)),
                )
            }
        }
    };

    if reader.state().render_uploads() == 0 {
        return Err("reader dense stepping produced zero frame uploads".into());
    }
    reader.paths().verify_all_untouched()?;

    let receipt = ContinueReaderReceipt {
        pid: std::process::id(),
        expectation,
        title_window: title_window_name(menu_view.window).to_owned(),
        title_slots: menu_view.slots,
        seeded_sha256: reader.paths().seeded_slot_sha256(0).map(str::to_owned),
        pack_sha256: reader.paths().pack_sha256().to_owned(),
        adapter,
        steps: reader.clock().steps,
        render_uploads: reader.state().render_uploads(),
        title_rgb_sha256: sha256_hex(&title_rgb),
        loaded_state,
        walked_state,
        loaded_rgb_sha256,
        walked_rgb_sha256,
    };
    write_json_receipt(
        &reader.paths().scratch_dir().join(READER_RECEIPT_FILE),
        &receipt,
    )?;
    Ok(receipt)
}

/// Positive control 3: Orchestrates distinct OS processes where `save-writer`
/// writes `slot_1.sram` via normal dense keyboard input and exits before
/// `continue-reader` starts fresh, verifies full PSIV serialization invariants
/// on Title CONTINUE, walks 1 cell, and verifies seed & pack immutability.
///
/// # Errors
///
/// Returns an error if the current executable cannot be resolved or any step fails.
pub fn run_save_continue_roundtrip(
    pack_dir: &Path,
    scratch_root: &Path,
) -> Result<ControlVerdict, String> {
    let exe = resolve_host_exe()?;
    run_save_continue_roundtrip_with_exe(&exe, pack_dir, scratch_root)
}

/// Like [`run_save_continue_roundtrip`], using an explicit host executable path
/// (for integration tests passing `CARGO_BIN_EXE_psiv-bevy-preview`).
///
/// # Errors
///
/// Returns an error before any write if `scratch_root` violates isolation, or if
/// either distinct OS process or any persistence invariant fails.
pub fn run_save_continue_roundtrip_with_exe(
    exe: &Path,
    pack_dir: &Path,
    scratch_root: &Path,
) -> Result<ControlVerdict, String> {
    let root = IsolatedRoot::create(pack_dir, scratch_root)?;
    let orchestrator_pid = std::process::id();

    let writer_dir = root.child_path("writer")?;
    let writer = spawn_save_writer(exe, root.pack_dir(), &writer_dir, 0)?;

    // Writer process has completely exited before reader starts.
    if writer.saved_state.cell != [11, 7]
        || writer.saved_state.facing != "Right"
        || writer.saved_state.message_speed != 3
        || writer.saved_state.party_members != [0]
    {
        return Err(format!(
            "writer receipt did not record expected mutated gameplay state: {:?}",
            writer.saved_state
        ));
    }
    let slot_file = PathBuf::from(&writer.slot_file);
    let disk_bytes = fs::read(&slot_file).map_err(|e| {
        format!(
            "cannot re-read writer slot file {}: {e}",
            slot_file.display()
        )
    })?;
    if sha256_hex(&disk_bytes) != writer.disk_sha256 {
        return Err("writer slot file SHA-256 mismatch before reader boot".into());
    }

    let reader_dir = root.child_path("reader")?;
    let reader = spawn_continue_reader(
        exe,
        root.pack_dir(),
        &reader_dir,
        Some(&slot_file),
        ContinueExpectation::LoadAndWalk,
    )?;

    if reader.pid == writer.pid {
        return Err(format!(
            "writer and reader unexpectedly shared PID {}",
            writer.pid
        ));
    }
    if reader.seeded_sha256.as_deref() != Some(writer.disk_sha256.as_str()) {
        return Err(format!(
            "reader seeded SHA-256 {:?} != writer disk SHA-256 {}",
            reader.seeded_sha256, writer.disk_sha256
        ));
    }
    let loaded = reader
        .loaded_state
        .as_ref()
        .ok_or_else(|| "reader receipt missing loaded_state".to_owned())?;
    let walked = reader
        .walked_state
        .as_ref()
        .ok_or_else(|| "reader receipt missing walked_state".to_owned())?;
    verify_continue_invariants(&writer.saved_state, loaded)?;
    verify_post_walk_invariants(loaded, walked, [11, 8], "Down")?;

    // Confirm writer's source slot remained untouched after reader exited.
    let disk_after = fs::read(&slot_file).map_err(|e| {
        format!(
            "cannot re-read writer slot file after reader {}: {e}",
            slot_file.display()
        )
    })?;
    if sha256_hex(&disk_after) != writer.disk_sha256 {
        return Err("writer source slot file was mutated by reader process".into());
    }
    root.verify_pack_untouched()?;

    let detail = format!(
        "writer_pid={} reader_pid={} map={:#x} saved={:?}/{}/msg={} loaded={:?}/{}/msg={} walked={:?} slot_sha256={}",
        writer.pid,
        reader.pid,
        loaded.map_id,
        writer.saved_state.cell,
        writer.saved_state.facing,
        writer.saved_state.message_speed,
        loaded.cell,
        loaded.facing,
        loaded.message_speed,
        walked.cell,
        &writer.disk_sha256[..12],
    );
    let roundtrip = SaveContinueRoundtripReceipt {
        orchestrator_pid,
        writer,
        reader,
        pack_sha256: root.pack_sha256().to_owned(),
    };
    write_json_receipt(&root.root_dir().join(ROUNDTRIP_RECEIPT_FILE), &roundtrip)?;

    Ok(ControlVerdict {
        name: "save-continue-roundtrip".into(),
        kind: ControlKind::Positive,
        passed: true,
        detail,
    })
}

/// Negative control 6: Verifies genuine save mutations (missing slot, 1-bit
/// corrupted payload slot, and wrong-slot file placed into slot 0) are refused
/// at Title in fresh distinct OS reader processes without mutating inputs/pack.
///
/// # Errors
///
/// Returns an error if the host executable cannot be resolved or any check fails.
pub fn run_neg_save_mutations(
    pack_dir: &Path,
    scratch_root: &Path,
) -> Result<ControlVerdict, String> {
    let exe = resolve_host_exe()?;
    run_neg_save_mutations_with_exe(&exe, pack_dir, scratch_root)
}

/// Like [`run_neg_save_mutations`], using an explicit host executable path.
///
/// # Errors
///
/// Returns an error before any write if `scratch_root` violates isolation, or if
/// any fresh-process mutation refusal fails.
pub fn run_neg_save_mutations_with_exe(
    exe: &Path,
    pack_dir: &Path,
    scratch_root: &Path,
) -> Result<ControlVerdict, String> {
    let root = IsolatedRoot::create(pack_dir, scratch_root)?;
    let orchestrator_pid = std::process::id();

    // 1. Missing slot: fresh reader with no seeded slot must refuse CONTINUE at Title.
    let missing_reader = spawn_continue_reader(
        exe,
        root.pack_dir(),
        &root.child_path("reader-missing")?,
        None,
        ContinueExpectation::RefuseAtTitle,
    )?;
    if missing_reader.seeded_sha256.is_some() || missing_reader.loaded_state.is_some() {
        return Err("missing-slot reader unexpectedly reported a seed or loaded state".into());
    }

    // 2. Corrupt slot: real writer saves slot 0 -> flip 1 logical payload bit -> fresh reader refuses.
    let corrupt_writer =
        spawn_save_writer(exe, root.pack_dir(), &root.child_path("writer-slot0")?, 0)?;
    let valid_slot0_bytes = fs::read(&corrupt_writer.slot_file).map_err(|e| {
        format!(
            "cannot read writer-slot0 file {}: {e}",
            corrupt_writer.slot_file
        )
    })?;
    RetailSlot::from_bytes(&valid_slot0_bytes, 0)
        .map_err(|e| format!("expected valid slot 0 before corruption: {e}"))?;

    let mut corrupt_bytes = valid_slot0_bytes;
    corrupt_bytes[RETAIL_HEADER_PHYSICAL_BYTES + 1] ^= 0x01;
    if !matches!(
        RetailSlot::from_bytes(&corrupt_bytes, 0),
        Err(SaveError::ChecksumMismatch { slot: 0, .. })
    ) {
        return Err("corrupted slot 0 did not trigger retail ChecksumMismatch".into());
    }
    let mutated_dir = root.child_path("mutated-inputs")?;
    fs::create_dir(&mutated_dir).map_err(|e| {
        format!(
            "cannot create mutated-inputs dir {}: {e}",
            mutated_dir.display()
        )
    })?;
    set_dir_private_mode(&mutated_dir)?;
    let corrupt_file = mutated_dir.join("corrupt_slot_1.sram");
    fs::write(&corrupt_file, &corrupt_bytes).map_err(|e| {
        format!(
            "cannot write corrupt save input {}: {e}",
            corrupt_file.display()
        )
    })?;
    let corrupt_sha = sha256_hex(&corrupt_bytes);

    let corrupt_reader = spawn_continue_reader(
        exe,
        root.pack_dir(),
        &root.child_path("reader-corrupt")?,
        Some(&corrupt_file),
        ContinueExpectation::RefuseAtTitle,
    )?;
    if corrupt_reader.pid == corrupt_writer.pid {
        return Err("corrupt writer and reader unexpectedly shared PID".into());
    }
    if corrupt_reader.seeded_sha256.as_deref() != Some(corrupt_sha.as_str()) {
        return Err("corrupt reader seeded SHA-256 mismatch".into());
    }
    let corrupt_after = fs::read(&corrupt_file).map_err(|e| {
        format!(
            "cannot re-read corrupt input {}: {e}",
            corrupt_file.display()
        )
    })?;
    if sha256_hex(&corrupt_after) != corrupt_sha {
        return Err("corrupt input file was mutated during reader run".into());
    }

    // 3. Wrong slot: real writer saves slot 1 (`slot_2.sram`) -> seeded into slot 0 -> fresh reader refuses.
    let wrong_slot_writer =
        spawn_save_writer(exe, root.pack_dir(), &root.child_path("writer-slot1")?, 1)?;
    let slot1_path = PathBuf::from(&wrong_slot_writer.slot_file);
    let slot1_bytes = fs::read(&slot1_path).map_err(|e| {
        format!(
            "cannot read writer-slot1 file {}: {e}",
            slot1_path.display()
        )
    })?;
    RetailSlot::from_bytes(&slot1_bytes, 1)
        .map_err(|e| format!("expected valid slot 1 save from writer: {e}"))?;
    if !matches!(
        RetailSlot::from_bytes(&slot1_bytes, 0),
        Err(SaveError::ChecksumMismatch { slot: 0, .. })
    ) {
        return Err("slot-1 save placed into slot 0 did not fail checksum check".into());
    }

    let wrong_slot_reader = spawn_continue_reader(
        exe,
        root.pack_dir(),
        &root.child_path("reader-wrong-slot")?,
        Some(&slot1_path),
        ContinueExpectation::RefuseAtTitle,
    )?;
    if wrong_slot_reader.pid == wrong_slot_writer.pid {
        return Err("wrong-slot writer and reader unexpectedly shared PID".into());
    }
    if wrong_slot_reader.seeded_sha256.as_deref() != Some(wrong_slot_writer.disk_sha256.as_str()) {
        return Err("wrong-slot reader seeded SHA-256 mismatch".into());
    }
    let slot1_after = fs::read(&slot1_path).map_err(|e| {
        format!(
            "cannot re-read writer-slot1 file after reader {}: {e}",
            slot1_path.display()
        )
    })?;
    if sha256_hex(&slot1_after) != wrong_slot_writer.disk_sha256 {
        return Err("writer-slot1 file was mutated during wrong-slot reader run".into());
    }

    root.verify_pack_untouched()?;

    let detail = format!(
        "refused missing(pid={}), corrupt(w={} r={}), wrong_slot(w={} r={})",
        missing_reader.pid,
        corrupt_writer.pid,
        corrupt_reader.pid,
        wrong_slot_writer.pid,
        wrong_slot_reader.pid,
    );
    let receipt = SaveMutationsReceipt {
        orchestrator_pid,
        missing_reader,
        corrupt_writer,
        corrupt_reader,
        wrong_slot_writer,
        wrong_slot_reader,
        pack_sha256: root.pack_sha256().to_owned(),
    };
    write_json_receipt(&root.root_dir().join(MUTATIONS_RECEIPT_FILE), &receipt)?;

    Ok(ControlVerdict {
        name: "neg-save-mutations".into(),
        kind: ControlKind::Negative,
        passed: true,
        detail,
    })
}

pub(super) fn step_title_to_menu_dense(host: &mut PsivPreviewHost) -> Result<(), String> {
    host.step(&[primary_key(Button::Speak)])?;
    if host.session().title().map(|t| t.phase) != Some(TitlePhase::Reveal) {
        return Err("expected TitlePhase::Reveal on same step as first Speak press".into());
    }
    host.step(&[])?;
    host.step(&[primary_key(Button::Speak)])?;
    if host.session().title().map(|t| t.phase) != Some(TitlePhase::PressStart) {
        return Err("expected TitlePhase::PressStart after second Speak press".into());
    }
    host.step(&[])?;
    host.step(&[primary_key(Button::Speak)])?;
    if host.session().title().map(|t| t.phase) != Some(TitlePhase::Menu) {
        return Err("expected TitlePhase::Menu after third Speak press".into());
    }
    host.step(&[])?;
    Ok(())
}

pub(super) fn clear_field_transition_dense(
    host: &mut PsivPreviewHost,
    label: &str,
) -> Result<(), String> {
    for _ in 0..24 {
        host.step(&[])?;
    }
    if host.presenter().display().transition().is_some() {
        return Err(format!(
            "{label} field transition did not clear after 24 neutral dense steps"
        ));
    }
    Ok(())
}

fn spawn_save_writer(
    exe: &Path,
    pack_dir: &Path,
    scratch_dir: &Path,
    slot: usize,
) -> Result<SaveWriterReceipt, String> {
    let output = Command::new(exe)
        .arg("--pack")
        .arg(pack_dir)
        .arg("--scratch")
        .arg(scratch_dir)
        .arg("save-writer")
        .arg("--slot")
        .arg(slot.to_string())
        .output()
        .map_err(|e| format!("failed to launch save-writer ({}): {e}", exe.display()))?;
    if !output.status.success() {
        return Err(format!(
            "save-writer (slot {slot}) exited with {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let receipt: SaveWriterReceipt = read_json_receipt(&scratch_dir.join(WRITER_RECEIPT_FILE))?;
    if receipt.pid == std::process::id() {
        return Err("save-writer did not run in a distinct OS process".into());
    }
    if receipt.slot != slot {
        return Err(format!(
            "save-writer receipt slot {} != requested {slot}",
            receipt.slot
        ));
    }
    receipt
        .adapter
        .verify(AdapterPolicy::SoftwareVulkan)
        .map_err(|e| e.to_string())?;
    Ok(receipt)
}

fn spawn_continue_reader(
    exe: &Path,
    pack_dir: &Path,
    scratch_dir: &Path,
    seed_slot_0: Option<&Path>,
    expectation: ContinueExpectation,
) -> Result<ContinueReaderReceipt, String> {
    let expect_arg = match expectation {
        ContinueExpectation::LoadAndWalk => "load-and-walk",
        ContinueExpectation::LoadExact => "load-exact",
        ContinueExpectation::RefuseAtTitle => "refuse-at-title",
    };
    let mut cmd = Command::new(exe);
    cmd.arg("--pack")
        .arg(pack_dir)
        .arg("--scratch")
        .arg(scratch_dir)
        .arg("continue-reader")
        .arg("--expect")
        .arg(expect_arg);
    if let Some(seed) = seed_slot_0 {
        cmd.arg("--seed-slot-0").arg(seed);
    }
    let output = cmd
        .output()
        .map_err(|e| format!("failed to launch continue-reader ({}): {e}", exe.display()))?;
    if !output.status.success() {
        return Err(format!(
            "continue-reader ({expect_arg}) exited with {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let receipt: ContinueReaderReceipt = read_json_receipt(&scratch_dir.join(READER_RECEIPT_FILE))?;
    if receipt.pid == std::process::id() {
        return Err("continue-reader did not run in a distinct OS process".into());
    }
    if receipt.expectation != expectation {
        return Err(format!(
            "continue-reader receipt expectation {:?} != requested {:?}",
            receipt.expectation, expectation
        ));
    }
    receipt
        .adapter
        .verify(AdapterPolicy::SoftwareVulkan)
        .map_err(|e| e.to_string())?;
    Ok(receipt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use psiv_core::{CameraBounds, CameraEdges};
    use psiv_frame::{Coverage, Frame, Rect};

    #[test]
    fn exact_reader_requires_the_last_in_bounds_pixel_and_all_wrapping_pixels() {
        let clamped = CameraBounds::from_cells(12, 10, CameraEdges::Clamped);
        let full = crate::session_host::FULL_RECT;
        let exact = ContinueExpectation::LoadExact;
        let hall = loaded_region(exact, clamped);
        assert_eq!(hall, super::super::SANDBOX_HALL_RECT);
        let mut frame = Frame::new();
        for y in 0..160 {
            for x in 0..192 {
                if (x, y) != (191, 159) {
                    frame.put(x, y, [0; 3]);
                }
            }
        }
        assert_eq!(
            frame.covered(hall),
            Err(Coverage::Uncovered { x: 191, y: 159 })
        );
        frame.put(191, 159, [0; 3]);
        frame.covered(hall).unwrap();
        assert_eq!(
            loaded_region(ContinueExpectation::LoadAndWalk, clamped),
            full
        );
        assert_eq!(
            loaded_region(
                exact,
                CameraBounds {
                    edges: CameraEdges::Wrapping,
                    ..clamped
                }
            ),
            full
        );
        assert_eq!(
            loaded_region(
                exact,
                CameraBounds::from_cells(12, 20, CameraEdges::Clamped)
            ),
            Rect::new(0, 0, 192, 224)
        );
        assert_eq!(
            loaded_region(
                exact,
                CameraBounds::from_cells(30, 10, CameraEdges::Clamped)
            ),
            Rect::new(0, 0, 320, 160)
        );
        assert_eq!(
            loaded_region(
                exact,
                CameraBounds::from_cells(30, 30, CameraEdges::Clamped)
            ),
            full
        );
    }
}
