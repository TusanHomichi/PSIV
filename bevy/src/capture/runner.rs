//! Live-planes GPU capture host and fast CPU stepping loop over
//! [`HarnessStepper`], [`PendingCapture`], [`crate::live_planes::LivePlanesResource`], and
//! [`OffscreenDriver`].

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use bevy::prelude::*;
use kit_bevy_host::{AdapterPolicy, AdapterReceipt, OffscreenDriver};
use psiv_core::{BattleRngMode, StepFrames};
use psiv_data::{BattleFiles, CommandUiArt, GameData, PackOverlay};
use psiv_frame::battle::stage::Stage;
use psiv_frame::harness::format_debug_state;
use psiv_frame::harness::{
    BattleFixtureOutcome, BootOptions, BootOutcome, BootSource, HarnessStepper, boot_session,
};
use psiv_frame::presenter::PresentationState;
use psiv_frame::{HEIGHT, WIDTH};
use psiv_runtime::{Pad, SaveStore};

use crate::bevy_host::collect_telemetry;
use crate::isolation::{path_utf8, sha256_hex};
use crate::live_planes::{
    live_plane_textures_ready, prepare_live_planes_driver, sync_live_planes_in_world,
};
use crate::session_host::{
    DisplayPath, HostBattleAssets, PsivSessionResource, display_app, read_sim_clock,
};

use super::{CAPTURE_BACKEND, CAPTURE_PATH, CaptureEntryReceipt, CapturePlan, CaptureReceipt};

/// Validates environment/paths from the current process environment and runs a
/// full scheduled live-planes GPU capture, publishing the signature receipt to
/// `receipt_path` only on complete success.
///
/// # Errors
///
/// Returns an error before any filesystem write if validation fails, or during
/// execution if boot, stepping, live-plane sync, software Vulkan verification,
/// GPU readback, PNG encoding, or file output fails (without publishing the
/// receipt).
pub fn run_scheduled_capture_from_env(receipt_path: &Path) -> Result<CaptureReceipt, String> {
    run_scheduled_capture(receipt_path, |name| std::env::var_os(name))
}

/// Like [`run_scheduled_capture_from_env`], reading environment variables from
/// an explicit `env_lookup` closure instead of process globals.
///
/// # Errors
///
/// Returns an error before any filesystem write if validation fails, or during
/// execution if boot, stepping, live-plane sync, software Vulkan verification,
/// GPU readback, PNG encoding, or file output fails (without publishing the
/// receipt).
pub fn run_scheduled_capture<F>(
    receipt_path: &Path,
    env_lookup: F,
) -> Result<CaptureReceipt, String>
where
    F: FnMut(&str) -> Option<OsString>,
{
    let plan = CapturePlan::prepare(receipt_path, env_lookup)?;
    execute_gpu_capture(&plan)
}

/// Boots a live-planes capture [`PsivSessionResource`] via PSIV's shared
/// [`boot_session`] precedence with neutral settings, isolated [`SaveStore`],
/// mounted battle files/stage, and strict `Renderer` disabled.
pub(super) fn boot_capture_resource(
    pack_dir: &Path,
    save_dir: &Path,
    stepper: &HarnessStepper,
    seed: Option<&super::seed::CaptureSeed>,
) -> Result<PsivSessionResource, String> {
    let pack = PackOverlay::base(pack_dir);
    let data = GameData::load(pack_dir).map_err(|e| format!("GameData::load failed: {e}"))?;
    let battle_files = BattleFiles::load_overlay(&pack)
        .map_err(|e| format!("BattleFiles::load_overlay failed: {e}"))?;
    let command_art = CommandUiArt::load_overlay(&pack)
        .map_err(|e| format!("CommandUiArt::load_overlay failed: {e}"))?;
    if let Some(seed) = seed {
        seed.stage(save_dir)?;
    }
    let store = SaveStore::new(save_dir);
    let options = BootOptions {
        store: Some(&store),
        mod_scenes: None,
        entry_override: None,
        battle_rng: BattleRngMode::default(),
        step_frames: StepFrames::default(),
    };
    let BootOutcome {
        mut session,
        slot_issue,
        source,
        ..
    } = boot_session(data, stepper.selectors(), &options).map_err(|e| e.to_string())?;
    if let Some(issue) = slot_issue {
        return Err(format!("save slot boot failed: {issue:?}"));
    }
    if let Some(seed) = seed {
        seed.verify_boot(source)?;
    } else if matches!(source, BootSource::LoadedSlot(_)) {
        return Err("unexpected save slot boot without a capture source".into());
    }
    session
        .enable_battles(&battle_files)
        .map_err(|e| format!("Session::enable_battles failed: {e}"))?;
    let battle_assets = HostBattleAssets::new(pack.clone());
    let stage = Stage::load_with(
        &pack,
        &battle_assets,
        session.runtime().dialogue_pack(),
        &command_art,
    )
    .map_err(|e| format!("Stage::load_with failed: {e}"))?;
    let mut presenter = PresentationState::default();
    presenter.set_stage(stage);
    let manifest_errors = presenter.configure_manifest(&pack);
    if !manifest_errors.is_empty() {
        return Err(format!(
            "PresentationState::configure_manifest failed: {}",
            manifest_errors.join("; ")
        ));
    }
    let boot_effects = presenter.enter_field(&session);
    Ok(PsivSessionResource::from_capture_parts(
        session,
        pack,
        battle_assets,
        presenter,
        stepper.render_options(),
        boot_effects,
    ))
}

pub(super) fn execute_gpu_capture(plan: &CapturePlan) -> Result<CaptureReceipt, String> {
    if let Some(battle) = &plan.battle {
        battle.verify(&plan.mounted)?;
    }
    let mut stepper = HarnessStepper::new(plan.selectors.clone(), plan.schedule.clone());
    let resource =
        boot_capture_resource(&plan.pack_dir, &plan.save_dir, &stepper, plan.seed.as_ref())?;
    let receipt = with_live_planes(resource, |app, adapter, readback| {
        run_plan_loop(plan, &mut stepper, app, adapter, readback, false)
    })?;
    publish_receipt(plan, &receipt)?;
    Ok(receipt)
}

pub(super) type Readback<'a> = dyn FnMut(&mut App) -> Result<Vec<u8>, String> + 'a;

/// Both capture modes use the same warmed GPU, flat-telemetry check and
/// clock-guarded readback. Only the decision to draw differs.
pub(super) fn with_live_planes(
    resource: PsivSessionResource,
    run: impl FnOnce(&mut App, AdapterReceipt, &mut Readback<'_>) -> Result<CaptureReceipt, String>,
) -> Result<CaptureReceipt, String> {
    let mut app = display_app(resource, DisplayPath::LivePlanes)?;
    let mut driver = OffscreenDriver::finish_app(&mut app).map_err(|e| e.to_string())?;
    // Startup spawns the view entities. Warm up and settle the live-plane
    // sprite pipeline once at tick zero so all-hidden captures never stall and
    // steady readbacks execute a single GPU render pass.
    prepare_live_planes_driver(&mut app, &mut driver)?;
    let adapter = driver.adapter_receipt().clone();
    let base_telemetry = collect_telemetry(&app);

    let mut readback = |app: &mut App| {
        sync_live_planes_in_world(app.world_mut())?;
        driver
            .rerender_and_read_rgb24(app, live_plane_textures_ready, read_sim_clock)
            .map_err(|e| e.to_string())
    };
    let receipt = run(&mut app, adapter, &mut readback)?;
    crate::controls::assert_flat_telemetry(base_telemetry, collect_telemetry(&app))?;
    Ok(receipt)
}

pub(super) fn encode_readback(rgb24: &[u8]) -> Result<(String, Vec<u8>), String> {
    let expected_len = WIDTH * HEIGHT * 3;
    if rgb24.len() != expected_len {
        return Err(format!(
            "unexpected RGB24 readback length {}, expected {expected_len}",
            rgb24.len()
        ));
    }
    let png = psiv_pack::png::encode_rgb(WIDTH as u32, HEIGHT as u32, rgb24)
        .map_err(|e| format!("lossless RGB PNG encode failed: {e}"))?;
    Ok((sha256_hex(rgb24), png))
}

/// Core pre-step capture + fast CPU stepping loop shared by GPU execution and
/// non-GPU synthetic integration tests.
pub(super) fn run_plan_loop<R>(
    plan: &CapturePlan,
    stepper: &mut HarnessStepper,
    app: &mut App,
    adapter: AdapterReceipt,
    mut readback_rgb24: R,
    publish_immediately: bool,
) -> Result<CaptureReceipt, String>
where
    R: FnMut(&mut App) -> Result<Vec<u8>, String>,
{
    adapter
        .verify(AdapterPolicy::SoftwareVulkan)
        .map_err(|e| e.to_string())?;

    let mut readbacks: usize = 0;
    let mut records: Vec<CaptureEntryReceipt> = Vec::with_capacity(plan.entries.len());
    let mut captured_shots: BTreeSet<PathBuf> = BTreeSet::new();
    let opening = stepper
        .selectors()
        .opening_input_probe()
        .map_err(|e| e.to_string())?;
    let mut keys = ButtonInput::<KeyCode>::default();

    loop {
        let next_tick = app
            .world()
            .resource::<PsivSessionResource>()
            .presenter()
            .tick()
            .checked_add(1)
            .ok_or_else(|| "presentation tick overflow".to_owned())?;
        if next_tick > plan.max_tick {
            break;
        }

        let pending = {
            let state = app.world().resource::<PsivSessionResource>();
            stepper.take_pending_capture(state.session(), state.presenter())
        };
        if let Some(capture) = pending {
            let mut written_states: BTreeSet<PathBuf> = BTreeSet::new();
            capture.emit_states(
                |tick| {
                    let state = app.world().resource::<PsivSessionResource>();
                    if let Some(battle) = &plan.battle {
                        return battle.state(state, tick);
                    }
                    format_debug_state(state.session(), state.presenter(), tick).ok_or_else(|| {
                        format!("state scheduled on the title screen at tick {tick}")
                    })
                },
                |raw_path, report| {
                    let target = plan.resolve_state_target(raw_path)?;
                    target.write_atomic_new(report.as_bytes())?;
                    written_states.insert(target.path().to_path_buf());
                    Ok(())
                },
            )?;

            let mut tick_rgb_sha256: Option<String> = None;
            let mut written_shots: BTreeSet<PathBuf> = BTreeSet::new();
            capture.emit_shots(
                || {
                    let rgb24 = readback_rgb24(app)?;
                    let (rgb_sha256, png_bytes) = encode_readback(&rgb24)?;
                    readbacks = readbacks.saturating_add(1);
                    tick_rgb_sha256 = Some(rgb_sha256);
                    Ok::<Vec<u8>, String>(png_bytes)
                },
                |raw_path, png_bytes| {
                    let target = plan.resolve_shot_target(raw_path)?;
                    target.write_atomic_new(png_bytes)?;
                    written_shots.insert(target.path().to_path_buf());
                    Ok(())
                },
            )?;

            if let Some(rgb_sha256) = tick_rgb_sha256 {
                for entry in plan.entries_at(capture.tick) {
                    if written_shots.contains(&entry.shot) {
                        captured_shots.insert(entry.shot.clone());
                        let state_path = match &entry.state {
                            Some(path) if written_states.contains(path) => {
                                Some(path_utf8(path, "state path")?)
                            }
                            _ => None,
                        };
                        records.push(CaptureEntryReceipt {
                            tick: capture.tick,
                            shot: path_utf8(&entry.shot, "shot path")?,
                            state: state_path,
                            rgb_sha256: rgb_sha256.clone(),
                        });
                    }
                }
            }
        }

        if next_tick == plan.max_tick {
            break;
        }

        // The capture loop does not run PreUpdate between shots. Keep the
        // pressed keys across ticks and use the window's normal bindings.
        if let Some((button, pressed)) = opening.and_then(|probe| probe.edge_at(next_tick)) {
            let key = crate::keymap::primary_key(button);
            if pressed {
                keys.press(key);
            } else {
                keys.release(key);
            }
        }
        let expected = plan
            .battle
            .as_ref()
            .map(|tape| tape.feed(next_tick, &mut keys));
        let result = step_capture(app, stepper, crate::keymap::pad_from_keys(&keys))?;
        if let Some(pad) = expected {
            if result.tick != next_tick || result.pad != Some(pad) {
                return Err(format!("battle input mismatch at tick {next_tick}"));
            }
            if next_tick == psiv_frame::harness::DEFAULT_EVENT_FRAME {
                let state = app.world().resource::<PsivSessionResource>();
                if !state.presenter().battle_active()
                    || state.session().runtime().battle_roster().is_none()
                {
                    return Err("the requested live battle did not start".into());
                }
            }
        }
    }

    if captured_shots.len() != plan.entries.len() {
        return Err(format!(
            "capture incomplete: captured {} of {} scheduled shots",
            captured_shots.len(),
            plan.entries.len()
        ));
    }

    let unique_ticks: BTreeSet<u64> = records.iter().map(|entry| entry.tick).collect();
    if readbacks != unique_ticks.len() {
        return Err(format!(
            "readback count mismatch: performed {readbacks} readbacks for {} unique ticks",
            unique_ticks.len()
        ));
    }

    let receipt = CaptureReceipt {
        backend: CAPTURE_BACKEND.to_owned(),
        path: CAPTURE_PATH.to_owned(),
        adapter,
        source_save: plan.seed.as_ref().map(super::seed::CaptureSeed::receipt),
        captures: records,
        readbacks: readbacks as u64,
    };

    if publish_immediately {
        publish_receipt(plan, &receipt)?;
    }

    Ok(receipt)
}

pub(super) fn step_capture(
    app: &mut App,
    stepper: &mut HarnessStepper,
    pad: Pad,
) -> Result<psiv_frame::harness::StepOutcome, String> {
    // Fast CPU-only simulation/presentation step via HarnessStepper:
    // avoids full Bevy RenderApp / GPU renders across non-capture ticks.
    let outcome = app
        .world_mut()
        .resource_mut::<PsivSessionResource>()
        .step_harness(stepper, pad);
    if !outcome.hooks.errors.is_empty() {
        return Err(format!(
            "harness hook error at tick {}: {}",
            outcome.tick,
            outcome.hooks.errors.join("; ")
        ));
    }
    if let Some(BattleFixtureOutcome::Failed { error }) = outcome.hooks.battle_fixture {
        return Err(format!(
            "battle fixture failed at tick {}: {error}",
            outcome.tick
        ));
    }
    if let Some(err) = app
        .world()
        .resource::<PsivSessionResource>()
        .latched_step_error()
    {
        return Err(format!("step error at tick {}: {err}", outcome.tick));
    }
    Ok(outcome)
}

pub(super) fn serialize_receipt(
    path: &Path,
    receipt: &impl serde::Serialize,
) -> Result<Vec<u8>, String> {
    let mut json = serde_json::to_vec_pretty(receipt)
        .map_err(|e| format!("cannot serialize capture receipt {}: {e}", path.display()))?;
    json.push(b'\n');
    Ok(json)
}

pub(super) fn publish_receipt(plan: &CapturePlan, receipt: &CaptureReceipt) -> Result<(), String> {
    plan.mounted.verify_untouched()?;
    if let Some(seed) = &plan.seed {
        seed.verify_untouched()?;
    }
    let target = plan.receipt_target();
    let json = match &plan.battle {
        Some(tape) => tape.receipt(plan, receipt)?,
        None => serialize_receipt(target.path(), receipt)?,
    };
    target.write_atomic_new(&json)
}
