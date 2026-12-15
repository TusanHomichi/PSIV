//! Process-scoped Godot adapter over [`psiv_frame::harness`].
//!
//! Reads the process environment and command-line arguments once into a
//! [`LaunchSelectors`] snapshot, and reads `PSIV_DEBUG_SHOT_SCHEDULE` once into
//! a [`ShotSchedule`], reporting schedule errors through `godot_error!`.

use std::sync::OnceLock;

use godot::prelude::godot_error;
pub(crate) use psiv_frame::harness::{DebugVar, LaunchSelectors, ShotSchedule};

/// The launch selectors captured once from the process environment and argv.
pub(crate) fn selectors() -> &'static LaunchSelectors {
    static CONFIG: OnceLock<LaunchSelectors> = OnceLock::new();
    CONFIG.get_or_init(|| {
        LaunchSelectors::from_lookup(|name| std::env::var_os(name), std::env::args_os())
    })
}

/// Whether `var` is set at all, to any value.
pub(crate) fn present(var: DebugVar) -> bool {
    selectors().present(var)
}

/// `var`'s value, when it is set and Unicode.
pub(crate) fn value(var: DebugVar) -> Option<&'static str> {
    selectors().value(var)
}

/// Whether `var` is exactly `1`.
pub(crate) fn is_one(var: DebugVar) -> bool {
    selectors().is_one(var)
}

/// The capture schedule `PSIV_DEBUG_SHOT_SCHEDULE` names, read once and cached.
///
/// A schedule that cannot be read or is refused is reported once via
/// `godot_error!` and stays [`ShotSchedule::Invalid`], which captures nothing
/// and never falls back to the single-shot selectors.
pub(crate) fn shot_schedule_state() -> &'static ShotSchedule {
    static SCHEDULE: OnceLock<ShotSchedule> = OnceLock::new();
    SCHEDULE.get_or_init(|| {
        let schedule = ShotSchedule::from_selector(selectors(), |path| {
            std::fs::read_to_string(path).map_err(|error| error.to_string())
        });
        if let Some(error) = schedule.error() {
            godot_error!(
                "debug: shot schedule {}: {}",
                error.path.display(),
                error.message
            );
        }
        schedule
    })
}
