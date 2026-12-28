//! Capability-gated mod commands and bounded runtime diagnostics.

use kit_runtime::CommandPolicy;
use psiv_data::mods::{CAP_SIM_SCRIPT, CAP_SIM_STATE, CAP_SIM_WORLD, DeclarativeCommand};

/// Maximum number of runtime mod diagnostics retained per session reset.
pub const MAX_MOD_DIAGNOSTICS: usize = 64;

/// Maximum commands queued per simulation tick / command flush.
pub const MAX_PENDING_COMMANDS: usize = 512;

/// Typed command emitted by hooks or scripts and committed atomically by
/// [`crate::Runtime`] at well-defined simulation boundaries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PsivModCommand {
    /// Sets or clears a `<pack_id>:<name>` mod flag (`sim.state`, own namespace).
    SetFlag {
        /// Validated namespaced flag key.
        key: String,
        /// Target flag value.
        value: bool,
    },
    /// Sets a `<pack_id>:<name>` mod variable (`sim.state`, own namespace).
    SetVar {
        /// Validated namespaced variable key.
        key: String,
        /// Target signed 64-bit value.
        value: i64,
    },
    /// Adds a saturating delta to a `<pack_id>:<name>` mod variable (`sim.state`).
    AddVar {
        /// Validated namespaced variable key.
        key: String,
        /// Signed delta.
        delta: i64,
    },
    /// Adjusts party meseta (`sim.world`).
    GrantMeseta {
        /// Signed meseta adjustment (clamped to `0..=9_999_999` on commit).
        amount: i32,
    },
    /// Emits a named signal to waiting `kit-script` coroutines (`sim.script`).
    EmitSignal {
        /// Signal name.
        signal: String,
        /// Integer payload delivered to waiting coroutines.
        value: i64,
    },
    /// Spawns a declared cooperative `kit-script` coroutine by id (`sim.script`).
    SpawnScript {
        /// Script id defined in `rules/*.json`.
        script: String,
    },
}

impl PsivModCommand {
    /// Lowers a validated [`DeclarativeCommand`] from `rules/*.json`.
    #[must_use]
    pub fn from_declarative(cmd: &DeclarativeCommand) -> Self {
        match cmd {
            DeclarativeCommand::SetFlag { key, flag } => Self::SetFlag {
                key: key.clone(),
                value: *flag,
            },
            DeclarativeCommand::SetVar { key, value } => Self::SetVar {
                key: key.clone(),
                value: i64::from(*value),
            },
            DeclarativeCommand::AddVar { key, delta } => Self::AddVar {
                key: key.clone(),
                delta: i64::from(*delta),
            },
            DeclarativeCommand::GrantMeseta { amount } => Self::GrantMeseta { amount: *amount },
            DeclarativeCommand::EmitSignal { signal, value } => Self::EmitSignal {
                signal: signal.clone(),
                value: i64::from(*value),
            },
            DeclarativeCommand::SpawnScript { script } => Self::SpawnScript {
                script: script.clone(),
            },
        }
    }
}

impl CommandPolicy for PsivModCommand {
    fn required_capability(&self) -> Option<&str> {
        match self {
            Self::SetFlag { .. } | Self::SetVar { .. } | Self::AddVar { .. } => Some(CAP_SIM_STATE),
            Self::GrantMeseta { .. } => Some(CAP_SIM_WORLD),
            Self::EmitSignal { .. } | Self::SpawnScript { .. } => Some(CAP_SIM_SCRIPT),
        }
    }

    fn state_key(&self) -> Option<&str> {
        match self {
            Self::SetFlag { key, .. } | Self::SetVar { key, .. } | Self::AddVar { key, .. } => {
                Some(key.as_str())
            }
            Self::GrantMeseta { .. } | Self::EmitSignal { .. } | Self::SpawnScript { .. } => None,
        }
    }
}

/// Pushes a bounded diagnostic message without allowing unbounded growth.
pub(super) fn push_diagnostic(diagnostics: &mut Vec<String>, message: String) {
    if diagnostics.len() >= MAX_MOD_DIAGNOSTICS {
        diagnostics.remove(0);
    }
    diagnostics.push(message);
}
