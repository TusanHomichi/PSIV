//! Shared launch-selector snapshots, capture-schedule parsing, session boot
//! precedence, post-boot capture/stepper orchestration, and scheduled state
//! dump formatting (#886).
//!
//! This module is pure: it never reads process globals (`std::env`), never
//! writes files, and carries no host or GPU dependencies. Each host supplies
//! environment lookups, command-line arguments, and schedule file contents as
//! explicit inputs; Godot retains OS lookup, `OnceLock`, logging, view/audio,
//! timing, and GPU presentation.

mod battle;
mod boot;
mod campaign;
mod ending;
mod input_probe;
mod meeting;
mod probe;
mod schedule;
mod selectors;
mod state;
mod stepper;
mod tape;

pub use battle::observed_battle_menu;
pub use boot::{BootError, BootOptions, BootOutcome, BootSource, SlotBootIssue, boot_session};
pub use campaign::{
    campaign_observation, observed_campaign_details, observed_play_state, play_observation,
};
pub use ending::{ENDING_EVENT, EndingCapture, EndingProbe};
pub use input_probe::{
    InputProbe, InputProbeError, OPENING_UP_FIRST_TICK, OPENING_UP_RELEASE_TICK,
};
pub use meeting::{MEETING_RIKA_EVENT, MeetingRikaProbe};
pub use schedule::{
    ShotSchedule, ShotScheduleEntry, ShotScheduleError, parse_shot_schedule, scheduled_at,
    single_shot_path,
};
pub use selectors::{
    BATTLE_ARGUMENT, CampFixture, DEFAULT_BATTLE_FORMATION, DEFAULT_EVENT_FRAME,
    DEFAULT_SINGLE_SHOT_FRAME, DebugVar, LOAD_SLOT_ARGUMENT, LaunchSelectors, RequestedSaveSlot,
    parse_event_frame, parse_hex_u16,
};
pub use state::{format_debug_state, observed_debug_state, visible_follower_count};
pub use stepper::{
    BattleFixtureOutcome, HarnessStepper, HookOutcome, PendingCapture, StepDriver, StepOutcome,
};
pub use tape::{
    DEFAULT_POST_STOP_CHECKS, TapeAction, TapeBoundaryCounters, TapeConfigError, TapeNext,
    TapeObservation, TapeReplayConfig, TapeSequenceError, TapeSequencer, TapeSessionState,
    TapeSummary, TapeTitleState, TitleDriver, TitleGoal,
};
