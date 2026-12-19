//! Native campaign tape replay command (`psiv-native-verify tape`) and
//! observation/evidence contracts (`#887`).

pub(crate) mod bevy;
pub mod cli;
pub mod evidence;
pub mod orchestrate;
pub mod runner;

pub use crate::driver::terminate_process_group;
pub use cli::{
    DEFAULT_TIMEOUT_SECS, TAPE_USAGE, TapeAction, TapeArgs, TapeBackend, parse_int_auto,
    parse_tape_args, validate_expect_cell,
};
pub use orchestrate::run_tape;
pub use runner::{DEFAULT_CANCEL_GRACE, DEFAULT_TIMEOUT_GRACE, TapeError};
