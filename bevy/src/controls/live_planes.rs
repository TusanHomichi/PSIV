//! Launchable positive and negative GPU controls for PSIV's separate live
//! Bevy display path (`DisplayPath::LivePlanes`) over `psiv_frame`'s shared
//! `StagePlane`, `WindowPlane`, `FieldCanvas`, bound `PresentationState`, and
//! `HostEffects`.

use std::path::Path;

use bevy::prelude::KeyCode;
use psiv_frame::battle::stage::BattleEntered;
use psiv_frame::software::Unsupported;
use psiv_frame::{HEIGHT, Rect, WIDTH};
use psiv_runtime::{Button, CampPage, FrameMode, Pad, TitlePhase, TitleWindow};

use crate::bevy_host::{verify_covered_rect_exact, verify_rgb24_exact};
use crate::isolation::{IsolatedRoot, sha256_hex};
use crate::keymap::primary_key;
use crate::live_planes::{
    ABOVE_WINDOWS_COVER_Z, FIELD_PLANE_Z, SCENE_COVER_Z, STAGE_PLANE_Z, WINDOW_PLANE_Z,
    psiv_top_left_to_world, surface_camera_center,
};
use crate::session_host::{BootConfig, DisplayPath, FULL_RECT, PsivPreviewHost, SimClock};

use super::receipt::{AdapterPolicy, ControlKind, ControlVerdict};
use super::{
    SANDBOX_HALL_MAP, SANDBOX_TOWN_MAP, assert_flat_telemetry, pulse_fast, walk_to_cell_fast,
};

const SANDBOX_HALL_RECT: Rect = Rect::new(0, 0, 192, 160);

/// Positive GPU control: Drives `DisplayPath::LivePlanes` (shared `StagePlane`,
/// `WindowPlane`, `FieldCanvas`, bound `PresentationState`, and `HostEffects`)
/// through ordinary sandbox keyboard input across:
/// - Title Sega blue ramp -> Menu -> START -> `GameStart` wipe (`z = 600`),
/// - `SandboxTown` world movement -> Guide NPC dialogue (`z = 1000` over `z = 5`)
///   -> Camp SystemRoot open/close,
/// - stationary zero-tick skip, forced re-sync skip, and explicit cache
///   invalidation cold-to-warm rebuild,
/// - skip-render warp into `SandboxHall` (`192x160` covered) -> random battle
///   entry screen (`z = 1100`) -> loading sweep (`z = 550`) -> active battle ->
///   RUN escape -> return to `SandboxHall`,
/// - dense and skipped draws with `DisplayPath::LivePlanes`.
///
/// Compare each GPU readback against a cold strict render using
/// `Renderer::compose_frame` frames where covered.
///
/// # Errors
///
/// Returns an error if any isolation, adapter, visibility, z-order, coordinate,
/// upload/skip, clock, telemetry, or pixel-exact comparison fails.
pub fn run_live_planes_flow(
    pack_dir: &Path,
    scratch_root: &Path,
) -> Result<ControlVerdict, String> {
    let root = IsolatedRoot::create(pack_dir, scratch_root)?;

    let mut host = PsivPreviewHost::new(BootConfig {
        pack_dir: root.pack_dir().to_path_buf(),
        scratch_dir: root.child_path("live-main")?,
        start_at_title: true,
        enable_battles: true,
        mount_battle_stage: true,
        attach_save_store: true,
        seed_slot_0: None,
        display_path: DisplayPath::LivePlanes,
    })?;
    host.adapter_receipt()
        .verify(AdapterPolicy::SoftwareVulkan)
        .map_err(|e| e.to_string())?;
    let base_telemetry = host.telemetry();

    // 1. Title Sega blue ramp on StagePlane (z = 550) + stationary skip.
    let uploads_before_sega_skip = host.state().render_uploads();
    host.fast_step_n(&[], 50)?;
    if host.state().render_uploads() != uploads_before_sega_skip {
        return Err("live-planes fast_step uploaded frames during Title Sega advance".into());
    }
    let sega_rgb = assert_live_exact_readback(&mut host, "live-title-sega", FULL_RECT)?;
    let sega_snap = require_live_snap(&host)?;
    if !sega_snap.stage_visible
        || !sega_snap.title_art_loaded
        || sega_snap.field_visible
        || sega_snap.window_visible
        || sega_snap.picture_visible
    {
        return Err(format!("unexpected Title visibility: {sega_snap:?}"));
    }
    if sega_snap.clear_color_rgb[2] <= 160 {
        return Err(format!(
            "expected Sega peak blue clear color at tick 50, got {:?}",
            sega_snap.clear_color_rgb
        ));
    }
    if sega_snap.stage_translation != psiv_top_left_to_world(0.0, 0.0, STAGE_PLANE_Z)
        || sega_snap.camera_translation != surface_camera_center((0, 0))
    {
        return Err(format!(
            "unexpected Title coordinates: stage={:?} cam={:?}",
            sega_snap.stage_translation, sega_snap.camera_translation
        ));
    }

    // Forced zero-tick re-sync hits StagePlane's dirty key (0 new uploads, skip counter increments).
    let clock_before_force = host.clock();
    let forced_sega = host.force_rerender_rgb24()?;
    let after_force_snap = require_live_snap(&host)?;
    if host.clock() != clock_before_force {
        return Err("live-planes force_rerender_rgb24 advanced clock".into());
    }
    if after_force_snap.counters.stage_uploads != sega_snap.counters.stage_uploads
        || after_force_snap.counters.skipped_uploads <= sega_snap.counters.skipped_uploads
    {
        return Err(format!(
            "expected stationary StagePlane skip on force_rerender: before={:?} after={:?}",
            sega_snap.counters, after_force_snap.counters
        ));
    }
    verify_rgb24_exact(&sega_rgb, &forced_sega, WIDTH, HEIGHT)?;

    // 2. Ordinary keyboard input: Title -> Menu -> START -> GameStart wipe -> SandboxTown Field.
    let speak = [primary_key(Button::Speak)];
    for keys in [&speak[..], &[], &speak[..], &[], &speak[..], &[]] {
        host.step(keys)?;
    }
    let menu_view = host
        .session()
        .title()
        .ok_or_else(|| "live-planes expected TitlePhase::Menu".to_owned())?;
    if menu_view.phase != TitlePhase::Menu || menu_view.window != TitleWindow::NoSave {
        return Err(format!("unexpected live-planes title menu: {menu_view:?}"));
    }
    let _ = assert_live_exact_readback(&mut host, "live-title-menu", FULL_RECT)?;

    // Confirm START -> GameStart wipe at age 0 (full black) and age 4 (4 wipe rects at z = 600).
    host.step(&speak)?;
    if host.session().title().is_some() || host.session().runtime().map_id().0 != SANDBOX_TOWN_MAP {
        return Err("live-planes START did not enter SandboxTown".into());
    }
    let wipe0_snap = require_live_snap(&host)?;
    if wipe0_snap.title_art_loaded
        || wipe0_snap.stage_visible
        || !wipe0_snap.field_visible
        || wipe0_snap.active_transition_rects != 1
        || wipe0_snap.transition_z != Some(SCENE_COVER_Z)
    {
        return Err(format!(
            "unexpected GameStart age 0 plane state: {wipe0_snap:?}"
        ));
    }
    host.fast_step_n(&[], 4)?;
    let wipe4_rgb = assert_live_exact_readback(&mut host, "live-gamestart-wipe4", FULL_RECT)?;
    let wipe4_snap = require_live_snap(&host)?;
    if wipe4_snap.active_transition_rects != 4 || wipe4_snap.transition_z != Some(SCENE_COVER_Z) {
        return Err(format!(
            "expected 4 GameStart wipe rects at z={SCENE_COVER_Z}, got {wipe4_snap:?}"
        ));
    }

    host.fast_step_n(&[], 20)?;
    if host.presenter().display().transition().is_some() {
        return Err("live-planes GameStart fade did not clear".into());
    }
    let town_rgb = assert_live_exact_readback(&mut host, "live-town-idle", FULL_RECT)?;
    if town_rgb == wipe4_rgb {
        return Err("settled SandboxTown matched mid-wipe frame".into());
    }

    // Explicit cache invalidation + zero-tick cold-to-warm rebuild matches bit-for-bit.
    let clock_town = host.clock();
    let field_uploads_before_inv = require_live_snap(&host)?.counters.field_uploads;
    host.invalidate_caches();
    if host.state().caches_warm() {
        return Err("invalidate_caches did not clear caches_warm on LivePlanes".into());
    }
    let rebuilt_town = host.rerender_rgb24()?;
    if host.clock() != clock_town {
        return Err("post-invalidation live rerender advanced clock".into());
    }
    let after_inv_snap = require_live_snap(&host)?;
    if after_inv_snap.counters.field_uploads <= field_uploads_before_inv {
        return Err("post-invalidation live rerender did not re-upload FieldCanvas".into());
    }
    verify_rgb24_exact(&town_rgb, &rebuilt_town, WIDTH, HEIGHT)?;

    // 3. World walk to (12, 7) + Guide NPC dialogue (`WindowPlane` z=1000 over `FieldCanvas` z=5).
    walk_to_cell_fast(&mut host, 12, 7)?;
    pulse_fast(&mut host, Button::Up, 2, 2)?;
    pulse_fast(&mut host, Button::Speak, 2, 12)?;
    if !host.session().runtime().dialogue_open() {
        return Err("live-planes Guide NPC dialogue did not open".into());
    }
    let dialogue_rgb = assert_live_exact_readback(&mut host, "live-town-dialogue", FULL_RECT)?;
    let dlg_snap = require_live_snap(&host)?;
    let (cam_x, cam_y) = host.session().runtime().camera().position();
    if !dlg_snap.field_visible
        || !dlg_snap.window_visible
        || dlg_snap.stage_visible
        || dlg_snap.camera_translation != surface_camera_center((cam_x, cam_y))
        || dlg_snap.field_translation
            != psiv_top_left_to_world(cam_x as f32, cam_y as f32, FIELD_PLANE_Z)
        || dlg_snap.window_translation
            != psiv_top_left_to_world(cam_x as f32, cam_y as f32, WINDOW_PLANE_Z)
    {
        return Err(format!(
            "unexpected Dialogue live-plane coordinates/visibility: {dlg_snap:?}"
        ));
    }

    // Dismiss dialogue -> WindowPlane hides cleanly.
    let mut pace = psiv_runtime::RetailPace::default();
    for _ in 0..600 {
        let runtime = host.session().runtime();
        if !runtime.dialogue_open() {
            break;
        }
        host.step(if pace.press(runtime) { &speak } else { &[] })?;
    }
    host.step(&[])?;
    if host.session().runtime().dialogue_open() {
        return Err("live-planes dialogue did not close".into());
    }
    let post_dlg_snap = require_live_snap(&host)?;
    if post_dlg_snap.window_visible || !post_dlg_snap.field_visible {
        return Err(format!(
            "WindowPlane stayed visible after dialogue close: {post_dlg_snap:?}"
        ));
    }

    // 4. Camp SystemRoot open/close: WindowPlane uploads while stationary FieldCanvas skips.
    let field_uploads_before_camp = post_dlg_snap.counters.field_uploads;
    let win_uploads_before_camp = post_dlg_snap.counters.window_uploads;
    host.step(&[primary_key(Button::Start)])?;
    if host.session().camp_view().map(|v| v.page) != Some(CampPage::SystemRoot) {
        return Err("live-planes Tab did not open CampPage::SystemRoot".into());
    }
    let camp_rgb = assert_live_exact_readback(&mut host, "live-town-camp", FULL_RECT)?;
    let camp_snap = require_live_snap(&host)?;
    if !camp_snap.window_visible
        || !camp_snap.field_visible
        || camp_snap.counters.window_uploads <= win_uploads_before_camp
        || camp_snap.counters.field_uploads != field_uploads_before_camp
    {
        return Err(format!(
            "unexpected Camp plane upload/visibility behavior: {camp_snap:?}"
        ));
    }
    host.step(&[])?;
    host.step(&[primary_key(Button::Cancel)])?;
    if host.session().camp_view().is_some() {
        return Err("live-planes Cancel did not close Camp".into());
    }
    if require_live_snap(&host)?.window_visible {
        return Err("WindowPlane remained visible after Camp close".into());
    }

    // 5. Skip-render warp into SandboxHall (0x011) -> random battle transition -> RUN escape.
    walk_to_cell_fast(&mut host, 10, 7)?;
    let uploads_before_warp = host.state().render_uploads();
    for _ in 0..300 {
        if host.session().runtime().map_id().0 == SANDBOX_HALL_MAP {
            break;
        }
        host.fast_step(&[primary_key(Button::Up)])?;
    }
    if host.session().runtime().map_id().0 != SANDBOX_HALL_MAP {
        return Err("live-planes did not warp into SandboxHall".into());
    }
    for _ in 0..100 {
        if host.presenter().display().transition().is_none() {
            break;
        }
        host.fast_step(&[])?;
    }
    if host.state().render_uploads() != uploads_before_warp {
        return Err("live-planes fast-step warp uploaded intermediate frames".into());
    }
    let hall_rgb = assert_live_exact_readback(&mut host, "live-hall-idle", SANDBOX_HALL_RECT)?;

    let mut saw_entry_screen = false;
    let mut saw_loading_sweep = false;
    let mut battle_rgb = Vec::new();
    for leg in 0..160 {
        let target_x = if leg % 2 == 0 { 4 } else { 6 };
        let key = if host.session().runtime().state().cell().x < target_x {
            primary_key(Button::Right)
        } else {
            primary_key(Button::Left)
        };
        for _ in 0..16 {
            let held: &[KeyCode] =
                if host.presenter().stage().loading() || host.session().battle_active() {
                    &[]
                } else {
                    std::slice::from_ref(&key)
                };
            host.step(held)?;
            let snap = require_live_snap(&host)?;
            if !saw_entry_screen && snap.transition_z == Some(ABOVE_WINDOWS_COVER_Z) {
                let _ =
                    assert_live_exact_readback(&mut host, "live-battle-entry-screen", FULL_RECT)?;
                saw_entry_screen = true;
            }
            if host.presenter().stage().loading() && !saw_loading_sweep {
                if host.state().last_effects().and_then(|e| e.battle.entered)
                    != Some(BattleEntered::Loading)
                {
                    return Err(
                        "expected HostEffects BattleEntered::Loading on first sweep tick".into(),
                    );
                }
                if !snap.stage_visible
                    || snap.field_visible
                    || snap.window_visible
                    || snap.camera_translation != surface_camera_center((0, 0))
                {
                    return Err(format!("unexpected battle loading plane state: {snap:?}"));
                }
                let _ = assert_live_exact_readback(&mut host, "live-battle-loading", FULL_RECT)?;
                saw_loading_sweep = true;
            }
            if host.session().battle_active()
                && host.presenter().battle_active()
                && host.presenter().stage().view().is_some_and(|v| v.ready)
            {
                if !snap.stage_visible
                    || snap.field_visible
                    || snap.window_visible
                    || snap.stage_translation != psiv_top_left_to_world(0.0, 0.0, STAGE_PLANE_Z)
                    || snap.camera_translation != surface_camera_center((0, 0))
                {
                    return Err(format!("unexpected active battle plane state: {snap:?}"));
                }
                battle_rgb =
                    assert_live_exact_readback(&mut host, "live-battle-active", FULL_RECT)?;
                break;
            }
        }
        if !battle_rgb.is_empty() {
            break;
        }
    }
    if !saw_loading_sweep || battle_rgb.is_empty() {
        return Err(format!(
            "live-planes random battle did not reach loading + active ready state (loading={saw_loading_sweep})"
        ));
    }

    // Escape battle via RUN using ordinary keyboard input.
    let up_key = [primary_key(Button::Up)];
    let speak_key = [primary_key(Button::Speak)];
    let mut escaped = false;
    let mut toggle = false;
    for _ in 0..600 {
        let keys: &[KeyCode] = if let Some(view) = host.presenter().stage().view() {
            toggle = !toggle;
            if !toggle {
                &[]
            } else if view.ready && view.cursor != 2 {
                &up_key
            } else {
                &speak_key
            }
        } else {
            &[]
        };
        host.step(keys)?;
        if host
            .state()
            .last_effects()
            .is_some_and(|effects| effects.battle.closed)
        {
            escaped = true;
            break;
        }
    }
    if !escaped {
        return Err("live-planes RUN escape did not close battle".into());
    }
    host.step(&[])?;
    let returned_snap = require_live_snap(&host)?;
    let returned_cam = host.session().runtime().camera().position();
    if returned_snap.stage_visible
        || !returned_snap.field_visible
        || returned_snap.window_visible
        || returned_snap.camera_translation != surface_camera_center(returned_cam)
    {
        return Err(format!(
            "unexpected post-battle field restoration state: {returned_snap:?}"
        ));
    }
    let post_battle_hall_rgb =
        assert_live_exact_readback(&mut host, "live-hall-post-battle", SANDBOX_HALL_RECT)?;

    let end_telemetry = host.telemetry();
    assert_flat_telemetry(base_telemetry, end_telemetry)?;
    host.paths().verify_all_untouched()?;

    // 6. Skip-render vs dense-step equivalence on DisplayPath::LivePlanes.
    verify_live_fast_vs_dense(&root)?;
    root.verify_pack_untouched()?;

    Ok(ControlVerdict {
        name: "live-planes-flow".into(),
        kind: ControlKind::Positive,
        passed: true,
        detail: format!(
            "sega={} town={} dlg={} camp={} hall={} battle={} post_hall={} entry_screen={} uploads={} skips={}",
            &sha256_hex(&sega_rgb)[..8],
            &sha256_hex(&town_rgb)[..8],
            &sha256_hex(&dialogue_rgb)[..8],
            &sha256_hex(&camp_rgb)[..8],
            &sha256_hex(&hall_rgb)[..8],
            &sha256_hex(&battle_rgb)[..8],
            &sha256_hex(&post_battle_hall_rgb)[..8],
            saw_entry_screen,
            returned_snap.counters.total_uploads(),
            returned_snap.counters.skipped_uploads,
        ),
    })
}

/// Negative GPU control: Verifies unobserved Title advances, mid-tick Field
/// draws (+ recovery), and unmounted battles fail closed on
/// `DisplayPath::LivePlanes`, invalidating caches, clearing all four plane
/// textures to transparent, hiding all sprites, and preserving simulation
/// clocks.
///
/// # Errors
///
/// Returns an error if any refusal, plane clear, sprite hide, clock invariant,
/// recovery, or pack-immutability assertion fails.
pub fn run_neg_live_planes_errors(
    pack_dir: &Path,
    scratch_root: &Path,
) -> Result<ControlVerdict, String> {
    let root = IsolatedRoot::create(pack_dir, scratch_root)?;
    let expected_stale =
        Unsupported::Stage("presentation state is not observed for this session frame".into())
            .to_string();

    // 1. Unobserved Title advance on LivePlanes.
    let mut title_host = PsivPreviewHost::new(BootConfig {
        pack_dir: root.pack_dir().to_path_buf(),
        scratch_dir: root.child_path("live-stale-title")?,
        start_at_title: true,
        enable_battles: false,
        mount_battle_stage: false,
        attach_save_store: false,
        seed_slot_0: None,
        display_path: DisplayPath::LivePlanes,
    })?;
    title_host
        .adapter_receipt()
        .verify(AdapterPolicy::SoftwareVulkan)
        .map_err(|e| e.to_string())?;
    let _ = assert_live_exact_readback(&mut title_host, "live-neg-title-boot", FULL_RECT)?;

    title_host.probe_unobserved_session_step(Pad::new(Button::Speak));
    let title_clock = title_host.clock();
    assert_all_readbacks_refuse(&mut title_host, &expected_stale, "live stale Title")?;
    if title_host.clock() != title_clock {
        return Err("live stale Title refusal advanced clock".into());
    }
    if title_host.state().caches_warm() || !title_host.live_plane_textures_are_clear() {
        return Err(
            "live stale Title refusal did not invalidate caches and clear all planes".into(),
        );
    }
    title_host.paths().verify_all_untouched()?;

    // 2. Mid-tick Field refusal -> clear all planes -> clean recovery.
    let mut field_host = PsivPreviewHost::new(BootConfig {
        pack_dir: root.pack_dir().to_path_buf(),
        scratch_dir: root.child_path("live-mid-tick-field")?,
        start_at_title: false,
        enable_battles: false,
        mount_battle_stage: false,
        attach_save_store: false,
        seed_slot_0: None,
        display_path: DisplayPath::LivePlanes,
    })?;
    field_host
        .adapter_receipt()
        .verify(AdapterPolicy::SoftwareVulkan)
        .map_err(|e| e.to_string())?;
    field_host.fast_step_n(&[], 24)?;
    let _ = assert_live_exact_readback(&mut field_host, "live-neg-field-boot", FULL_RECT)?;

    let token = field_host.probe_begin_mid_tick();
    let mid_clock = field_host.clock();
    assert_all_readbacks_refuse(&mut field_host, &expected_stale, "live mid-tick Field")?;
    if field_host.clock() != mid_clock {
        return Err("live mid-tick Field refusal advanced clock".into());
    }
    if field_host.state().caches_warm() || !field_host.live_plane_textures_are_clear() {
        return Err("live mid-tick Field refusal did not clear all planes and hide sprites".into());
    }

    field_host.probe_finish_mid_tick(token, Pad::NEUTRAL);
    let recovered_rgb =
        assert_live_exact_readback(&mut field_host, "live-neg-field-recovered", FULL_RECT)?;
    if !require_live_snap(&field_host)?.field_visible || field_host.live_plane_textures_are_clear()
    {
        return Err("live mid-tick Field did not restore FieldCanvas visibility/pixels".into());
    }
    field_host.paths().verify_all_untouched()?;

    // 3. Unmounted battle on LivePlanes refuses with exact Unsupported::Mode("battle").
    let mut battle_host = PsivPreviewHost::new(BootConfig {
        pack_dir: root.pack_dir().to_path_buf(),
        scratch_dir: root.child_path("live-unmounted-battle")?,
        start_at_title: false,
        enable_battles: true,
        mount_battle_stage: false,
        attach_save_store: false,
        seed_slot_0: None,
        display_path: DisplayPath::LivePlanes,
    })?;
    battle_host
        .adapter_receipt()
        .verify(AdapterPolicy::SoftwareVulkan)
        .map_err(|e| e.to_string())?;
    battle_host.fast_step_n(&[], 22)?;
    for _ in 0..300 {
        if battle_host.session().runtime().map_id().0 == SANDBOX_HALL_MAP {
            break;
        }
        battle_host.fast_step(&[primary_key(Button::Up)])?;
    }
    if battle_host.session().runtime().map_id().0 != SANDBOX_HALL_MAP {
        return Err("live unmounted-battle control did not warp into SandboxHall".into());
    }
    for _ in 0..100 {
        if battle_host.presenter().display().transition().is_none() {
            break;
        }
        battle_host.fast_step(&[])?;
    }
    let _ = assert_live_exact_readback(
        &mut battle_host,
        "live-neg-hall-pre-battle",
        SANDBOX_HALL_RECT,
    )?;

    let mut started = false;
    for leg in 0..160 {
        let target_x = if leg % 2 == 0 { 4 } else { 6 };
        let key = if battle_host.session().runtime().state().cell().x < target_x {
            primary_key(Button::Right)
        } else {
            primary_key(Button::Left)
        };
        for _ in 0..16 {
            battle_host.fast_step(&[key])?;
            if battle_host.session().battle_active() {
                started = true;
                break;
            }
        }
        if started {
            break;
        }
    }
    if !started {
        return Err("live unmounted-battle control did not trigger encounter".into());
    }
    battle_host.step(&[])?;
    if !battle_host.session().battle_active()
        || battle_host.state().last_frame_mode() != Some(FrameMode::Battle)
    {
        return Err("expected active unmounted battle after dense step".into());
    }
    let expected_battle = Unsupported::Mode("battle").to_string();
    if battle_host.state().last_render_error() != Some(expected_battle.as_str()) {
        return Err(format!(
            "expected live unmounted battle error {expected_battle:?}, got {:?}",
            battle_host.state().last_render_error()
        ));
    }
    let battle_clock = battle_host.clock();
    assert_all_readbacks_refuse(&mut battle_host, &expected_battle, "live unmounted battle")?;
    if battle_host.clock() != battle_clock {
        return Err("live unmounted battle refusal advanced clock".into());
    }
    if battle_host.state().caches_warm() || !battle_host.live_plane_textures_are_clear() {
        return Err(
            "live unmounted battle did not clear all plane textures and hide sprites".into(),
        );
    }
    battle_host.paths().verify_all_untouched()?;
    root.verify_pack_untouched()?;

    Ok(ControlVerdict {
        name: "neg-live-planes-errors".into(),
        kind: ControlKind::Negative,
        passed: true,
        detail: format!(
            "refused stale title, mid-tick field (recovered {}), and unmounted battle with all planes cleared",
            &sha256_hex(&recovered_rgb)[..12]
        ),
    })
}

fn verify_live_fast_vs_dense(root: &IsolatedRoot) -> Result<(), String> {
    let mut dense = PsivPreviewHost::new(BootConfig {
        pack_dir: root.pack_dir().to_path_buf(),
        scratch_dir: root.child_path("live-dense")?,
        start_at_title: false,
        enable_battles: true,
        mount_battle_stage: true,
        attach_save_store: false,
        seed_slot_0: None,
        display_path: DisplayPath::LivePlanes,
    })?;
    let mut fast = PsivPreviewHost::new(BootConfig {
        pack_dir: root.pack_dir().to_path_buf(),
        scratch_dir: root.child_path("live-fast")?,
        start_at_title: false,
        enable_battles: true,
        mount_battle_stage: true,
        attach_save_store: false,
        seed_slot_0: None,
        display_path: DisplayPath::LivePlanes,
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
        return Err("live-planes fast host uploaded during fast_step sequence".into());
    }
    if dense.clock() != fast.clock() {
        return Err("live-planes fast vs dense clock divergence".into());
    }
    let dense_rgb = assert_live_exact_readback(&mut dense, "live-dense-end", FULL_RECT)?;
    let fast_rgb = assert_live_exact_readback(&mut fast, "live-fast-end", FULL_RECT)?;
    verify_rgb24_exact(&dense_rgb, &fast_rgb, WIDTH, HEIGHT)
        .map_err(|e| format!("live-planes fast vs dense RGB24 diverged: {e}"))?;
    dense.paths().verify_all_untouched()?;
    fast.paths().verify_all_untouched()?;
    Ok(())
}

fn require_live_snap(
    host: &PsivPreviewHost,
) -> Result<crate::live_planes::LivePlanesSnapshot, String> {
    host.live_planes_snapshot()
        .ok_or_else(|| "expected DisplayPath::LivePlanes snapshot".to_owned())
}

fn assert_live_exact_readback(
    host: &mut PsivPreviewHost,
    label: &str,
    covered_region: Rect,
) -> Result<Vec<u8>, String> {
    let before: SimClock = host.clock();
    let expected = host.software_frame()?;
    let first = host.rgb24()?;
    if host.clock() != before {
        return Err(format!("{label}: first live rgb24() advanced clock"));
    }
    verify_covered_rect_exact(&expected, &first, covered_region)
        .map_err(|e| format!("{label}: live GPU planes diverged from strict compose_frame: {e}"))?;

    let uploads_after_first = host.state().render_uploads();
    let second = host.rerender_rgb24()?;
    if host.clock() != before {
        return Err(format!(
            "{label}: second live rerender_rgb24() advanced clock"
        ));
    }
    if host.state().render_uploads() != uploads_after_first {
        return Err(format!(
            "{label}: clean live rerender triggered redundant upload"
        ));
    }
    if second != first {
        return Err(format!(
            "{label}: second live GPU readback was not bit-identical"
        ));
    }
    Ok(first)
}

fn assert_all_readbacks_refuse(
    host: &mut PsivPreviewHost,
    expected_err: &str,
    label: &str,
) -> Result<(), String> {
    for (op, res) in [
        ("software_frame", host.software_frame().map(|_| ())),
        ("rgb24", host.rgb24().map(|_| ())),
        ("rerender_rgb24", host.rerender_rgb24().map(|_| ())),
        (
            "force_rerender_rgb24",
            host.force_rerender_rgb24().map(|_| ()),
        ),
    ] {
        match res {
            Ok(()) => return Err(format!("{label}: {op}() unexpectedly succeeded")),
            Err(err) if err == expected_err => {}
            Err(other) => {
                return Err(format!(
                    "{label}: unexpected {op}() error (expected {expected_err:?}): {other}"
                ));
            }
        }
    }
    Ok(())
}
