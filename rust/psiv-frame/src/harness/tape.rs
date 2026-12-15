//! Host-neutral tape boundary observation and title driving (#885, #886).
//!
//! Owns the pure protocol shared across native hosts (Godot, Bevy, and
//! headless verification drivers):
//! - [`TapeBoundaryCounters`]: counts only real consumed gameplay
//!   [`Session::frame`] ticks (`StepDriver::is_gameplay_frame()` with
//!   `pad.is_some()`), records the last gameplay [`Pad`] byte, tracks ordinary
//!   camp `SAVE` acknowledgements (`effects.camp_save_written`), and resets on
//!   title `START`/`CONTINUE` handoff (`effects.title_entered`).
//! - [`TitleDriver`]: edge-driven title-screen pad sequencer using
//!   [`Button::Start`] (`0x80`) rather than [`Button::Speak`] (`0x20`) so
//!   gameplay frame 0 never trips retail `#537` Speak hold-blocking
//!   (`SessionCore::accept_blocked`).
//! - [`TapeSequencer`]: exact per-tick acceptance of title handoff, gameplay
//!   pad/clock progression, negative-control pad dropping, paused-observation
//!   invariance, post-stop freeze verification, and required camp `SAVE`
//!   acknowledgements.
//!
//! Pure module: no filesystem I/O, no `std::env`, no host/engine types.

mod sequencer;

use psiv_core::RETAIL_SLOT_COUNT;
use psiv_runtime::tape::TapeStart;
use psiv_runtime::{Button, Pad, Session, SessionStamp, TitlePhase, TitleView, TitleWindow};

use crate::presenter::PresentationState;

use super::stepper::StepOutcome;

pub use sequencer::{
    DEFAULT_POST_STOP_CHECKS, TapeAction, TapeConfigError, TapeNext, TapeReplayConfig,
    TapeSequenceError, TapeSequencer, TapeSummary,
};

/// Real session-boundary counters for tape replay.
///
/// Updated by [`super::HarnessStepper::step_with`]. Title ticks and sessionless
/// battle fixtures never increment these counters; completing a title `START`
/// or `CONTINUE` entry resets them to zero so the next gameplay tick is
/// frame 1.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TapeBoundaryCounters {
    gameplay_frames: u64,
    last_pad: Option<Pad>,
    camp_save_writes: [u64; RETAIL_SLOT_COUNT],
}

impl TapeBoundaryCounters {
    /// Zeroed boundary counters prior to any gameplay frame.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            gameplay_frames: 0,
            last_pad: None,
            camp_save_writes: [0; RETAIL_SLOT_COUNT],
        }
    }

    /// Resets consumed gameplay frames, last pad, and camp `SAVE` acks to zero.
    pub fn reset(&mut self) {
        self.gameplay_frames = 0;
        self.last_pad = None;
        self.camp_save_writes = [0; RETAIL_SLOT_COUNT];
    }

    /// Records one completed [`super::HarnessStepper`] tick at the session
    /// boundary.
    pub(super) fn record_step(&mut self, outcome: &StepOutcome) {
        if outcome.effects.title_entered.is_some() {
            self.reset();
        }
        if outcome.driver.is_gameplay_frame()
            && let Some(pad) = outcome.pad
        {
            self.gameplay_frames = self.gameplay_frames.saturating_add(1);
            self.last_pad = Some(pad);
            if let Some(slot) = outcome.effects.camp_save_written
                && let Some(count) = self.camp_save_writes.get_mut(slot)
            {
                *count = count.saturating_add(1);
            }
        }
    }

    /// Consumed gameplay `Session::frame` count (excludes title and fixtures).
    #[must_use]
    pub const fn gameplay_frames(&self) -> u64 {
        self.gameplay_frames
    }

    /// Pad passed to the most recent gameplay `Session::frame`, if any.
    #[must_use]
    pub const fn last_pad(&self) -> Option<Pad> {
        self.last_pad
    }

    /// Successful ordinary camp `SAVE` counts indexed by zero-based retail slot.
    #[must_use]
    pub const fn camp_save_writes(&self) -> [u64; RETAIL_SLOT_COUNT] {
        self.camp_save_writes
    }

    /// Builds an immutable [`TapeObservation`] from these counters plus live
    /// read-only session and presentation state.
    #[must_use]
    pub(super) fn observe(
        &self,
        session: Option<&Session>,
        presenter: &PresentationState,
    ) -> TapeObservation {
        let session_state = match session {
            None => TapeSessionState::NotReady,
            Some(session) if !presenter.is_synced_with(session) => TapeSessionState::Unobserved,
            Some(session) => match session.title() {
                Some(view) => TapeSessionState::Title(TapeTitleState::from(view)),
                None => TapeSessionState::Gameplay,
            },
        };
        TapeObservation {
            gameplay_frames: self.gameplay_frames,
            last_pad: self.last_pad,
            camp_save_writes: self.camp_save_writes,
            session_stamp: session.map(Session::state_stamp),
            session: session_state,
            shell_tick: presenter.tick(),
        }
    }
}

/// Title-screen phase, window, and cursor observed at the replay boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TapeTitleState {
    /// Active retail title phase.
    pub phase: TitlePhase,
    /// Active retail title window.
    pub window: TitleWindow,
    /// Selected row index within the active title window.
    pub cursor: usize,
}

impl From<TitleView> for TapeTitleState {
    fn from(view: TitleView) -> Self {
        Self {
            phase: view.phase,
            window: view.window,
            cursor: view.cursor,
        }
    }
}

/// Session mode observed at a host tick boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TapeSessionState {
    /// Host has not installed a [`Session`] yet.
    NotReady,
    /// The session and presentation have no matching completed observation.
    Unobserved,
    /// Session is on the retail title front door.
    Title(TapeTitleState),
    /// Session is in gameplay (field, scene, menu, battle, or game-over fade).
    Gameplay,
}

/// Immutable host-neutral snapshot observed at one tick boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TapeObservation {
    /// Consumed gameplay `Session::frame` ticks since title entry or boot.
    pub gameplay_frames: u64,
    /// Pad consumed by the most recent gameplay `Session::frame`, if any.
    pub last_pad: Option<Pad>,
    /// Successful ordinary camp `SAVE` counts per zero-based retail slot.
    pub camp_save_writes: [u64; RETAIL_SLOT_COUNT],
    /// Opaque identity of the observed session, absent only before installation.
    pub session_stamp: Option<SessionStamp>,
    /// Session/title state at this boundary.
    pub session: TapeSessionState,
    /// Presentation tick counter (`PresentationState::tick`, including title).
    pub shell_tick: u64,
}

/// Target front-door entry for [`TitleDriver`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TitleGoal {
    /// Start a new game via `START` (row 0 with no saves, row 1 when saves exist).
    NewGame,
    /// Continue isolated slot 0 (`slot_1.sram`); fails closed if `CONTINUE`
    /// does not select slot 0 automatically.
    ContinueIsolatedSlot0,
    /// Continue a specific zero-based retail slot (`0..RETAIL_SLOT_COUNT`),
    /// stepping the slot cursor as needed.
    ContinueSlot(usize),
}

impl TitleGoal {
    /// Derives the title entry goal for a tape's [`TapeStart`].
    #[must_use]
    pub const fn for_tape_start(start: &TapeStart) -> Self {
        match start {
            TapeStart::NewGame => Self::NewGame,
            TapeStart::Save { .. } => Self::ContinueIsolatedSlot0,
        }
    }

    /// Returns `Some(TitleGoal::ContinueSlot(slot))` when `slot < RETAIL_SLOT_COUNT`.
    #[must_use]
    pub const fn continue_slot(slot: usize) -> Option<Self> {
        if slot < RETAIL_SLOT_COUNT {
            Some(Self::ContinueSlot(slot))
        } else {
            None
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::NewGame => "new-game",
            Self::ContinueIsolatedSlot0 | Self::ContinueSlot(_) => "save",
        }
    }
}

/// Edge-driven title-screen pad sequencer.
///
/// Alternates button press and [`Pad::NEUTRAL`] release ticks so every menu
/// step is a clean rising edge, and always confirms with [`Button::Start`]
/// (`0x80`) instead of [`Button::Speak`] (`0x20`) so gameplay frame 0 is never
/// affected by retail `#537` Speak hold-blocking.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TitleDriver {
    goal: TitleGoal,
    button_down: bool,
    input_edges: u64,
}

impl TitleDriver {
    /// Creates a fresh driver for `goal` with no held button and zero edges.
    #[must_use]
    pub const fn new(goal: TitleGoal) -> Self {
        Self {
            goal,
            button_down: false,
            input_edges: 0,
        }
    }

    /// The target front-door entry.
    #[must_use]
    pub const fn goal(&self) -> TitleGoal {
        self.goal
    }

    /// Total rising button edges issued on the title screen.
    #[must_use]
    pub const fn input_edges(&self) -> u64 {
        self.input_edges
    }

    /// Whether the previous tick held a button down (next tick releases to neutral).
    #[must_use]
    pub const fn button_down(&self) -> bool {
        self.button_down
    }

    /// Clears the held-button release latch without resetting `input_edges`.
    pub fn reset_edge(&mut self) {
        self.button_down = false;
    }

    /// Computes the exact [`Pad`] for the next title tick.
    ///
    /// # Errors
    ///
    /// Fails closed when a save-start goal sees no saves on `Menu`, when
    /// [`TitleGoal::ContinueIsolatedSlot0`] lands on a non-zero slot cursor, or
    /// when the title enters an unexpected phase/window.
    pub fn next_pad(&mut self, title: TapeTitleState) -> Result<Pad, TapeSequenceError> {
        if self.button_down {
            self.button_down = false;
            return Ok(Pad::NEUTRAL);
        }
        let pad = match title.phase {
            TitlePhase::Sega | TitlePhase::Reveal | TitlePhase::PressStart => {
                Pad::new(Button::Start)
            }
            TitlePhase::Menu => match self.goal {
                TitleGoal::NewGame => match title.window {
                    TitleWindow::SaveOptions if title.cursor != 1 => Pad::new(Button::Down),
                    TitleWindow::SaveOptions | TitleWindow::NoSave => Pad::new(Button::Start),
                    _ => {
                        return Err(TapeSequenceError::UnexpectedTitleState {
                            goal: self.goal,
                            title,
                        });
                    }
                },
                TitleGoal::ContinueIsolatedSlot0 | TitleGoal::ContinueSlot(_) => {
                    if title.window != TitleWindow::SaveOptions {
                        return Err(TapeSequenceError::SaveNotVisibleOnTitle);
                    }
                    if title.cursor != 0 {
                        Pad::new(Button::Up)
                    } else {
                        Pad::new(Button::Start)
                    }
                }
            },
            TitlePhase::Slots => match self.goal {
                TitleGoal::ContinueIsolatedSlot0 => {
                    if title.cursor != 0 {
                        return Err(TapeSequenceError::WrongContinueSlot {
                            cursor: title.cursor,
                        });
                    }
                    Pad::new(Button::Start)
                }
                TitleGoal::ContinueSlot(slot) if slot < RETAIL_SLOT_COUNT => {
                    if title.cursor < slot {
                        Pad::new(Button::Down)
                    } else if title.cursor > slot {
                        Pad::new(Button::Up)
                    } else {
                        Pad::new(Button::Start)
                    }
                }
                _ => {
                    return Err(TapeSequenceError::UnexpectedTitleState {
                        goal: self.goal,
                        title,
                    });
                }
            },
            TitlePhase::EraseSlots | TitlePhase::EraseConfirm | TitlePhase::SoundTest => {
                return Err(TapeSequenceError::UnexpectedTitleState {
                    goal: self.goal,
                    title,
                });
            }
        };
        self.button_down = true;
        self.input_edges = self.input_edges.saturating_add(1);
        Ok(pad)
    }
}
