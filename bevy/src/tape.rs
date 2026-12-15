//! Minimal CPU-only scheduled Bevy 0.20.1 tape replay host over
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
//! - **Zero GPU draws**: registers only `TimePlugin` + `InputPlugin` +
//!   `FixedUpdate` (no `RenderPlugin`, `WindowPlugin`, or GPU readback).
//! - **Shared boot, isolation, and save I/O**: reuses
//!   [`psiv_frame::harness::boot_session`] (via `boot_tape_resource` and
//!   [`PsivSessionResource::from_headless_parts`]), [`IsolatedPaths`] /
//!   [`PathBoundary`], and [`psiv_runtime::SaveStore`].
//! - **Fail-closed**: rejects invalid configs, bad start/source-save pairings,
//!   pre-copy FNV-1a mismatches, isolation violations, missing ECS resources or
//!   keymap bindings, step/battle/title/camp-save errors, pad-echo mismatches,
//!   post-stop stepping leakage, unacknowledged camp saves, and callback errors.
//! - **Narrow library callbacks**: exposes read-only [`TapeCheckpoint`] and
//!   [`TapeFinish`] views without committing to CLI flags, JSON/serde wire
//!   schemas, or external runner/verifier policy.

mod report;
#[cfg(test)]
mod tests;

use std::fmt;
use std::fs::OpenOptions;
use std::io::Write as _;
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
use psiv_runtime::tape::{Tape, TapeStart, fnv1a64};
use psiv_runtime::{Pad, SaveStore, Session};

use crate::isolation::{
    IsolatedPaths, MountedPack, PathBoundary, hash_directory_tree, paths_overlap,
    read_regular_non_symlink_bytes, sha256_hex,
};
use crate::keymap;
use crate::session_host::{
    HarnessStepperResource, HostBattleAssets, PsivSessionResource, step_session_system,
};

/// Maximum title ticks permitted before failing closed if the title screen
/// never hands off to gameplay.
pub const MAX_TITLE_TICKS: u64 = 600;

/// Isolated directory policy for one Bevy tape replay run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TapeIsolation {
    /// Creates a brand-new `0700` scratch directory and `saves/` subdirectory
    /// via [`IsolatedPaths::create`], refusing existing, symlinked, or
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
    /// Read-only source `.sram` file: required for [`TapeStart::Save`],
    /// forbidden for [`TapeStart::NewGame`].
    pub source_save: Option<PathBuf>,
    /// Strictly ascending 1-based gameplay frames (`1..=expected_frames`) at
    /// which the host invokes the caller's checkpoint callback.
    pub checkpoint_frames: Vec<u64>,
}

/// Proof of read-only source save validation and isolated copy for a
/// [`TapeStart::Save`] run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceSaveProof {
    /// Canonical read-only source `.sram` path (verified untouched after run).
    pub source_path: PathBuf,
    /// Isolated destination slot path (`<save_dir>/slot_1.sram`).
    pub copied_path: PathBuf,
    /// Verified FNV-1a 64 digest matching [`TapeStart::Save`].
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
    /// Source-save proof when replaying a [`TapeStart::Save`] tape.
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
    /// Disagreement between [`TapeStart`] and `source_save` presence.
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
pub(crate) struct TapeHostFailure {
    pub error: TapeHostError,
    pub summary: Option<TapeSummary>,
    pub source_save: Option<SourceSaveProof>,
    pub endpoint: Option<ReplayEndpoint>,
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
    on_checkpoint: C,
    on_finish: F,
) -> Result<TapeReplayOutcome, TapeHostError>
where
    C: FnMut(&TapeCheckpoint<'_>) -> Result<(), String>,
    F: FnOnce(&TapeFinish<'_>) -> Result<(), String>,
{
    run_tape_replay_detailed(config, on_checkpoint, on_finish).map_err(|failure| failure.error)
}

pub(crate) fn run_tape_replay_detailed<C, F>(
    config: &TapeHostConfig,
    on_checkpoint: C,
    on_finish: F,
) -> Result<TapeReplayOutcome, TapeHostFailure>
where
    C: FnMut(&TapeCheckpoint<'_>) -> Result<(), String>,
    F: FnOnce(&TapeFinish<'_>) -> Result<(), String>,
{
    let preflight = |error| TapeHostFailure {
        error,
        summary: None,
        source_save: None,
        endpoint: None,
    };
    let mut sequencer = TapeSequencer::new(config.tape.clone(), config.replay)
        .map_err(|err| preflight(TapeHostError::Config(err)))?;
    validate_checkpoint_frames(
        &config.checkpoint_frames,
        sequencer.summary().expected_frames,
    )
    .map_err(preflight)?;
    let expected_source_hash =
        validate_start_source(&config.tape.start, &config.source_save).map_err(preflight)?;

    let prepared =
        prepare_isolation(config, expected_source_hash).map_err(|error| TapeHostFailure {
            error,
            summary: Some(sequencer.summary()),
            source_save: None,
            endpoint: None,
        })?;
    let source_save = prepared.source_save.clone();
    let mut last_endpoint = None;
    run_prepared_replay(
        prepared,
        &mut sequencer,
        &config.checkpoint_frames,
        on_checkpoint,
        on_finish,
        &mut last_endpoint,
    )
    .map_err(|error| TapeHostFailure {
        error,
        summary: Some(sequencer.summary()),
        source_save,
        endpoint: last_endpoint,
    })
}

fn run_prepared_replay<C, F>(
    prepared: PreparedIsolation,
    sequencer: &mut TapeSequencer,
    checkpoint_frames: &[u64],
    on_checkpoint: C,
    on_finish: F,
    last_endpoint: &mut Option<ReplayEndpoint>,
) -> Result<TapeReplayOutcome, TapeHostError>
where
    C: FnMut(&TapeCheckpoint<'_>) -> Result<(), String>,
    F: FnOnce(&TapeFinish<'_>) -> Result<(), String>,
{
    let stepper = HarnessStepper::new(LaunchSelectors::default(), ShotSchedule::default());
    let (resource, boot_source) =
        boot_tape_resource(&prepared.pack_dir, &prepared.save_dir, &stepper)
            .map_err(TapeHostError::Boot)?;
    *last_endpoint = Some(session_endpoint(resource.session()));
    if boot_source != BootSource::Title || resource.session().title().is_none() {
        return Err(TapeHostError::Boot(format!(
            "tape replay requires retail Title boot, got {boot_source:?}"
        )));
    }
    check_session_errors(&resource)?;

    let mut app = build_tape_app(resource, stepper);
    let checkpoints_visited = drive_tape_app(&mut app, sequencer, checkpoint_frames, on_checkpoint)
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
        save_dir: &prepared.save_dir,
        pack_sha256: &prepared.pack_sha256,
        source_save: prepared.source_save.as_ref(),
        checkpoints_visited,
        session,
        presenter,
    };
    on_finish(&finish).map_err(TapeHostError::FinishCallback)?;

    Ok(TapeReplayOutcome {
        summary,
        endpoint,
        camp_save_acks,
        slot_0_bytes,
        slot_0_sha256,
        save_dir: prepared.save_dir,
        pack_sha256: prepared.pack_sha256,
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

struct PreparedIsolation {
    pack_dir: PathBuf,
    pack_sha256: String,
    save_dir: PathBuf,
    source_save: Option<SourceSaveProof>,
}

impl PreparedIsolation {
    fn verify_all_untouched(&self) -> Result<(), TapeHostError> {
        let actual_pack = hash_directory_tree(&self.pack_dir).map_err(TapeHostError::Isolation)?;
        if actual_pack != self.pack_sha256 {
            return Err(TapeHostError::Isolation(format!(
                "mounted pack {} was modified during tape replay: expected sha256 {}, got {actual_pack}",
                self.pack_dir.display(),
                self.pack_sha256
            )));
        }
        if let Some(source) = &self.source_save {
            let bytes = read_regular_non_symlink_bytes(&source.source_path, "tape source save")
                .map_err(TapeHostError::Isolation)?;
            let actual_sha = sha256_hex(&bytes);
            if actual_sha != source.sha256 {
                return Err(TapeHostError::Isolation(format!(
                    "tape source save {} was modified during replay: expected sha256 {}, got {actual_sha}",
                    source.source_path.display(),
                    source.sha256
                )));
            }
        }
        Ok(())
    }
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

fn validate_start_source(
    start: &TapeStart,
    source_save: &Option<PathBuf>,
) -> Result<Option<u64>, TapeHostError> {
    match (start, source_save) {
        (TapeStart::NewGame, None) => Ok(None),
        (TapeStart::NewGame, Some(path)) => Err(TapeHostError::BadStart(format!(
            "new-game tape must not supply a source save: {}",
            path.display()
        ))),
        (TapeStart::Save { .. }, None) => Err(TapeHostError::BadStart(
            "save-start tape requires a source save path".to_owned(),
        )),
        (TapeStart::Save { hash }, Some(_)) => Ok(Some(*hash)),
    }
}

fn prepare_isolation(
    config: &TapeHostConfig,
    expected_source_hash: Option<u64>,
) -> Result<PreparedIsolation, TapeHostError> {
    let pack =
        MountedPack::open(&config.pack_dir, "pack directory").map_err(TapeHostError::Isolation)?;

    // Validate and hash source save BEFORE creating any scratch dir or writing
    // into save_dir so a bad FNV-1a or symlink source never leaves side effects.
    let verified_source = match expected_source_hash {
        Some(expected_hash) => {
            let raw_source = config.source_save.as_deref().ok_or_else(|| {
                TapeHostError::BadStart("save-start tape requires a source save path".to_owned())
            })?;
            let canonical_source = pack
                .validate_existing_regular_file(raw_source, "tape source save", "mounted pack")
                .map_err(TapeHostError::Isolation)?;
            let source_bytes =
                read_regular_non_symlink_bytes(&canonical_source, "tape source save")
                    .map_err(TapeHostError::Isolation)?;
            let actual_fnv = fnv1a64(&source_bytes);
            if actual_fnv != expected_hash {
                return Err(TapeHostError::SourceSaveHashMismatch {
                    expected: expected_hash,
                    actual: actual_fnv,
                });
            }
            let source_sha256 = sha256_hex(&source_bytes);
            Some((canonical_source, source_bytes, actual_fnv, source_sha256))
        }
        None => None,
    };

    let (pack_dir, pack_sha256, boundary_root, save_dir) = match &config.isolation {
        TapeIsolation::FreshScratch(scratch_dir) => {
            let paths = IsolatedPaths::create(&config.pack_dir, scratch_dir)
                .map_err(TapeHostError::Isolation)?;
            (
                paths.pack_dir().to_path_buf(),
                paths.pack_sha256().to_owned(),
                paths.scratch_dir().to_path_buf(),
                paths.save_dir().to_path_buf(),
            )
        }
        TapeIsolation::ExistingEmptySaveDir(save_dir) => {
            let boundary = PathBoundary::open_private_empty_dir(
                pack,
                save_dir,
                "save directory",
                "mounted pack",
            )
            .map_err(TapeHostError::Isolation)?;
            let pack_dir = boundary.pack().canonical().to_path_buf();
            let pack_sha256 = hash_directory_tree(&pack_dir).map_err(TapeHostError::Isolation)?;
            let dir = boundary.dir().to_path_buf();
            (pack_dir, pack_sha256, dir.clone(), dir)
        }
    };

    let source_save = match verified_source {
        Some((canonical_source, source_bytes, actual_fnv, source_sha256)) => {
            if paths_overlap(&canonical_source, &boundary_root) {
                return Err(TapeHostError::Isolation(format!(
                    "tape source save {} overlaps isolated run directory {}",
                    canonical_source.display(),
                    boundary_root.display()
                )));
            }
            Some(copy_verified_source_slot(
                &save_dir,
                canonical_source,
                &source_bytes,
                actual_fnv,
                source_sha256,
            )?)
        }
        None => None,
    };

    Ok(PreparedIsolation {
        pack_dir,
        pack_sha256,
        save_dir,
        source_save,
    })
}

fn copy_verified_source_slot(
    save_dir: &Path,
    source_path: PathBuf,
    bytes: &[u8],
    fnv1a64: u64,
    sha256: String,
) -> Result<SourceSaveProof, TapeHostError> {
    let dest = save_dir.join("slot_1.sram");
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&dest)
        .map_err(|e| {
            TapeHostError::SourceSaveCopy(format!(
                "cannot create isolated slot {}: {e}",
                dest.display()
            ))
        })?;
    file.write_all(bytes)
        .and_then(|()| file.flush())
        .map_err(|e| {
            TapeHostError::SourceSaveCopy(format!(
                "cannot write isolated slot {}: {e}",
                dest.display()
            ))
        })?;
    drop(file);

    let readback = read_regular_non_symlink_bytes(&dest, "isolated slot_1.sram")
        .map_err(TapeHostError::SourceSaveCopy)?;
    if readback != bytes {
        return Err(TapeHostError::SourceSaveCopy(format!(
            "isolated slot {} readback differed from verified source bytes",
            dest.display()
        )));
    }
    Ok(SourceSaveProof {
        source_path,
        copied_path: dest,
        fnv1a64,
        sha256,
        bytes_len: bytes.len(),
        verified_before_copy: true,
    })
}

pub(crate) fn boot_tape_resource(
    pack_dir: &Path,
    save_dir: &Path,
    stepper: &HarnessStepper,
) -> Result<(PsivSessionResource, BootSource), String> {
    let pack = PackOverlay::base(pack_dir);
    let data = GameData::load(pack_dir).map_err(|e| format!("GameData::load failed: {e}"))?;
    let battle_files = BattleFiles::load_overlay(&pack)
        .map_err(|e| format!("BattleFiles::load_overlay failed: {e}"))?;
    let command_art = CommandUiArt::load_overlay(&pack)
        .map_err(|e| format!("CommandUiArt::load_overlay failed: {e}"))?;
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
        source,
        slot_issue,
        ..
    } = boot_session(data, stepper.selectors(), &options).map_err(|e| e.to_string())?;
    if let Some(issue) = slot_issue {
        return Err(format!("save slot boot failed: {issue:?}"));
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
    Ok((
        PsivSessionResource::from_headless_parts(
            session,
            pack,
            battle_assets,
            presenter,
            stepper.render_options(),
            boot_effects,
            false,
        ),
        source,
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

pub(crate) fn drive_tape_app<C>(
    app: &mut App,
    sequencer: &mut TapeSequencer,
    checkpoint_frames: &[u64],
    mut on_checkpoint: C,
) -> Result<usize, TapeHostError>
where
    C: FnMut(&TapeCheckpoint<'_>) -> Result<(), String>,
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
                    invoke_checkpoint(
                        app,
                        sequencer,
                        checkpoint_index,
                        obs,
                        actual_pad,
                        elapsed_ms,
                        &mut on_checkpoint,
                    )?;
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

fn invoke_checkpoint<C>(
    app: &App,
    sequencer: &mut TapeSequencer,
    checkpoint_index: usize,
    obs: TapeObservation,
    actual_pad: Pad,
    elapsed_ms: u64,
    on_checkpoint: &mut C,
) -> Result<(), TapeHostError>
where
    C: FnMut(&TapeCheckpoint<'_>) -> Result<(), String>,
{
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
        summary: sequencer.summary(),
        session,
        presenter,
    };
    on_checkpoint(&checkpoint).map_err(|error| TapeHostError::CheckpointCallback {
        index: checkpoint_index,
        frame,
        error,
    })?;
    let post_obs = observe_app(app)?;
    sequencer
        .verify_paused(post_obs)
        .map_err(TapeHostError::Sequence)?;
    Ok(())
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
