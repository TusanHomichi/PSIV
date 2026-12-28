//! Scheduled Bevy tape replay host over
//! [`PsivSessionResource`], `step_session_system`, `kit_bevy_host::KeyboardEdgeFeeder`,
//! [`crate::keymap`], `TimePlugin`, `InputPlugin`, [`HarnessStepper`], and
//! [`TapeSequencer`].
//!
//! Boundary and invariants:
//! - **Ordinary inputs only**: every title and gameplay tick drives real
//!   `KeyboardInput` press/release edges through [`KeyboardEdgeFeeder`] ->
//!   `PreUpdate` -> `ButtonInput<KeyCode>` -> `keymap::pad_from_keys` ->
//!   `FixedUpdate` (`step_session_system`), including `Button::Start`,
//!   `Button::Down`, opposing d-pad bits, and neutral releases.
//! - **Paused readbacks**: the input app stays CPU-only. Only a request for
//!   rendered observations creates a separate live-planes display. It borrows
//!   the session after the requested pad and before the next one.
//! - **Shared boot, isolation, and save I/O**: reuses
//!   [`psiv_frame::harness::boot_session`] (via `boot_tape_resource` and
//!   [`PsivSessionResource::from_headless_parts`]),
//!   [`crate::isolation::PathBoundary`], and [`psiv_runtime::SaveStore`].
//! - **Fail-closed**: rejects invalid configs, bad start/source-save pairings,
//!   pre-copy FNV-1a mismatches, isolation violations, missing ECS resources or
//!   keymap bindings, step/battle/title/camp-save errors, pad-echo mismatches,
//!   post-stop stepping leakage, unacknowledged camp saves, and callback errors.
//! - **Narrow library callbacks**: exposes read-only [`TapeCheckpoint`] and
//!   [`TapeFinish`] views without committing to CLI flags, JSON/serde wire
//!   schemas, or external runner/verifier policy.

mod graphics;
mod inputs;
mod report;
#[cfg(test)]
mod tests;

use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Instant;

pub use report::{run_tape_replay_from_env, run_tape_replay_request};

use bevy::ecs::message::Messages;
use bevy::input::{InputPlugin, keyboard::KeyboardInput};
use bevy::prelude::{App, ButtonInput, Fixed, FixedUpdate, KeyCode, Real, Time};
use bevy::time::{TimePlugin, TimeUpdateStrategy};
use kit_bevy_host::{DEFAULT_FIXED_HZ, HostError, KeyboardEdgeFeeder};
use psiv_core::{BattleRngMode, RETAIL_SLOT_COUNT, StepFrames};
use psiv_data::{BattleFiles, CommandUiArt, GameData, PackOverlay};
use psiv_frame::battle::stage::Stage;
use psiv_frame::harness::{
    BootOptions, BootOutcome, BootSource, HarnessStepper, LaunchSelectors, ShotSchedule,
    TapeAction, TapeConfigError, TapeNext, TapeObservation, TapeReplayConfig, TapeSequenceError,
    TapeSequencer, TapeSummary, boot_session,
};
use psiv_frame::presenter::PresentationState;
use psiv_runtime::tape::Tape;
use psiv_runtime::{Pad, SaveStore, Session};

use crate::isolation::sha256_hex;
use crate::keymap;
use crate::session_host::{
    HarnessStepperResource, HostBattleAssets, PsivSessionResource, step_session_system,
};
use inputs::PreparedIsolation;
pub(crate) use inputs::verify_save_start;

/// Maximum title ticks permitted before failing closed if the title screen
/// never hands off to gameplay.
pub const MAX_TITLE_TICKS: u64 = 600;

/// Isolated directory policy for one Bevy tape replay run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TapeIsolation {
    /// Creates a brand-new `0700` scratch directory and `saves/` subdirectory
    /// via [`crate::isolation::PathBoundary::create_fresh_dir`], refusing existing, symlinked, or
    /// pack-overlapping paths.
    FreshScratch(PathBuf),
    /// Binds a pre-created empty `0700` save directory (for example a
    /// supervisor-owned `PSIV_SAVE_DIR`), refusing non-empty, non-`0700`,
    /// symlinked, or pack-overlapping paths.
    ExistingEmptySaveDir(PathBuf),
}

/// Host configuration for running one supplied [`Tape`] through Bevy's CPU-only
/// `FixedUpdate` keyboard-edge loop without GPU draws.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TapeHostConfig {
    /// Explicit mounted pack directory (never discovered from ambient paths).
    pub pack_dir: PathBuf,
    /// Scratch or save-directory isolation boundary.
    pub isolation: TapeIsolation,
    /// Supplied parsed tape to replay.
    pub tape: Tape,
    /// Host-neutral replay bounds (`stop_at`, `drop_pad_at`, `require_save_slot`,
    /// `post_stop_checks`).
    pub replay: TapeReplayConfig,
    /// Read-only source `.sram` file: required for [`psiv_runtime::tape::TapeStart::Save`],
    /// forbidden for [`psiv_runtime::tape::TapeStart::NewGame`].
    pub source_save: Option<PathBuf>,
    /// Strictly ascending 1-based gameplay frames (`1..=expected_frames`) at
    /// which the host invokes the caller's checkpoint callback.
    pub checkpoint_frames: Vec<u64>,
}

/// Proof of read-only source save validation and isolated copy for a
/// [`psiv_runtime::tape::TapeStart::Save`] run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceSaveProof {
    /// Canonical read-only source `.sram` path (verified untouched after run).
    pub source_path: PathBuf,
    /// Isolated destination slot path (`<save_dir>/slot_1.sram`).
    pub copied_path: PathBuf,
    /// Verified FNV-1a 64 digest matching [`psiv_runtime::tape::TapeStart::Save`].
    pub fnv1a64: u64,
    /// Lowercase hex SHA-256 digest of the verified source bytes.
    pub sha256: String,
    /// Byte length of the verified source save.
    pub bytes_len: usize,
    /// Always `true` once constructed: FNV-1a was verified before copying.
    pub verified_before_copy: bool,
}

use psiv_data::tape_replay::ReplayEndpoint;

fn session_endpoint(session: &Session) -> ReplayEndpoint {
    let rt = session.runtime();
    let cell = rt.state().cell();
    ReplayEndpoint {
        map: rt.map_id().0,
        cell: [cell.x, cell.y],
        title: session.title().is_some(),
        scene: rt.scene_active(),
    }
}

/// Read-only checkpoint snapshot passed to the caller's checkpoint callback at
/// an exact consumed gameplay frame.
pub struct TapeCheckpoint<'a> {
    /// Zero-based index into `TapeHostConfig::checkpoint_frames`.
    pub checkpoint_index: usize,
    /// Exact consumed gameplay frame (`1..=expected_frames`).
    pub frame: u64,
    /// Presentation tick (`PresentationState::tick`) at this boundary.
    pub shell_tick: u64,
    /// Monotonic elapsed replay milliseconds since title handoff.
    pub elapsed_ms: u64,
    /// Exact pad consumed by `Session::frame` on this frame.
    pub actual_pad: Pad,
    /// Ordinary camp `SAVE` acknowledgement counts observed so far.
    pub camp_save_acks: [u64; RETAIL_SLOT_COUNT],
    /// Read-only gameplay endpoint at this frame.
    pub endpoint: ReplayEndpoint,
    /// Read-only `Runtime::slot_bytes(0)` snapshot (zero disk writes).
    pub slot_0_bytes: &'a [u8],
    /// Lowercase hex SHA-256 of `slot_0_bytes`.
    pub slot_0_sha256: &'a str,
    /// Sequencing summary accumulated through `frame`.
    pub summary: TapeSummary,
    /// Live read-only [`Session`] handle.
    pub session: &'a Session,
    /// Live read-only [`PresentationState`] handle.
    pub presenter: &'a PresentationState,
}

/// Read-only final snapshot passed to the caller's finish callback after all
/// gameplay frames, post-stop freeze checks, required camp `SAVE` acks, and
/// isolation immutability checks have succeeded.
pub struct TapeFinish<'a> {
    /// Complete host-neutral [`TapeSummary`].
    pub summary: TapeSummary,
    /// Final read-only gameplay endpoint.
    pub endpoint: ReplayEndpoint,
    /// Final ordinary camp `SAVE` acknowledgement counts per zero-based slot.
    pub camp_save_acks: [u64; RETAIL_SLOT_COUNT],
    /// Final read-only `Runtime::slot_bytes(0)` snapshot (zero disk writes).
    pub slot_0_bytes: &'a [u8],
    /// Lowercase hex SHA-256 of `slot_0_bytes`.
    pub slot_0_sha256: &'a str,
    /// Isolated save directory where ordinary camp `SAVE` writes landed.
    pub save_dir: &'a Path,
    /// Lowercase hex SHA-256 of the mounted pack tree (verified untouched).
    pub pack_sha256: &'a str,
    /// Source-save proof when replaying a [`psiv_runtime::tape::TapeStart::Save`] tape.
    pub source_save: Option<&'a SourceSaveProof>,
    /// Number of declared checkpoints visited and accepted.
    pub checkpoints_visited: usize,
    /// Live read-only [`Session`] handle.
    pub session: &'a Session,
    /// Live read-only [`PresentationState`] handle.
    pub presenter: &'a PresentationState,
}

/// Owned summary returned by [`run_tape_replay`] after clean completion and
/// finish-callback acceptance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TapeReplayOutcome {
    pub summary: TapeSummary,
    pub endpoint: ReplayEndpoint,
    pub camp_save_acks: [u64; RETAIL_SLOT_COUNT],
    pub slot_0_bytes: Vec<u8>,
    pub slot_0_sha256: String,
    pub save_dir: PathBuf,
    pub pack_sha256: String,
    pub source_save: Option<SourceSaveProof>,
    pub checkpoints_visited: usize,
}

/// Explicit fail-closed error returned by the Bevy CPU-scheduled tape host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TapeHostError {
    /// Invalid [`TapeReplayConfig`] rejected by [`TapeSequencer::new`].
    Config(TapeConfigError),
    /// Invalid checkpoint frame list (frame 0, non-ascending, duplicate, or
    /// exceeding `expected_frames`).
    InvalidCheckpointFrame {
        index: usize,
        frame: u64,
        previous: u64,
        expected_frames: u64,
    },
    /// Disagreement between [`psiv_runtime::tape::TapeStart`] and `source_save` presence.
    BadStart(String),
    /// Pack, scratch, save-directory, or source-save isolation violation.
    Isolation(String),
    /// Source save bytes failed FNV-1a 64 verification before copy.
    SourceSaveHashMismatch { expected: u64, actual: u64 },
    /// Source save copy or read-back verification failed.
    SourceSaveCopy(String),
    /// Session or stage boot failed, or did not boot at Title.
    Boot(String),
    /// Required Bevy ECS resource was absent.
    MissingResource(&'static str),
    /// Keymap failed to encode a requested [`Pad`] byte losslessly.
    KeymapMismatch { expected: Pad, mapped: Pad },
    /// [`KeyboardEdgeFeeder`] failed to inject ordinary keyboard edges.
    Input(HostError),
    /// [`PsivSessionResource`] latched a boot, hook, battle, title, or
    /// camp-save error during stepping.
    StepError(String),
    /// [`TapeSequencer`] rejected a title, boundary, pad, clock, pause, freeze,
    /// or camp-save-ack invariant.
    Sequence(TapeSequenceError),
    /// Title screen did not hand off within [`MAX_TITLE_TICKS`].
    TitleTickBudgetExceeded { max_ticks: u64 },
    /// Step loop received [`TapeAction::Wait`] while unpaused (stalled tick).
    StalledTick { consumed: u64, shell_tick: u64 },
    /// Read-only `Runtime::slot_bytes(0)` failed at a checkpoint or finish.
    SlotSnapshot(String),
    /// Replay finished without visiting every declared checkpoint frame.
    IncompleteCheckpoints { visited: usize, declared: usize },
    /// Caller's checkpoint callback rejected frame `frame`.
    CheckpointCallback {
        index: usize,
        frame: u64,
        error: String,
    },
    /// Caller's finish callback rejected the completed replay.
    FinishCallback(String),
}

impl fmt::Display for TapeHostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Config(err) => write!(f, "invalid tape replay config: {err}"),
            Self::InvalidCheckpointFrame {
                index,
                frame,
                previous,
                expected_frames,
            } => write!(
                f,
                "invalid checkpoint[{index}] frame {frame}: must be strictly ascending within ({previous}..={expected_frames}]"
            ),
            Self::BadStart(msg) => write!(f, "bad tape start: {msg}"),
            Self::Isolation(msg) => write!(f, "tape isolation failed: {msg}"),
            Self::SourceSaveHashMismatch { expected, actual } => write!(
                f,
                "source save FNV-1a mismatch before copy: expected {expected:016x}, got {actual:016x}"
            ),
            Self::SourceSaveCopy(msg) => write!(f, "source save copy failed: {msg}"),
            Self::Boot(msg) => write!(f, "tape session boot failed: {msg}"),
            Self::MissingResource(name) => write!(f, "required Bevy resource missing: {name}"),
            Self::KeymapMismatch { expected, mapped } => write!(
                f,
                "keymap failed lossless roundtrip for pad {:02x} (mapped {:02x})",
                expected.bits(),
                mapped.bits()
            ),
            Self::Input(err) => write!(f, "keyboard edge input failed: {err}"),
            Self::StepError(msg) => write!(f, "session step error: {msg}"),
            Self::Sequence(err) => write!(f, "tape sequence error: {err}"),
            Self::TitleTickBudgetExceeded { max_ticks } => {
                write!(f, "title did not hand off within {max_ticks} ticks")
            }
            Self::StalledTick {
                consumed,
                shell_tick,
            } => write!(
                f,
                "fixed update stalled without advancing session at gameplay frame {consumed} (shell tick {shell_tick})"
            ),
            Self::SlotSnapshot(msg) => write!(f, "slot snapshot unavailable: {msg}"),
            Self::IncompleteCheckpoints { visited, declared } => write!(
                f,
                "replay finished after {visited} of {declared} declared checkpoints"
            ),
            Self::CheckpointCallback {
                index,
                frame,
                error,
            } => write!(f, "checkpoint[{index}] at frame {frame} failed: {error}"),
            Self::FinishCallback(msg) => write!(f, "finish callback failed: {msg}"),
        }
    }
}

impl std::error::Error for TapeHostError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Config(err) => Some(err),
            Self::Input(err) => Some(err),
            Self::Sequence(err) => Some(err),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TapeHostFailure {
    error: TapeHostError,
    summary: TapeSummary,
    source_save: Option<SourceSaveProof>,
    endpoint: Option<ReplayEndpoint>,
}

/// Runs `config.tape` through a fresh CPU-only Bevy 0.20.1 `App` without GPU
/// draws, invoking `on_checkpoint` at each declared checkpoint frame and
/// `on_finish` after post-stop freeze verification, required camp `SAVE` acks,
/// and isolation immutability checks succeed.
///
/// # Errors
///
/// Fails closed before any write on invalid config, checkpoint frames, start
/// arguments, isolation boundaries, or source-save FNV-1a mismatches, and fails
/// closed during replay on any missing resource/key, latched step or camp-save
/// error, sequencing violation, snapshot failure, or callback error.
pub fn run_tape_replay<C, F>(
    config: &TapeHostConfig,
    mut on_checkpoint: C,
    on_finish: F,
) -> Result<TapeReplayOutcome, TapeHostError>
where
    C: FnMut(&TapeCheckpoint<'_>) -> Result<(), String>,
    F: FnOnce(&TapeFinish<'_>) -> Result<(), String>,
{
    let sequencer =
        TapeSequencer::new(config.tape.clone(), config.replay).map_err(TapeHostError::Config)?;
    validate_checkpoint_frames(
        &config.checkpoint_frames,
        sequencer.summary().expected_frames,
    )?;
    let inputs = PreparedIsolation::from_config(config)?;
    run_tape_replay_detailed(
        sequencer,
        Watches {
            frames: &config.checkpoint_frames,
            observations: &[],
        },
        Ok(inputs),
        |cp, _| on_checkpoint(cp),
        on_finish,
    )
    .map_err(|failure| failure.error)
}

struct Watches<'a> {
    frames: &'a [u64],
    observations: &'a [psiv_data::tape_replay::ObservationRequest],
}

fn run_tape_replay_detailed<C, F>(
    mut sequencer: TapeSequencer,
    watches: Watches<'_>,
    inputs: Result<PreparedIsolation, TapeHostError>,
    on_checkpoint: C,
    on_finish: F,
) -> Result<TapeReplayOutcome, Box<TapeHostFailure>>
where
    C: FnMut(&TapeCheckpoint<'_>, Option<&graphics::Readback>) -> Result<(), String>,
    F: FnOnce(&TapeFinish<'_>) -> Result<(), String>,
{
    let prepared = inputs.map_err(|error| {
        Box::new(TapeHostFailure {
            error,
            summary: sequencer.summary(),
            source_save: None,
            endpoint: None,
        })
    })?;
    let source_save = prepared.source_save.clone();
    let mut last_endpoint = None;
    run_prepared_replay(
        prepared,
        &mut sequencer,
        watches,
        on_checkpoint,
        on_finish,
        &mut last_endpoint,
    )
    .map_err(|error| {
        Box::new(TapeHostFailure {
            error,
            summary: sequencer.summary(),
            source_save,
            endpoint: last_endpoint,
        })
    })
}

fn run_prepared_replay<C, F>(
    prepared: PreparedIsolation,
    sequencer: &mut TapeSequencer,
    watches: Watches<'_>,
    mut on_checkpoint: C,
    on_finish: F,
    last_endpoint: &mut Option<ReplayEndpoint>,
) -> Result<TapeReplayOutcome, TapeHostError>
where
    C: FnMut(&TapeCheckpoint<'_>, Option<&graphics::Readback>) -> Result<(), String>,
    F: FnOnce(&TapeFinish<'_>) -> Result<(), String>,
{
    let stepper = HarnessStepper::new(LaunchSelectors::default(), ShotSchedule::default());
    let (resource, boot_source) = boot_tape_resource(
        prepared.save.pack().canonical(),
        prepared.save.dir(),
        &stepper,
    )
    .map_err(TapeHostError::Boot)?;
    *last_endpoint = Some(session_endpoint(resource.session()));
    if boot_source != BootSource::Title || resource.session().title().is_none() {
        return Err(TapeHostError::Boot(format!(
            "tape replay requires retail Title boot, got {boot_source:?}"
        )));
    }
    check_session_errors(&resource)?;

    let mut app = build_tape_app(resource, stepper);
    let mut display =
        graphics::Display::prepare(&mut app, watches.observations).map_err(TapeHostError::Boot)?;
    let checkpoints_visited = drive_tape_app(&mut app, sequencer, watches.frames, |point| {
        prepared.inspect_saves(|| {
            let frame = point.obs.gameplay_frames;
            let index = point.checkpoint_index;
            let failed = |error| TapeHostError::CheckpointCallback {
                index,
                frame,
                error,
            };
            let pixels = match &mut display {
                Some(display) => display.read_at(point.app, frame).map_err(failed)?,
                None => None,
            };
            invoke_checkpoint(point, |cp| {
                on_checkpoint(cp, pixels.as_ref()).map_err(failed)
            })
        })
    })
    .inspect_err(|_| {
        *last_endpoint = app_endpoint(&app);
    })?;
    *last_endpoint = app_endpoint(&app);
    prepared.verify_all_untouched()?;
    let final_obs = observe_app(&app)?;
    let summary = sequencer.summary();
    let camp_save_acks = summary.camp_save_acks.unwrap_or(final_obs.camp_save_writes);
    let state = app.world().resource::<PsivSessionResource>();
    let session = state.session();
    let presenter = state.presenter();
    let slot_0_bytes = session
        .runtime()
        .slot_bytes(0)
        .map_err(|e| TapeHostError::SlotSnapshot(format!("final slot_bytes(0): {e}")))?;
    let slot_0_sha256 = sha256_hex(&slot_0_bytes);
    let endpoint = session_endpoint(session);
    *last_endpoint = Some(endpoint);

    let finish = TapeFinish {
        summary,
        endpoint,
        camp_save_acks,
        slot_0_bytes: &slot_0_bytes,
        slot_0_sha256: &slot_0_sha256,
        save_dir: prepared.save.dir(),
        pack_sha256: prepared.save.pack().sha256(),
        source_save: prepared.source_save.as_ref(),
        checkpoints_visited,
        session,
        presenter,
    };
    prepared.inspect_saves(|| on_finish(&finish).map_err(TapeHostError::FinishCallback))?;
    prepared.verify_all_untouched()?;

    Ok(TapeReplayOutcome {
        summary,
        endpoint,
        camp_save_acks,
        slot_0_bytes,
        slot_0_sha256,
        save_dir: prepared.save.dir().to_path_buf(),
        pack_sha256: prepared.save.pack().sha256().to_owned(),
        source_save: prepared.source_save,
        checkpoints_visited,
    })
}

fn app_endpoint(app: &App) -> Option<ReplayEndpoint> {
    app.world()
        .get_resource::<PsivSessionResource>()
        .map(|state| session_endpoint(state.session()))
}

/// Convenience wrapper over [`run_tape_replay`] with no-op callbacks.
///
/// # Errors
///
/// Propagates any [`TapeHostError`] from [`run_tape_replay`].
pub fn run_tape_replay_simple(config: &TapeHostConfig) -> Result<TapeReplayOutcome, TapeHostError> {
    run_tape_replay(config, |_| Ok(()), |_| Ok(()))
}

fn validate_checkpoint_frames(
    checkpoint_frames: &[u64],
    expected_frames: u64,
) -> Result<(), TapeHostError> {
    let mut previous = 0u64;
    for (index, &frame) in checkpoint_frames.iter().enumerate() {
        if frame == 0 || frame <= previous || frame > expected_frames {
            return Err(TapeHostError::InvalidCheckpointFrame {
                index,
                frame,
                previous,
                expected_frames,
            });
        }
        previous = frame;
    }
    Ok(())
}

pub(crate) struct BootedHarnessParts {
    pub(crate) session: psiv_runtime::Session,
    pub(crate) pack: PackOverlay,
    pub(crate) battle_assets: HostBattleAssets,
    pub(crate) presenter: PresentationState,
    pub(crate) boot_effects: psiv_frame::presenter::HostEffects,
    pub(crate) source: BootSource,
}

/// Shared harness boot sequence used by both `psiv-bevy-tape` and
/// `psiv-bevy-capture`: loads the base pack, battle files, and command art,
/// runs optional pre-boot staging and post-boot source checks, mounts the
/// presentation stage/manifest, and enters the initial field frame.
pub(crate) fn boot_harness_parts(
    pack_dir: &Path,
    save_dir: &Path,
    stepper: &HarnessStepper,
    stage_seed: impl FnOnce(&Path) -> Result<(), String>,
    verify_source: impl FnOnce(BootSource) -> Result<(), String>,
) -> Result<BootedHarnessParts, String> {
    let pack = PackOverlay::base(pack_dir);
    let data = GameData::load(pack_dir).map_err(|e| format!("GameData::load failed: {e}"))?;
    let battle_files = BattleFiles::load_overlay(&pack)
        .map_err(|e| format!("BattleFiles::load_overlay failed: {e}"))?;
    let command_art = CommandUiArt::load_overlay(&pack)
        .map_err(|e| format!("CommandUiArt::load_overlay failed: {e}"))?;
    stage_seed(save_dir)?;
    let store = SaveStore::new(save_dir);
    let options = BootOptions {
        store: Some(&store),
        mod_scenes: None,
        mod_rules: None,
        entry_override: None,
        battle_rng: BattleRngMode::default(),
        step_frames: StepFrames::default(),
    };
    let BootOutcome {
        mut session,
        source,
        slot_issue,
        ..
    } = boot_session(data, stepper.selectors(), &options).map_err(|e| e.to_string())?;
    if let Some(issue) = slot_issue {
        return Err(format!("save slot boot failed: {issue:?}"));
    }
    verify_source(source)?;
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
    Ok(BootedHarnessParts {
        session,
        pack,
        battle_assets,
        presenter,
        boot_effects,
        source,
    })
}

pub(crate) fn boot_tape_resource(
    pack_dir: &Path,
    save_dir: &Path,
    stepper: &HarnessStepper,
) -> Result<(PsivSessionResource, BootSource), String> {
    let parts = boot_harness_parts(pack_dir, save_dir, stepper, |_| Ok(()), |_| Ok(()))?;
    Ok((
        PsivSessionResource::from_headless_parts(
            parts.session,
            parts.pack,
            parts.battle_assets,
            parts.presenter,
            stepper.render_options(),
            parts.boot_effects,
            false,
        ),
        parts.source,
    ))
}

pub(crate) fn build_tape_app(resource: PsivSessionResource, stepper: HarnessStepper) -> App {
    let mut app = App::new();
    app.add_plugins((TimePlugin, InputPlugin))
        .insert_resource(Time::<Fixed>::from_hz(DEFAULT_FIXED_HZ))
        .insert_resource(TimeUpdateStrategy::FixedTimesteps(0))
        .insert_resource(resource)
        .insert_resource(HarnessStepperResource::new(stepper))
        .add_systems(FixedUpdate, step_session_system);
    app
}

fn drive_tape_app<C>(
    app: &mut App,
    sequencer: &mut TapeSequencer,
    checkpoint_frames: &[u64],
    mut on_checkpoint: C,
) -> Result<usize, TapeHostError>
where
    C: FnMut(WatchPoint<'_>) -> Result<(), TapeHostError>,
{
    let mut feeder = KeyboardEdgeFeeder::new();
    let mut next_checkpoint: usize = 0;
    let mut title_ticks: u64 = 0;
    let mut handoff_at: Option<Instant> = None;

    verify_app_resources(app)?;
    check_session_errors(app.world().resource::<PsivSessionResource>())?;

    loop {
        let obs = observe_app(app)?;
        let action = sequencer.observe(obs).map_err(TapeHostError::Sequence)?;
        match action {
            TapeAction::Wait => {
                if !sequencer.is_frozen_or_terminal() {
                    return Err(TapeHostError::StalledTick {
                        consumed: sequencer.summary().frames_consumed,
                        shell_tick: obs.shell_tick,
                    });
                }
                step_app_with_pad(app, &mut feeder, Pad::NEUTRAL)?;
            }
            TapeAction::ApplyTitlePad(pad) => {
                if title_ticks >= MAX_TITLE_TICKS {
                    return Err(TapeHostError::TitleTickBudgetExceeded {
                        max_ticks: MAX_TITLE_TICKS,
                    });
                }
                title_ticks = title_ticks.saturating_add(1);
                step_app_with_pad(app, &mut feeder, pad)?;
            }
            TapeAction::Handoff { next, .. } => {
                handoff_at = Some(Instant::now());
                execute_next(app, &mut feeder, next)?;
            }
            TapeAction::FrameConsumed {
                consumed,
                actual_pad,
                next,
                ..
            } => {
                if let Some(&target_frame) = checkpoint_frames.get(next_checkpoint)
                    && consumed == target_frame
                {
                    let checkpoint_index = next_checkpoint;
                    next_checkpoint += 1;
                    let elapsed_ms = handoff_at.map_or(0, |started| {
                        u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
                    });
                    on_checkpoint(WatchPoint {
                        app,
                        summary: sequencer.summary(),
                        checkpoint_index,
                        obs,
                        actual_pad,
                        elapsed_ms,
                    })?;
                    sequencer
                        .verify_paused(observe_app(app)?)
                        .map_err(TapeHostError::Sequence)?;
                }
                execute_next(app, &mut feeder, next)?;
            }
            TapeAction::Finish => {
                if next_checkpoint != checkpoint_frames.len() {
                    return Err(TapeHostError::IncompleteCheckpoints {
                        visited: next_checkpoint,
                        declared: checkpoint_frames.len(),
                    });
                }
                return Ok(next_checkpoint);
            }
        }
    }
}

fn execute_next(
    app: &mut App,
    feeder: &mut KeyboardEdgeFeeder,
    next: TapeNext,
) -> Result<(), TapeHostError> {
    match next {
        TapeNext::ApplyPad { pad, .. } => step_app_with_pad(app, feeder, pad),
        TapeNext::Freeze => {
            verify_app_resources(app)?;
            app.world_mut()
                .resource_mut::<HarnessStepperResource>()
                .set_paused(true);
            step_app_with_pad(app, feeder, Pad::NEUTRAL)
        }
    }
}

struct WatchPoint<'a> {
    app: &'a mut App,
    summary: TapeSummary,
    checkpoint_index: usize,
    obs: TapeObservation,
    actual_pad: Pad,
    elapsed_ms: u64,
}

fn invoke_checkpoint(
    point: WatchPoint<'_>,
    on_checkpoint: impl FnOnce(&TapeCheckpoint<'_>) -> Result<(), TapeHostError>,
) -> Result<(), TapeHostError> {
    let WatchPoint {
        app,
        summary,
        checkpoint_index,
        obs,
        actual_pad,
        elapsed_ms,
    } = point;
    let state = app.world().resource::<PsivSessionResource>();
    let session = state.session();
    let presenter = state.presenter();
    let frame = obs.gameplay_frames;
    let slot_0_bytes = session
        .runtime()
        .slot_bytes(0)
        .map_err(|e| TapeHostError::SlotSnapshot(format!("slot_bytes(0) at frame {frame}: {e}")))?;
    let slot_0_sha256 = sha256_hex(&slot_0_bytes);
    let endpoint = session_endpoint(session);
    let checkpoint = TapeCheckpoint {
        checkpoint_index,
        frame,
        shell_tick: obs.shell_tick,
        elapsed_ms,
        actual_pad,
        camp_save_acks: obs.camp_save_writes,
        endpoint,
        slot_0_bytes: &slot_0_bytes,
        slot_0_sha256: &slot_0_sha256,
        summary,
        session,
        presenter,
    };
    on_checkpoint(&checkpoint)
}

pub(crate) fn keys_for_pad_checked(pad: Pad) -> Result<Vec<KeyCode>, TapeHostError> {
    let keys = keymap::keys_for_pad(pad);
    let mut check = ButtonInput::<KeyCode>::default();
    for &code in &keys {
        check.press(code);
    }
    let mapped = keymap::pad_from_keys(&check);
    if mapped != pad {
        return Err(TapeHostError::KeymapMismatch {
            expected: pad,
            mapped,
        });
    }
    Ok(keys)
}

pub(crate) fn verify_app_resources(app: &App) -> Result<(), TapeHostError> {
    let world = app.world();
    if !world.contains_resource::<Time<Real>>() {
        return Err(TapeHostError::MissingResource("Time<Real>"));
    }
    if !world.contains_resource::<Time<Fixed>>() {
        return Err(TapeHostError::MissingResource("Time<Fixed>"));
    }
    if !world.contains_resource::<Messages<KeyboardInput>>() {
        return Err(TapeHostError::MissingResource("Messages<KeyboardInput>"));
    }
    if !world.contains_resource::<ButtonInput<KeyCode>>() {
        return Err(TapeHostError::MissingResource("ButtonInput<KeyCode>"));
    }
    if !world.contains_resource::<PsivSessionResource>() {
        return Err(TapeHostError::MissingResource("PsivSessionResource"));
    }
    if !world.contains_resource::<HarnessStepperResource>() {
        return Err(TapeHostError::MissingResource("HarnessStepperResource"));
    }
    Ok(())
}

pub(crate) fn observe_app(app: &App) -> Result<TapeObservation, TapeHostError> {
    verify_app_resources(app)?;
    let state = app.world().resource::<PsivSessionResource>();
    let stepper = app.world().resource::<HarnessStepperResource>();
    Ok(stepper
        .stepper()
        .tape_observation(Some(state.session()), state.presenter()))
}

pub(crate) fn step_app_with_pad(
    app: &mut App,
    feeder: &mut KeyboardEdgeFeeder,
    pad: Pad,
) -> Result<(), TapeHostError> {
    verify_app_resources(app)?;
    let keys = keys_for_pad_checked(pad)?;
    feeder.step(app, &keys).map_err(TapeHostError::Input)?;
    let state = app.world().resource::<PsivSessionResource>();
    check_session_errors(state)?;
    Ok(())
}

fn check_session_errors(state: &PsivSessionResource) -> Result<(), TapeHostError> {
    if let Some(err) = state.latched_step_error() {
        return Err(TapeHostError::StepError(err.to_owned()));
    }
    if let Some(err) = state.last_camp_save_error() {
        return Err(TapeHostError::StepError(format!("camp save failed: {err}")));
    }
    Ok(())
}
