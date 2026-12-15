//! Native campaign tape replay command (`psiv-native-verify tape`) and
//! observation/evidence contracts (`#887`).
//!
//! The public tape launcher delegates to this command. Replay uses
//! [`crate::run_root`], [`crate::godot`], [`crate::native_rss`],
//! [`crate::requests`], [`crate::receipt`], [`crate::certification`], and
//! [`evidence`].

pub(crate) mod bevy;
pub mod cli;
pub mod env;
pub mod evidence;
pub mod orchestrate;
mod process;
pub mod runner;

pub use crate::driver::terminate_process_group;
pub use cli::{
    DEFAULT_TIMEOUT_SECS, TAPE_USAGE, TapeAction, TapeArgs, TapeBackend, parse_int_auto,
    parse_tape_args, validate_expect_cell,
};
pub use env::{ReplayEnvInputs, build_replay_env, format_tape_summary};
pub use orchestrate::run_tape;
pub use runner::{
    DEFAULT_CANCEL_GRACE, DEFAULT_TIMEOUT_GRACE, TapeError, TapeOutcome, TapeRunConfig,
    replay_tape, replay_tape_with_probe,
};
