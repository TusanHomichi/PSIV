//! Pure tape replay sequencer over [`TapeObservation`] (#885, #886).

use std::fmt;

use psiv_core::RETAIL_SLOT_COUNT;
use psiv_runtime::Pad;
use psiv_runtime::tape::Tape;

use super::{TapeObservation, TapeSessionState, TapeTitleState, TitleDriver, TitleGoal};

/// Default number of frozen post-stop host ticks verified before finishing.
pub const DEFAULT_POST_STOP_CHECKS: u64 = 2;

/// Pure configuration for [`TapeSequencer`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TapeReplayConfig {
    /// Optional prefix frame limit (`1..=tape.pads.len()`). `None` replays the
    /// entire tape (including zero-frame save `CONTINUE` probes).
    pub stop_at: Option<u64>,
    /// Optional negative-control frame index whose injected pad is replaced with
    /// [`Pad::NEUTRAL`] while verification still expects the tape's true pad.
    pub drop_pad_at: Option<u64>,
    /// Optional zero-based retail save slot (`0..RETAIL_SLOT_COUNT`) that must
    /// observe at least one ordinary camp `SAVE` acknowledgement before finish.
    pub require_save_slot: Option<usize>,
    /// Number of frozen post-stop host ticks verified before finishing.
    pub post_stop_checks: u64,
}

impl Default for TapeReplayConfig {
    fn default() -> Self {
        Self {
            stop_at: None,
            drop_pad_at: None,
            require_save_slot: None,
            post_stop_checks: DEFAULT_POST_STOP_CHECKS,
        }
    }
}

/// Configuration errors rejected before replay starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TapeConfigError {
    /// `stop_at` was `0` or exceeded `declared_frames`.
    InvalidStopAt {
        /// Requested stop frame.
        stop_at: u64,
        /// Declared tape length.
        declared_frames: u64,
    },
    /// The requested dropped input would never be consumed.
    UnusedDrop {
        /// Zero-based index of the selected pad.
        index: u64,
        /// Number of pads in the selected replay prefix.
        expected_frames: u64,
    },
    /// Replacing the selected pad with neutral would leave the input unchanged.
    NeutralDrop {
        /// Zero-based index of the selected pad.
        index: u64,
    },
    /// `require_save_slot` was outside `0..RETAIL_SLOT_COUNT`.
    InvalidRequiredSaveSlot {
        /// Invalid zero-based slot index.
        slot: usize,
    },
    /// `post_stop_checks` was zero (post-stop freeze verification cannot be disabled).
    ZeroPostStopChecks,
}

impl fmt::Display for TapeConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidStopAt {
                stop_at,
                declared_frames,
            } => write!(
                f,
                "stop_at ({stop_at}) must be within 1..={declared_frames}"
            ),
            Self::UnusedDrop {
                index,
                expected_frames,
            } => {
                write!(
                    f,
                    "drop_pad_at ({index}) must select an input in the replay ({expected_frames} frames)"
                )
            }
            Self::NeutralDrop { index } => {
                write!(f, "drop_pad_at ({index}) selects an already neutral input")
            }
            Self::InvalidRequiredSaveSlot { slot } => {
                write!(
                    f,
                    "required save slot {slot} must be within 0..{RETAIL_SLOT_COUNT}"
                )
            }
            Self::ZeroPostStopChecks => {
                write!(f, "post_stop_checks must be at least 1")
            }
        }
    }
}

impl std::error::Error for TapeConfigError {}

/// Next host input/stepping command following title handoff or a consumed frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TapeNext {
    /// Apply `pad` through the host's ordinary input path for gameplay byte `index`.
    ApplyPad {
        /// Zero-based tape byte index (`0..expected_frames`).
        index: u64,
        /// Pad byte to apply (`Pad::NEUTRAL` when `dropped` is true).
        pad: Pad,
        /// True when `drop_pad_at == Some(index)` replaced the tape pad.
        dropped: bool,
    },
    /// Stop/freeze gameplay stepping and release inputs to [`Pad::NEUTRAL`].
    Freeze,
}

/// Exact sequencing decision produced by [`TapeSequencer::observe`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TapeAction {
    /// Wait for session boot, consumption of the applied pad, or remaining
    /// frozen post-stop checks.
    Wait,
    /// Apply `pad` through ordinary host input while on the title screen.
    ApplyTitlePad(Pad),
    /// Title handed off to gameplay at `shell_tick` with zero consumed frames;
    /// execute `next` immediately (no neutral gap).
    Handoff {
        /// `PresentationState::tick` at title handoff.
        shell_tick: u64,
        /// First gameplay pad to apply, or [`TapeNext::Freeze`] for 0-frame tapes.
        next: TapeNext,
    },
    /// Gameplay frame `consumed` (`1..=expected_frames`) was accepted with exact
    /// pad and clock checks; after any host-side checks at `consumed`, execute `next`.
    FrameConsumed {
        /// Total gameplay frames consumed so far (`1..=expected_frames`).
        consumed: u64,
        /// Exact pad consumed by `Session::frame` on this frame.
        actual_pad: Pad,
        /// `PresentationState::tick` after this gameplay frame.
        shell_tick: u64,
        /// Next pad to apply, or [`TapeNext::Freeze`] when `consumed == expected_frames`.
        next: TapeNext,
    },
    /// All gameplay frames, post-stop freeze checks, and any required ordinary
    /// camp `SAVE` acknowledgement succeeded.
    Finish,
}

/// Observed sequencing telemetry accumulated by [`TapeSequencer`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TapeSummary {
    /// Total pad bytes declared by the tape.
    pub frames_declared: u64,
    /// Prefix limit if `stop_at` was configured.
    pub frames_limit: Option<u64>,
    /// Target gameplay frame count (`frames_limit.unwrap_or(frames_declared)`).
    pub expected_frames: u64,
    /// Gameplay frames accepted so far.
    pub frames_consumed: u64,
    /// Rising input edges issued on the title screen.
    pub title_input_edges: u64,
    /// `PresentationState::tick` when title handed off to gameplay.
    pub title_handoff_shell_tick: Option<u64>,
    /// `PresentationState::tick` after gameplay frame 1.
    pub first_gameplay_shell_tick: Option<u64>,
    /// Gameplay frame number at frame 1 (`Some(1)` once consumed).
    pub first_gameplay_session_frame: Option<u64>,
    /// Pad accepted on gameplay frame 1.
    pub first_pad: Option<Pad>,
    /// Pad accepted on the final gameplay frame (`expected_frames > 0`).
    pub last_pad: Option<Pad>,
    /// `PresentationState::tick` after the final gameplay frame (`expected_frames > 0`).
    pub stop_shell_tick: Option<u64>,
    /// Negative-control tape index where the injected pad was dropped to neutral.
    pub dropped_pad_at: Option<u64>,
    /// Frozen post-stop host ticks verified after reaching `expected_frames`.
    pub post_stop_callbacks_checked: Option<u64>,
    /// Gameplay frame counter observed at the end of post-stop freeze checks.
    pub post_stop_session_frames: Option<u64>,
    /// Ordinary camp `SAVE` counts observed at finish (or save-ack refusal).
    pub camp_save_acks: Option<[u64; RETAIL_SLOT_COUNT]>,
}

/// Fail-closed sequencing errors returned by [`TapeSequencer`] and [`TitleDriver`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TapeSequenceError {
    /// Save-start tape reached the title menu without `TitleWindow::SaveOptions`.
    SaveNotVisibleOnTitle,
    /// Save-start tape entered `TitlePhase::Slots` with cursor not on isolated slot 0.
    WrongContinueSlot {
        /// Observed zero-based slot cursor.
        cursor: usize,
    },
    /// Title screen entered an unexpected phase or window for the requested goal.
    UnexpectedTitleState {
        /// Active title goal.
        goal: TitleGoal,
        /// Observed title state.
        title: TapeTitleState,
    },
    /// Gameplay frame counter was non-zero before the first tape pad was applied.
    GameplayBeforeFirstPad {
        /// Observed gameplay frame count at handoff.
        observed: u64,
    },
    /// Session disappeared after gameplay started.
    SessionUnavailable,
    /// The presented session did not own this completed tick.
    UnobservedSession,
    /// A replay changed owners or an observed boundary changed without a tick.
    ReplacedBoundary,
    /// Title screen reappeared after gameplay started.
    TitleReappeared {
        /// Observed title state.
        title: TapeTitleState,
    },
    /// Gameplay frame counter jumped, went backwards, or ran past `expected_frames`.
    GameplayBoundaryJump {
        /// Previously accepted gameplay frame count.
        consumed: u64,
        /// Observed gameplay frame count.
        observed: u64,
        /// Target gameplay frame count.
        expected_frames: u64,
    },
    /// Presentation shell tick advanced without advancing gameplay frames.
    ShellTickWithoutGameplayStep {
        /// Previously accepted gameplay frame count.
        consumed: u64,
        /// Last accepted presentation shell tick.
        expected_shell_tick: u64,
        /// Observed presentation shell tick.
        observed_shell_tick: u64,
    },
    /// First gameplay frame's shell tick did not immediately follow title handoff.
    FirstFrameShellTickGap {
        /// Presentation shell tick at title handoff.
        handoff_tick: u64,
        /// Presentation shell tick at gameplay frame 1.
        first_tick: u64,
    },
    /// Subsequent gameplay frame's shell tick did not advance by 1.
    ShellTickStepMismatch {
        /// Newly accepted gameplay frame number (`>= 2`).
        consumed: u64,
        /// Expected presentation shell tick (`previous + 1`).
        expected_shell_tick: u64,
        /// Observed presentation shell tick.
        observed_shell_tick: u64,
    },
    /// Pad consumed by `Session::frame` did not match the tape byte at `index`.
    PadMismatch {
        /// Zero-based tape byte index.
        index: u64,
        /// Pad declared by the tape at `index`.
        expected: Pad,
        /// Pad reported at the session boundary (`None` if absent).
        actual: Option<Pad>,
    },
    /// Gameplay or presentation advanced while paused for an observation.
    SessionAdvancedWhilePaused {
        /// Expected gameplay frame count.
        consumed: u64,
        /// Observed gameplay frame count.
        observed: u64,
        /// Expected presentation shell tick.
        expected_shell_tick: u64,
        /// Observed presentation shell tick.
        observed_shell_tick: u64,
    },
    /// Gameplay or presentation advanced during post-stop freeze checks.
    GameplayAdvancedAfterStop {
        /// Target gameplay frame count at stop.
        expected_frames: u64,
        /// Observed gameplay frame count.
        observed_frames: u64,
        /// Presentation shell tick latched at freeze.
        expected_shell_tick: u64,
        /// Observed presentation shell tick.
        observed_shell_tick: u64,
    },
    /// Required ordinary camp `SAVE` acknowledgement was absent for `slot`.
    MissingSaveAck {
        /// Zero-based slot index that had zero camp saves.
        slot: usize,
    },
    /// Sequencer was observed again after already reaching a terminal failure.
    AlreadyFailed,
    /// Sequencer was observed again after already finishing cleanly.
    AlreadyFinished,
}

impl fmt::Display for TapeSequenceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SaveNotVisibleOnTitle => {
                write!(
                    f,
                    "verified save is not visible in the CONTINUE title window"
                )
            }
            Self::WrongContinueSlot { .. } => {
                write!(f, "CONTINUE did not select isolated slot 1")
            }
            Self::UnexpectedTitleState { goal, title } => write!(
                f,
                "unexpected title phase {:?} (window {:?}, cursor {}) for {}",
                title.phase,
                title.window,
                title.cursor,
                goal.label()
            ),
            Self::GameplayBeforeFirstPad { .. } => {
                write!(f, "gameplay advanced before the first tape pad")
            }
            Self::UnobservedSession => {
                write!(f, "session frame has no matching presentation observation")
            }
            Self::ReplacedBoundary => {
                write!(
                    f,
                    "a different session or frozen state replaced the replay boundary"
                )
            }
            Self::SessionUnavailable => {
                write!(f, "session became unavailable during tape replay")
            }
            Self::TitleReappeared { .. } => {
                write!(f, "title reappeared during tape replay")
            }
            Self::GameplayBoundaryJump { .. } => {
                write!(f, "gameplay boundary jumped or ran past the tape")
            }
            Self::ShellTickWithoutGameplayStep {
                expected_shell_tick,
                observed_shell_tick,
                ..
            } => write!(
                f,
                "shell tick advanced without consuming a gameplay frame (expected {expected_shell_tick}, got {observed_shell_tick})"
            ),
            Self::FirstFrameShellTickGap { .. } => {
                write!(
                    f,
                    "first gameplay Session frame did not follow title handoff"
                )
            }
            Self::ShellTickStepMismatch {
                consumed,
                expected_shell_tick,
                observed_shell_tick,
            } => write!(
                f,
                "gameplay frame {consumed} shell tick mismatch: expected {expected_shell_tick}, got {observed_shell_tick}"
            ),
            Self::PadMismatch {
                index,
                expected,
                actual,
            } => match actual {
                Some(got) => write!(
                    f,
                    "pad boundary mismatch at byte {index}: expected {:02x}, got {:02x}",
                    expected.bits(),
                    got.bits()
                ),
                None => write!(
                    f,
                    "pad boundary mismatch at byte {index}: expected {:02x}, got none",
                    expected.bits()
                ),
            },
            Self::SessionAdvancedWhilePaused { .. } => {
                write!(
                    f,
                    "Session advanced while capturing a frame-addressed observation"
                )
            }
            Self::GameplayAdvancedAfterStop { .. } => {
                write!(f, "gameplay advanced after exact tape stop")
            }
            Self::MissingSaveAck { slot } => write!(
                f,
                "ordinary camp SAVE acknowledgement absent for slot {}",
                slot + 1
            ),
            Self::AlreadyFailed => write!(f, "tape sequencer already failed"),
            Self::AlreadyFinished => write!(f, "tape sequencer already finished"),
        }
    }
}

impl std::error::Error for TapeSequenceError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SequencerPhase {
    Title,
    Gameplay {
        last_shell_tick: u64,
    },
    Frozen {
        checks_completed: u64,
        freeze_shell_tick: u64,
    },
    Finished,
    Failed,
}

/// Host-neutral tape replay sequencer over [`TapeObservation`].
///
/// Validates replay bounds at construction, drives the title screen through
/// [`TitleDriver`], verifies exact 1:1 gameplay frame consumption and pad echo,
/// enforces post-stop freeze invariance, and verifies optional camp `SAVE`
/// acknowledgements.
#[derive(Clone, Debug)]
pub struct TapeSequencer {
    tape: Tape,
    config: TapeReplayConfig,
    title: TitleDriver,
    phase: SequencerPhase,
    last: Option<TapeObservation>,
    summary: TapeSummary,
}

impl TapeSequencer {
    /// Validates `config` against `tape` and builds a fresh sequencer starting
    /// at the title screen.
    ///
    /// # Errors
    ///
    /// Returns [`TapeConfigError`] if `stop_at` is `0` or exceeds `tape.pads.len()`,
    /// the dropped pad is neutral or outside the consumed prefix,
    /// `require_save_slot` is outside `0..RETAIL_SLOT_COUNT`, or
    /// `post_stop_checks == 0`.
    pub fn new(tape: Tape, config: TapeReplayConfig) -> Result<Self, TapeConfigError> {
        Self::try_new(tape, config).map_err(|(_, error)| error)
    }

    /// Like [`Self::new`], returning the original tape on a configuration
    /// error so a host can retry without reloading or copying the pad buffer.
    pub fn try_new(tape: Tape, config: TapeReplayConfig) -> Result<Self, (Tape, TapeConfigError)> {
        let declared_frames = tape.pads.len() as u64;
        let expected_frames = match Self::validate(config, &tape.pads) {
            Ok(count) => count,
            Err(error) => return Err((tape, error)),
        };
        let goal = TitleGoal::for_tape_start(&tape.start);
        Ok(Self {
            tape,
            config,
            title: TitleDriver::new(goal),
            phase: SequencerPhase::Title,
            last: None,
            summary: TapeSummary {
                frames_declared: declared_frames,
                frames_limit: config.stop_at,
                expected_frames,
                ..TapeSummary::default()
            },
        })
    }

    fn validate(config: TapeReplayConfig, pads: &[u8]) -> Result<u64, TapeConfigError> {
        let declared_frames = pads.len() as u64;
        let expected_frames = match config.stop_at {
            Some(stop_at) => {
                if stop_at == 0 || stop_at > declared_frames {
                    return Err(TapeConfigError::InvalidStopAt {
                        stop_at,
                        declared_frames,
                    });
                }
                stop_at
            }
            None => declared_frames,
        };
        if let Some(index) = config.drop_pad_at {
            let unused = TapeConfigError::UnusedDrop {
                index,
                expected_frames,
            };
            let Some(&pad) = usize::try_from(index)
                .ok()
                .filter(|_| index < expected_frames)
                .and_then(|offset| pads.get(offset))
            else {
                return Err(unused);
            };
            if Pad::from_bits(pad) == Pad::NEUTRAL {
                return Err(TapeConfigError::NeutralDrop { index });
            }
        }
        if let Some(slot) = config.require_save_slot
            && slot >= RETAIL_SLOT_COUNT
        {
            return Err(TapeConfigError::InvalidRequiredSaveSlot { slot });
        }
        if config.post_stop_checks == 0 {
            return Err(TapeConfigError::ZeroPostStopChecks);
        }
        Ok(expected_frames)
    }

    /// Underlying tape being replayed.
    #[must_use]
    pub fn tape(&self) -> &Tape {
        &self.tape
    }

    /// Recover the original tape to restart playback without copying the inputs.
    #[must_use]
    pub fn into_tape(self) -> Tape {
        self.tape
    }

    /// Validated replay configuration.
    #[must_use]
    pub const fn config(&self) -> TapeReplayConfig {
        self.config
    }

    /// Telemetry accumulated so far.
    #[must_use]
    pub const fn summary(&self) -> TapeSummary {
        self.summary
    }

    /// Whether the sequencer has reached the post-stop freeze window or a
    /// terminal (`Finished` / `Failed`) state.
    #[must_use]
    pub const fn is_frozen_or_terminal(&self) -> bool {
        matches!(
            self.phase,
            SequencerPhase::Frozen { .. } | SequencerPhase::Finished | SequencerPhase::Failed
        )
    }

    /// Whether the replay completed cleanly (`TapeAction::Finish` was returned).
    #[must_use]
    pub const fn is_finished(&self) -> bool {
        matches!(self.phase, SequencerPhase::Finished)
    }

    /// Processes one host-tick [`TapeObservation`] and returns the exact next
    /// [`TapeAction`].
    ///
    /// # Errors
    ///
    /// Fails closed on any title, boundary, pad, clock, post-stop freeze, or
    /// required save-acknowledgement violation and latches the sequencer into
    /// a terminal failed state.
    pub fn observe(&mut self, obs: TapeObservation) -> Result<TapeAction, TapeSequenceError> {
        self.check_boundary(obs)?;
        let action = match self.phase {
            SequencerPhase::Failed => Err(TapeSequenceError::AlreadyFailed),
            SequencerPhase::Finished => Err(TapeSequenceError::AlreadyFinished),
            SequencerPhase::Title => self.observe_title(obs),
            SequencerPhase::Gameplay { last_shell_tick } => {
                self.observe_gameplay(obs, last_shell_tick)
            }
            SequencerPhase::Frozen {
                checks_completed,
                freeze_shell_tick,
            } => self.observe_frozen(obs, checks_completed, freeze_shell_tick),
        }?;
        self.last = Some(obs);
        Ok(action)
    }

    fn check_boundary(&mut self, obs: TapeObservation) -> Result<(), TapeSequenceError> {
        if matches!(
            self.phase,
            SequencerPhase::Failed | SequencerPhase::Finished
        ) {
            return Ok(());
        }
        let prior = self.last.and_then(|previous| previous.session_stamp);
        match (prior, obs.session_stamp) {
            (Some(last), Some(current)) if !last.same_session(current) => {
                return self.fail(TapeSequenceError::ReplacedBoundary);
            }
            (Some(_), None) => return self.fail(TapeSequenceError::SessionUnavailable),
            (None, None) if obs.session != TapeSessionState::NotReady => {
                return self.fail(TapeSequenceError::UnobservedSession);
            }
            _ => {}
        }
        if let Some(last) = self.last
            && obs.session == TapeSessionState::Gameplay
            && last.session == TapeSessionState::Gameplay
            && obs.shell_tick == last.shell_tick
            && obs.gameplay_frames == last.gameplay_frames
            && obs != last
        {
            return self.fail(TapeSequenceError::ReplacedBoundary);
        }
        Ok(())
    }

    /// Verifies that neither gameplay frames nor presentation ticks advanced
    /// while the host paused stepping (for example, during a frame-addressed
    /// observation capture).
    ///
    /// # Errors
    ///
    /// Latches failure and returns [`TapeSequenceError`] if the session left
    /// gameplay or advanced its gameplay frame or presentation tick counter.
    pub fn verify_paused(&mut self, obs: TapeObservation) -> Result<(), TapeSequenceError> {
        self.check_boundary(obs)?;
        let expected_shell_tick = match self.phase {
            SequencerPhase::Gameplay { last_shell_tick } => last_shell_tick,
            SequencerPhase::Frozen {
                freeze_shell_tick, ..
            } => freeze_shell_tick,
            SequencerPhase::Failed => return Err(TapeSequenceError::AlreadyFailed),
            SequencerPhase::Finished => return Err(TapeSequenceError::AlreadyFinished),
            SequencerPhase::Title => {
                return self.fail(TapeSequenceError::SessionAdvancedWhilePaused {
                    consumed: self.summary.frames_consumed,
                    observed: obs.gameplay_frames,
                    expected_shell_tick: 0,
                    observed_shell_tick: obs.shell_tick,
                });
            }
        };
        if let Some(error) = gameplay_session_error(obs.session) {
            return self.fail(error);
        }
        if obs.gameplay_frames != self.summary.frames_consumed
            || obs.shell_tick != expected_shell_tick
        {
            return self.fail(TapeSequenceError::SessionAdvancedWhilePaused {
                consumed: self.summary.frames_consumed,
                observed: obs.gameplay_frames,
                expected_shell_tick,
                observed_shell_tick: obs.shell_tick,
            });
        }
        Ok(())
    }

    fn observe_title(&mut self, obs: TapeObservation) -> Result<TapeAction, TapeSequenceError> {
        match obs.session {
            TapeSessionState::NotReady => Ok(TapeAction::Wait),
            TapeSessionState::Unobserved => self.fail(TapeSequenceError::UnobservedSession),
            TapeSessionState::Title(title) => match self.title.next_pad(title) {
                Ok(pad) => {
                    self.summary.title_input_edges = self.title.input_edges();
                    Ok(TapeAction::ApplyTitlePad(pad))
                }
                Err(error) => self.fail(error),
            },
            TapeSessionState::Gameplay => {
                if obs.gameplay_frames != 0 {
                    return self.fail(TapeSequenceError::GameplayBeforeFirstPad {
                        observed: obs.gameplay_frames,
                    });
                }
                self.title.reset_edge();
                self.summary.title_handoff_shell_tick = Some(obs.shell_tick);
                if self.summary.expected_frames == 0 {
                    self.phase = SequencerPhase::Frozen {
                        checks_completed: 0,
                        freeze_shell_tick: obs.shell_tick,
                    };
                    Ok(TapeAction::Handoff {
                        shell_tick: obs.shell_tick,
                        next: TapeNext::Freeze,
                    })
                } else {
                    self.phase = SequencerPhase::Gameplay {
                        last_shell_tick: obs.shell_tick,
                    };
                    let next = self.next_gameplay_pad(0);
                    Ok(TapeAction::Handoff {
                        shell_tick: obs.shell_tick,
                        next,
                    })
                }
            }
        }
    }

    fn observe_gameplay(
        &mut self,
        obs: TapeObservation,
        last_shell_tick: u64,
    ) -> Result<TapeAction, TapeSequenceError> {
        if let Some(error) = gameplay_session_error(obs.session) {
            return self.fail(error);
        }
        let consumed = self.summary.frames_consumed;
        if obs.gameplay_frames == consumed {
            if obs.shell_tick != last_shell_tick {
                return self.fail(TapeSequenceError::ShellTickWithoutGameplayStep {
                    consumed,
                    expected_shell_tick: last_shell_tick,
                    observed_shell_tick: obs.shell_tick,
                });
            }
            return Ok(TapeAction::Wait);
        }
        let expected_next = consumed.saturating_add(1);
        if obs.gameplay_frames != expected_next
            || obs.gameplay_frames > self.summary.expected_frames
        {
            return self.fail(TapeSequenceError::GameplayBoundaryJump {
                consumed,
                observed: obs.gameplay_frames,
                expected_frames: self.summary.expected_frames,
            });
        }
        // Offering the next pad is speculative. A checkpoint or paused
        // capture can fail before the host ever applies that input.
        if self.config.drop_pad_at == Some(consumed) {
            if obs.last_pad != Some(Pad::NEUTRAL) {
                return self.fail(TapeSequenceError::PadMismatch {
                    index: consumed,
                    expected: Pad::NEUTRAL,
                    actual: obs.last_pad,
                });
            }
            self.summary.dropped_pad_at = Some(consumed);
        }
        let wanted = self.tape_pad(consumed);
        if obs.last_pad != Some(wanted) {
            return self.fail(TapeSequenceError::PadMismatch {
                index: consumed,
                expected: wanted,
                actual: obs.last_pad,
            });
        }
        let expected_tick = last_shell_tick.saturating_add(1);
        if expected_next == 1 {
            let handoff_tick = self
                .summary
                .title_handoff_shell_tick
                .unwrap_or(last_shell_tick);
            if obs.shell_tick != handoff_tick.saturating_add(1) {
                return self.fail(TapeSequenceError::FirstFrameShellTickGap {
                    handoff_tick,
                    first_tick: obs.shell_tick,
                });
            }
            self.summary.first_gameplay_shell_tick = Some(obs.shell_tick);
            self.summary.first_gameplay_session_frame = Some(expected_next);
            self.summary.first_pad = Some(wanted);
        } else if obs.shell_tick != expected_tick {
            return self.fail(TapeSequenceError::ShellTickStepMismatch {
                consumed: expected_next,
                expected_shell_tick: expected_tick,
                observed_shell_tick: obs.shell_tick,
            });
        }

        self.summary.frames_consumed = expected_next;
        let next = if expected_next == self.summary.expected_frames {
            self.summary.last_pad = Some(wanted);
            self.summary.stop_shell_tick = Some(obs.shell_tick);
            self.phase = SequencerPhase::Frozen {
                checks_completed: 0,
                freeze_shell_tick: obs.shell_tick,
            };
            TapeNext::Freeze
        } else {
            self.phase = SequencerPhase::Gameplay {
                last_shell_tick: obs.shell_tick,
            };
            self.next_gameplay_pad(expected_next)
        };
        Ok(TapeAction::FrameConsumed {
            consumed: expected_next,
            actual_pad: wanted,
            shell_tick: obs.shell_tick,
            next,
        })
    }

    fn observe_frozen(
        &mut self,
        obs: TapeObservation,
        checks_completed: u64,
        freeze_shell_tick: u64,
    ) -> Result<TapeAction, TapeSequenceError> {
        if let Some(error) = gameplay_session_error(obs.session) {
            return self.fail(error);
        }
        if obs.gameplay_frames != self.summary.expected_frames
            || obs.shell_tick != freeze_shell_tick
        {
            return self.fail(TapeSequenceError::GameplayAdvancedAfterStop {
                expected_frames: self.summary.expected_frames,
                observed_frames: obs.gameplay_frames,
                expected_shell_tick: freeze_shell_tick,
                observed_shell_tick: obs.shell_tick,
            });
        }
        let checked = checks_completed.saturating_add(1);
        if checked < self.config.post_stop_checks {
            self.phase = SequencerPhase::Frozen {
                checks_completed: checked,
                freeze_shell_tick,
            };
            return Ok(TapeAction::Wait);
        }
        self.summary.post_stop_callbacks_checked = Some(checked);
        self.summary.post_stop_session_frames = Some(obs.gameplay_frames);
        self.summary.camp_save_acks = Some(obs.camp_save_writes);
        if let Some(slot) = self.config.require_save_slot
            && obs.camp_save_writes[slot] == 0
        {
            return self.fail(TapeSequenceError::MissingSaveAck { slot });
        }
        self.phase = SequencerPhase::Finished;
        Ok(TapeAction::Finish)
    }

    fn tape_pad(&self, index: u64) -> Pad {
        let idx = usize::try_from(index).expect("validated tape index fits usize");
        Pad::from_bits(self.tape.pads[idx])
    }

    fn next_gameplay_pad(&self, index: u64) -> TapeNext {
        let dropped = self.config.drop_pad_at == Some(index);
        let pad = if dropped {
            Pad::NEUTRAL
        } else {
            self.tape_pad(index)
        };
        TapeNext::ApplyPad {
            index,
            pad,
            dropped,
        }
    }

    fn fail<T>(&mut self, error: TapeSequenceError) -> Result<T, TapeSequenceError> {
        self.phase = SequencerPhase::Failed;
        Err(error)
    }
}

fn gameplay_session_error(session: TapeSessionState) -> Option<TapeSequenceError> {
    match session {
        TapeSessionState::Gameplay => None,
        TapeSessionState::NotReady => Some(TapeSequenceError::SessionUnavailable),
        TapeSessionState::Unobserved => Some(TapeSequenceError::UnobservedSession),
        TapeSessionState::Title(title) => Some(TapeSequenceError::TitleReappeared { title }),
    }
}
