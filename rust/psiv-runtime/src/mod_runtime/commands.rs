//! Capability-gated mod commands and bounded runtime diagnostics.

use std::collections::BTreeMap;

use kit_pack::PackId;
use kit_runtime::{CommandEnvelope, CommandPolicy};
use kit_state::{ModStateFile, ModuleState, StateLimits};
use psiv_core::GameState;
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
    /// Spawns a declared cooperative `kit-script` coroutine owned by the
    /// emitting pack (`sim.script`).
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
            DeclarativeCommand::EmitSignal { signal, payload } => Self::EmitSignal {
                signal: signal.clone(),
                value: i64::from(*payload),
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

/// Pushes a bounded diagnostic message only if an identical notice is not
/// already present in `diagnostics`.
pub(super) fn push_dedup_diagnostic(diagnostics: &mut Vec<String>, message: String) {
    if diagnostics.iter().any(|existing| existing == &message) {
        return;
    }
    push_diagnostic(diagnostics, message);
}

/// Validates combined live `(flags, vars, modules)` against
/// [`StateLimits::default`] before allowing persistent mod state mutations.
pub(crate) fn validate_combined_mod_state(
    state: &psiv_core::ModState,
    modules: &BTreeMap<PackId, ModuleState>,
) -> Result<(), kit_state::StateError> {
    let file = ModStateFile {
        schema_version: kit_state::MOD_STATE_SCHEMA_VERSION,
        flags: state.flags().clone(),
        vars: state.vars().clone(),
        modules: modules.clone(),
    };
    file.validate(&StateLimits::default())
}

/// Applies queued state/world commands to `game`, validating every prospective
/// state mutation against combined [`StateLimits::default`] before mutating
/// live [`psiv_core::ModState`]. Returns any deferred script commands
/// (`EmitSignal`, `SpawnScript`) in emission order for the runtime scheduler.
pub(super) fn apply_state_and_world_commands(
    queued: Vec<CommandEnvelope<PsivModCommand>>,
    modules: &BTreeMap<PackId, ModuleState>,
    game: &mut GameState,
    diagnostics: &mut Vec<String>,
) -> Vec<(PackId, PsivModCommand)> {
    let has_state_writes = queued.iter().any(|env| {
        matches!(
            env.command,
            PsivModCommand::SetFlag { .. }
                | PsivModCommand::SetVar { .. }
                | PsivModCommand::AddVar { .. }
        )
    });
    let limits = StateLimits::default();
    let mut staged_file = has_state_writes.then(|| ModStateFile {
        schema_version: kit_state::MOD_STATE_SCHEMA_VERSION,
        flags: game.mod_state().flags().clone(),
        vars: game.mod_state().vars().clone(),
        modules: modules.clone(),
    });
    let mut script_commands = Vec::new();

    for env in queued {
        match env.command {
            PsivModCommand::SetFlag { key, value } => {
                if let Some(file) = staged_file.as_mut() {
                    let prev = file.flags.get(&key).copied();
                    if value {
                        file.flags.insert(key.clone(), true);
                    } else {
                        file.flags.remove(&key);
                    }
                    if let Err(err) = file.validate(&limits) {
                        match prev {
                            Some(v) => {
                                file.flags.insert(key.clone(), v);
                            }
                            None => {
                                file.flags.remove(&key);
                            }
                        }
                        push_diagnostic(
                            diagnostics,
                            format!("pack `{}` SetFlag `{key}` refused: {err}", env.pack),
                        );
                        continue;
                    }
                }
                if let Err(err) = game.mod_state_mut().set_flag(&key, value) {
                    push_diagnostic(
                        diagnostics,
                        format!("pack `{}` SetFlag `{key}` failed: {err}", env.pack),
                    );
                }
            }
            PsivModCommand::SetVar { key, value } => {
                if let Some(file) = staged_file.as_mut() {
                    let prev = file.vars.get(&key).copied();
                    if value == 0 {
                        file.vars.remove(&key);
                    } else {
                        file.vars.insert(key.clone(), value);
                    }
                    if let Err(err) = file.validate(&limits) {
                        match prev {
                            Some(v) => {
                                file.vars.insert(key.clone(), v);
                            }
                            None => {
                                file.vars.remove(&key);
                            }
                        }
                        push_diagnostic(
                            diagnostics,
                            format!("pack `{}` SetVar `{key}` refused: {err}", env.pack),
                        );
                        continue;
                    }
                }
                if let Err(err) = game.mod_state_mut().set_var(&key, value) {
                    push_diagnostic(
                        diagnostics,
                        format!("pack `{}` SetVar `{key}` failed: {err}", env.pack),
                    );
                }
            }
            PsivModCommand::AddVar { key, delta } => {
                if let Some(file) = staged_file.as_mut() {
                    let prev = file.vars.get(&key).copied();
                    let next = prev.unwrap_or(0).saturating_add(delta);
                    if next == 0 {
                        file.vars.remove(&key);
                    } else {
                        file.vars.insert(key.clone(), next);
                    }
                    if let Err(err) = file.validate(&limits) {
                        match prev {
                            Some(v) => {
                                file.vars.insert(key.clone(), v);
                            }
                            None => {
                                file.vars.remove(&key);
                            }
                        }
                        push_diagnostic(
                            diagnostics,
                            format!("pack `{}` AddVar `{key}` refused: {err}", env.pack),
                        );
                        continue;
                    }
                }
                if let Err(err) = game.mod_state_mut().add_var(&key, delta) {
                    push_diagnostic(
                        diagnostics,
                        format!("pack `{}` AddVar `{key}` failed: {err}", env.pack),
                    );
                }
            }
            PsivModCommand::GrantMeseta { amount } => {
                let current = i64::from(game.money());
                let next = current
                    .saturating_add(i64::from(amount))
                    .clamp(0, 9_999_999) as u32;
                game.set_money(next);
            }
            cmd @ (PsivModCommand::EmitSignal { .. } | PsivModCommand::SpawnScript { .. }) => {
                script_commands.push((env.pack, cmd));
            }
        }
    }

    script_commands
}
