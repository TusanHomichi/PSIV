//! Fail-closed negative controls for unsupported render modes, path isolation,
//! corrupted readback detection, and storeless camp save refusal.

use std::fs;
use std::path::Path;

use psiv_frame::software::{RenderResidency, Unsupported};
use psiv_frame::{HEIGHT, WIDTH};
use psiv_runtime::{Button, CampPage, FrameMode, Pad, SessionSaveError};

use crate::bevy_host::verify_rgb24_exact;
use crate::isolation::{IsolatedPaths, IsolatedRoot, set_dir_private_mode, sha256_hex};
use crate::keymap::primary_key;
use crate::session_host::{BootConfig, DisplayPath, PsivPreviewHost};

use super::receipt::{AdapterPolicy, ControlKind, ControlVerdict};
use super::{SANDBOX_HALL_MAP, assert_idempotent_exact_readback};

/// Negative control 1: Walks into `SandboxHall` (`0x011`) until a random battle
/// starts, verifies the refusal before any further input and checks that
/// the next dense step recovers the field. Readback on the failed tick returns
/// with exact `Unsupported::Mode("battle")` instead of faking pixels or
/// returning a stale field frame.
///
/// # Errors
///
/// Returns an error if battle never starts OR if `rgb24()` does not return the
/// exact battle refusal.
pub fn run_neg_unsupported_battle(
    pack_dir: &Path,
    scratch_dir: &Path,
) -> Result<ControlVerdict, String> {
    let mut host = PsivPreviewHost::new(BootConfig {
        pack_dir: pack_dir.to_path_buf(),
        scratch_dir: scratch_dir.to_path_buf(),
        start_at_title: false,
        enable_battles: true,
        mount_battle_stage: false,
        attach_save_store: true,
        seed_slot_0: None,
        display_path: DisplayPath::StrictCompose,
    })?;
    host.adapter_receipt()
        .verify(AdapterPolicy::SoftwareVulkan)
        .map_err(|e| e.to_string())?;

    host.fast_step_n(&[], 22)?;
    // Walk straight north from (10, 7) onto the warp tile at (10, 2) -> SandboxHall (0x011).
    for _ in 0..300 {
        if host.session().runtime().map_id().0 == SANDBOX_HALL_MAP {
            break;
        }
        host.fast_step(&[primary_key(Button::Up)])?;
    }
    if host.session().runtime().map_id().0 != SANDBOX_HALL_MAP {
        return Err(format!(
            "expected warp into SandboxHall (0x011), got {:#x} at {:?}",
            host.session().runtime().map_id().0,
            host.session().runtime().state().cell()
        ));
    }

    // Warm caches and GPU texture on SandboxHall before triggering battle
    // (advances zero ticks, preserving deterministic encounter RNG).
    let _ = assert_idempotent_exact_readback(&mut host, "sandbox-hall-pre-battle", false)?;
    if !host.state().caches_warm() {
        return Err("expected warm render caches on SandboxHall before battle".into());
    }
    let invalidations_before_battle = host.state().cache_invalidations();

    // Pace horizontally in SandboxHall until an encounter begins.
    let mut battle_started = false;
    for leg in 0..160 {
        let target_x = if leg % 2 == 0 { 4 } else { 6 };
        let key = if host.session().runtime().state().cell().x < target_x {
            primary_key(Button::Right)
        } else {
            primary_key(Button::Left)
        };
        for _ in 0..16 {
            host.fast_step(&[key])?;
            if host.session().battle_active() {
                battle_started = true;
                break;
            }
        }
        if battle_started {
            break;
        }
    }
    if !battle_started {
        return Err("random encounter did not start in SandboxHall".into());
    }

    verify_unmounted_start(&mut host)?;
    let expected_refusal = Unsupported::Mode("battle").to_string();
    if host.state().last_render_error() != Some(expected_refusal.as_str()) {
        return Err(format!(
            "expected battle render error {expected_refusal:?} on the failed start, got {:?}",
            host.state().last_render_error()
        ));
    }
    if host.state().last_rendered_frame().is_some() {
        return Err("battle error retained last_rendered_frame".into());
    }
    if host.state().caches_warm()
        || host.state().cache_invalidations() <= invalidations_before_battle
        || host.state().render_residency() != RenderResidency::default()
    {
        return Err(format!(
            "battle error did not invalidate warm render caches: warm={} invalidations={} residency={:?}",
            host.state().caches_warm(),
            host.state().cache_invalidations(),
            host.state().render_residency(),
        ));
    }
    if !host.frame_texture_is_black() {
        return Err("battle error left non-black stale pixels in FrameTexture".into());
    }
    match host.software_frame() {
        Ok(_) => {
            return Err(
                "negative control failed: cold software_frame() succeeded during unsupported battle"
                    .into(),
            );
        }
        Err(refusal) if refusal == expected_refusal => {}
        Err(other) => {
            return Err(format!(
                "unexpected cold refusal during battle (expected {expected_refusal:?}): {other}"
            ));
        }
    }

    let clock_before = host.clock();
    for (op_name, result) in [
        ("rgb24", host.rgb24()),
        ("rerender_rgb24", host.rerender_rgb24()),
        ("force_rerender_rgb24", host.force_rerender_rgb24()),
    ] {
        match result {
            Ok(_) => {
                return Err(format!(
                    "negative control failed: {op_name}() succeeded during unsupported battle"
                ));
            }
            Err(refusal) if refusal == expected_refusal => {}
            Err(other) => {
                return Err(format!(
                    "unexpected {op_name}() refusal during battle (expected {expected_refusal:?}): {other}"
                ));
            }
        }
    }
    if host.clock() != clock_before {
        return Err(format!(
            "battle readback refusals advanced clock: {clock_before:?} -> {:?}",
            host.clock()
        ));
    }

    verify_unmounted_recovery(&mut host)?;
    assert_idempotent_exact_readback(&mut host, "recovered Hall", false)?;
    host.paths().verify_all_untouched()?;
    Ok(ControlVerdict {
        name: "neg-unsupported-battle".into(),
        kind: ControlKind::Negative,
        passed: true,
        detail: format!(
            "refused as expected: {expected_refusal} (cache_invalidations={})",
            host.state().cache_invalidations()
        ),
    })
}

/// Negative control 2: Validates `scratch_dir` first, then verifies isolation
/// refuses scratch paths inside, equal to, containing, or symlinked into the
/// mounted pack without creating any files inside the pack.
///
/// # Errors
///
/// Returns an error before any write if `scratch_dir` violates isolation, or if
/// any overlapping probe is unexpectedly accepted.
pub fn run_neg_scratch_in_pack(
    pack_dir: &Path,
    scratch_dir: &Path,
) -> Result<ControlVerdict, String> {
    let root = IsolatedRoot::create(pack_dir, scratch_dir)?;
    let illegal = root.pack_dir().join("illegal-scratch-probe");
    let refusal = match IsolatedPaths::create(root.pack_dir(), &illegal) {
        Ok(_) => return Err("negative control failed: scratch inside pack was allowed".into()),
        Err(refusal) => {
            if illegal.exists() {
                return Err("negative control failed: illegal directory was created".into());
            }
            refusal
        }
    };

    if IsolatedPaths::create(root.pack_dir(), root.pack_dir()).is_ok() {
        return Err("negative control failed: scratch equal to pack was allowed".into());
    }
    if let Some(parent) = root.pack_dir().parent()
        && IsolatedPaths::create(root.pack_dir(), parent).is_ok()
    {
        return Err("negative control failed: scratch containing pack was allowed".into());
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let pack_link = root.child_path("pack-link")?;
        symlink(root.pack_dir(), &pack_link)
            .map_err(|e| format!("cannot create probe symlink {}: {e}", pack_link.display()))?;
        let via_symlink = pack_link.join("illegal-via-symlink");
        if IsolatedPaths::create(root.pack_dir(), &via_symlink).is_ok() {
            return Err("negative control failed: scratch via pack symlink was allowed".into());
        }
        if root.pack_dir().join("illegal-via-symlink").exists() {
            return Err("negative control failed: symlink probe created dir inside pack".into());
        }
    }

    root.verify_pack_untouched()?;
    Ok(ControlVerdict {
        name: "neg-scratch-in-pack".into(),
        kind: ControlKind::Negative,
        passed: true,
        detail: format!("refused as expected: {refusal}"),
    })
}

/// Negative control 3: Validates `scratch_dir` first, creates an isolated target
/// containing a sentinel file (plus a dangling symlink on Unix), and verifies
/// `IsolatedPaths::create` refuses both without altering the sentinel.
///
/// # Errors
///
/// Returns an error before any write if `scratch_dir` violates isolation, or if
/// either refusal fails or alters the sentinel file.
pub fn run_neg_existing_scratch(
    pack_dir: &Path,
    scratch_dir: &Path,
) -> Result<ControlVerdict, String> {
    let root = IsolatedRoot::create(pack_dir, scratch_dir)?;
    let existing_target = root.child_path("existing-target")?;
    fs::create_dir(&existing_target).map_err(|e| format!("cannot pre-create target: {e}"))?;
    set_dir_private_mode(&existing_target)?;
    let sentinel = existing_target.join("sentinel.sram");
    fs::write(&sentinel, b"do-not-overwrite").map_err(|e| format!("cannot write sentinel: {e}"))?;

    let refusal = match IsolatedPaths::create(root.pack_dir(), &existing_target) {
        Ok(_) => return Err("negative control failed: pre-existing scratch was accepted".into()),
        Err(refusal) => refusal,
    };
    let after = fs::read(&sentinel).map_err(|e| format!("sentinel disappeared: {e}"))?;
    if after != b"do-not-overwrite" {
        return Err("negative control failed: sentinel file was modified".into());
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let dangling = root.child_path("dangling-target")?;
        symlink(root.root_dir().join("never-existed"), &dangling)
            .map_err(|e| format!("cannot create dangling symlink {}: {e}", dangling.display()))?;
        if IsolatedPaths::create(root.pack_dir(), &dangling).is_ok() {
            return Err("negative control failed: dangling symlink scratch was accepted".into());
        }
    }

    root.verify_pack_untouched()?;
    Ok(ControlVerdict {
        name: "neg-existing-scratch".into(),
        kind: ControlKind::Negative,
        passed: true,
        detail: format!("refused as expected: {refusal}"),
    })
}

/// Negative control 4: Flips 1 bit of a real GPU readback buffer at two
/// coordinates and verifies `verify_rgb24_exact` reports each exact pixel.
///
/// # Errors
///
/// Returns an error if the corrupted readback unexpectedly passes comparison or
/// misreports coordinates.
pub fn run_neg_corrupted_readback(
    pack_dir: &Path,
    scratch_dir: &Path,
) -> Result<ControlVerdict, String> {
    let mut host = PsivPreviewHost::new(BootConfig {
        pack_dir: pack_dir.to_path_buf(),
        scratch_dir: scratch_dir.to_path_buf(),
        start_at_title: true,
        enable_battles: false,
        mount_battle_stage: false,
        attach_save_store: true,
        seed_slot_0: None,
        display_path: DisplayPath::StrictCompose,
    })?;
    host.adapter_receipt()
        .verify(AdapterPolicy::SoftwareVulkan)
        .map_err(|e| e.to_string())?;

    let software = host.software_frame()?;
    let actual = host.rgb24()?;
    verify_rgb24_exact(software.rgb(), &actual, WIDTH, HEIGHT)?;

    let mut mutated_origin = actual.clone();
    mutated_origin[0] ^= 1;
    let origin_err = match verify_rgb24_exact(software.rgb(), &mutated_origin, WIDTH, HEIGHT) {
        Ok(()) => {
            return Err("negative control failed: origin 1-bit flip passed comparison".into());
        }
        Err(err) if err.contains("(0, 0)") => err,
        Err(err) => return Err(format!("expected (0, 0) mismatch, got: {err}")),
    };

    let mut mutated_mid = actual;
    mutated_mid[(9 * WIDTH + 17) * 3] ^= 1;
    match verify_rgb24_exact(software.rgb(), &mutated_mid, WIDTH, HEIGHT) {
        Ok(()) => return Err("negative control failed: mid-frame 1-bit flip passed".into()),
        Err(err) if err.contains("(17, 9)") => {}
        Err(err) => return Err(format!("expected (17, 9) mismatch, got: {err}")),
    }

    host.paths().verify_all_untouched()?;
    Ok(ControlVerdict {
        name: "neg-corrupted-readback".into(),
        kind: ControlKind::Negative,
        passed: true,
        detail: format!("caught 1-bit flips as expected: {origin_err}"),
    })
}

/// Negative control 5: Storeless `Session` refuses camp SAVE via normal dense
/// keyboard input, surfaces `SessionSaveError::NoDirectory` on the exact confirm
/// press frame, clears the latch on the next frame, and writes zero save files.
///
/// # Errors
///
/// Returns an error if a save succeeds, the error latch fails to surface or
/// clear, or any `.sram` file appears in scratch.
pub fn run_neg_no_store_save(
    pack_dir: &Path,
    scratch_dir: &Path,
) -> Result<ControlVerdict, String> {
    let mut host = PsivPreviewHost::new(BootConfig {
        pack_dir: pack_dir.to_path_buf(),
        scratch_dir: scratch_dir.to_path_buf(),
        start_at_title: false,
        enable_battles: true,
        mount_battle_stage: false,
        attach_save_store: false,
        seed_slot_0: None,
        display_path: DisplayPath::StrictCompose,
    })?;
    host.adapter_receipt()
        .verify(AdapterPolicy::SoftwareVulkan)
        .map_err(|e| e.to_string())?;

    for _ in 0..22 {
        host.step(&[])?;
    }
    host.step(&[primary_key(Button::Start)])?;
    if host.session().camp_view().map(|v| v.page) != Some(CampPage::SystemRoot) {
        return Err("storeless control: Tab did not open CampPage::SystemRoot".into());
    }
    host.step(&[])?;
    host.step(&[primary_key(Button::Speak)])?;
    if host.session().camp_view().map(|v| v.page) != Some(CampPage::SaveSlots) {
        return Err("storeless control: Enter did not open CampPage::SaveSlots".into());
    }
    host.step(&[])?;

    // Confirm SAVE slot 0: sample save latches on the EXACT press frame.
    host.step(&[primary_key(Button::Speak)])?;
    if host.session().camp_view().map(|v| v.page) != Some(CampPage::SaveResult) {
        return Err("storeless control: Enter did not reach CampPage::SaveResult".into());
    }
    if host.state().last_camp_save_written().is_some() {
        return Err("negative control failed: storeless session reported a save write".into());
    }
    let expected_err = SessionSaveError::NoDirectory.to_string();
    let Some(err) = host.state().last_camp_save_error().map(str::to_owned) else {
        return Err("negative control failed: storeless session emitted no save refusal".into());
    };
    if err != expected_err {
        return Err(format!(
            "unexpected storeless save error: expected {expected_err:?}, got {err:?}"
        ));
    }

    // Release key: sticky save error flag MUST clear on the very next frame.
    host.step(&[])?;
    if host.state().last_camp_save_written().is_some()
        || host.state().last_camp_save_error().is_some()
    {
        return Err(format!(
            "storeless save error latch stayed sticky on release frame: written={:?} error={:?}",
            host.state().last_camp_save_written(),
            host.state().last_camp_save_error()
        ));
    }

    let entries = fs::read_dir(host.paths().save_dir())
        .map_err(|e| format!("cannot list save_dir: {e}"))?
        .count();
    if entries != 0 {
        return Err(format!(
            "negative control failed: {entries} file(s) appeared in save_dir without SaveStore"
        ));
    }

    host.paths().verify_all_untouched()?;
    Ok(ControlVerdict {
        name: "neg-no-store-save".into(),
        kind: ControlKind::Negative,
        passed: true,
        detail: format!("refused as expected: {err}"),
    })
}

/// Negative control 7: Verifies unobserved Title advances (while
/// `main_frame_count == 0`) and mid-tick Field draws fail closed across cold
/// and warm `compose_frame`, invalidate warm `RenderCaches`, clear
/// `FrameTexture` to black without advancing clocks, and recover cleanly once
/// the mid-tick observation completes.
///
/// # Errors
///
/// Returns an error before any write if `scratch_root` violates isolation, or
/// if any stale refusal, cache invalidation, texture clear, or recovery fails.
pub fn run_neg_stale_observation(
    pack_dir: &Path,
    scratch_root: &Path,
) -> Result<ControlVerdict, String> {
    let root = IsolatedRoot::create(pack_dir, scratch_root)?;
    let expected_stale =
        Unsupported::Stage("presentation state is not observed for this session frame".into())
            .to_string();

    // 1. Unobserved Title advance (main_frame_count stays 0, frame_dirty stays false).
    let mut title_host = PsivPreviewHost::new(BootConfig {
        pack_dir: root.pack_dir().to_path_buf(),
        scratch_dir: root.child_path("stale-title")?,
        start_at_title: true,
        enable_battles: false,
        mount_battle_stage: false,
        attach_save_store: false,
        seed_slot_0: None,
        display_path: DisplayPath::StrictCompose,
    })?;
    title_host
        .adapter_receipt()
        .verify(AdapterPolicy::SoftwareVulkan)
        .map_err(|e| e.to_string())?;
    let _ = assert_idempotent_exact_readback(&mut title_host, "stale-title-boot", true)?;
    if !title_host.state().caches_warm() || title_host.state().cache_invalidations() != 0 {
        return Err("expected warm title caches before unobserved advance".into());
    }

    title_host.probe_unobserved_session_step(Pad::new(Button::Speak));
    let title_clock = title_host.clock();
    match title_host.software_frame() {
        Ok(_) => return Err("cold software_frame() accepted unobserved Title advance".into()),
        Err(err) if err == expected_stale => {}
        Err(other) => {
            return Err(format!(
                "unexpected cold refusal on unobserved Title (expected {expected_stale:?}): {other}"
            ));
        }
    }
    for (op_name, result) in [
        ("rgb24", title_host.rgb24()),
        ("rerender_rgb24", title_host.rerender_rgb24()),
        ("force_rerender_rgb24", title_host.force_rerender_rgb24()),
    ] {
        match result {
            Ok(_) => {
                return Err(format!(
                    "stale Title {op_name}() succeeded after unobserved advance"
                ));
            }
            Err(err) if err == expected_stale => {}
            Err(other) => {
                return Err(format!(
                    "unexpected stale Title {op_name}() error (expected {expected_stale:?}): {other}"
                ));
            }
        }
    }
    if title_host.clock() != title_clock {
        return Err("stale Title refusal advanced clock".into());
    }
    if title_host.state().caches_warm()
        || title_host.state().cache_invalidations() == 0
        || title_host.state().render_residency() != RenderResidency::default()
    {
        return Err("stale Title refusal did not invalidate warm render caches".into());
    }
    if !title_host.frame_texture_is_black() {
        return Err("stale Title refusal did not clear FrameTexture".into());
    }
    title_host.paths().verify_all_untouched()?;

    // 2. Mid-tick Field refusal -> cache invalidation + texture clear -> clean recovery.
    let mut field_host = PsivPreviewHost::new(BootConfig {
        pack_dir: root.pack_dir().to_path_buf(),
        scratch_dir: root.child_path("mid-tick-field")?,
        start_at_title: false,
        enable_battles: false,
        mount_battle_stage: false,
        attach_save_store: false,
        seed_slot_0: None,
        display_path: DisplayPath::StrictCompose,
    })?;
    field_host
        .adapter_receipt()
        .verify(AdapterPolicy::SoftwareVulkan)
        .map_err(|e| e.to_string())?;
    field_host.fast_step_n(&[], 24)?;
    let _ = assert_idempotent_exact_readback(&mut field_host, "mid-tick-field-boot", true)?;
    let invalidations_before_mid = field_host.state().cache_invalidations();

    let token = field_host.probe_begin_mid_tick();
    let mid_clock = field_host.clock();
    match field_host.software_frame() {
        Ok(_) => return Err("cold software_frame() accepted mid-tick Field state".into()),
        Err(err) if err == expected_stale => {}
        Err(other) => {
            return Err(format!(
                "unexpected cold mid-tick refusal (expected {expected_stale:?}): {other}"
            ));
        }
    }
    for (op_name, result) in [
        ("rgb24", field_host.rgb24()),
        ("rerender_rgb24", field_host.rerender_rgb24()),
    ] {
        match result {
            Ok(_) => return Err(format!("mid-tick Field {op_name}() succeeded")),
            Err(err) if err == expected_stale => {}
            Err(other) => {
                return Err(format!(
                    "unexpected mid-tick Field {op_name}() error (expected {expected_stale:?}): {other}"
                ));
            }
        }
    }
    if field_host.clock() != mid_clock {
        return Err("mid-tick Field refusal advanced clock".into());
    }
    if field_host.state().caches_warm()
        || field_host.state().cache_invalidations() <= invalidations_before_mid
        || field_host.state().render_residency() != RenderResidency::default()
    {
        return Err("mid-tick Field refusal did not invalidate warm render caches".into());
    }
    if !field_host.frame_texture_is_black() {
        return Err("mid-tick Field refusal did not clear FrameTexture".into());
    }

    // Finish the in-flight tick and verify clean recovery from invalidated caches.
    field_host.probe_finish_mid_tick(token, Pad::NEUTRAL);
    let recovered_rgb =
        assert_idempotent_exact_readback(&mut field_host, "mid-tick-field-recovered", true)?;
    if !field_host.state().caches_warm() {
        return Err("recovered Field host did not re-warm caches".into());
    }
    if field_host.frame_texture_is_black() {
        return Err("recovered Field host still has black FrameTexture".into());
    }
    field_host.paths().verify_all_untouched()?;
    root.verify_pack_untouched()?;

    Ok(ControlVerdict {
        name: "neg-stale-observation".into(),
        kind: ControlKind::Negative,
        passed: true,
        detail: format!(
            "refused stale title & mid-tick field with cache clear, recovered rgb_sha256={}",
            &sha256_hex(&recovered_rgb)[..12]
        ),
    })
}

/// Inspect the failure while the failed encounter is still the current frame.
pub(super) fn verify_unmounted_start(host: &mut PsivPreviewHost) -> Result<(), String> {
    let before = host.clock();
    if !host.session().battle_active()
        || !host
            .state()
            .last_effects()
            .is_some_and(|effects| effects.battle.abort_battle)
    {
        return Err("unmounted encounter did not request recovery on its first frame".into());
    }
    let expected = Unsupported::Mode("battle").to_string();
    if host.rgb24().err().as_deref() != Some(expected.as_str()) || host.clock() != before {
        return Err("expected battle refusal without advancing the encounter".into());
    }
    Ok(())
}

pub(super) fn verify_unmounted_recovery(host: &mut PsivPreviewHost) -> Result<(), String> {
    host.step(&[])?;
    if host.session().battle_active()
        || host.state().last_frame_mode() != Some(FrameMode::Field)
        || host.state().last_render_error().is_some()
    {
        return Err("the next input failed to restore the field after the unmounted battle".into());
    }
    host.software_frame()?
        .covered(super::SANDBOX_HALL_RECT)
        .map_err(|e| format!("recovered Hall coverage gap: {e}"))
}
