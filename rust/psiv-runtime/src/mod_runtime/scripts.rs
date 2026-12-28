//! Cooperative `kit-script` coroutine lowering and authoritative per-pack host.

use std::collections::BTreeMap;
use std::sync::Arc;

use kit_runtime::{CapabilitySet, CommandBuffer};
use kit_script::{
    ExecContext, HostStep, Instr, ScriptHost, ScriptLimits, ScriptProgram, ScriptVal, YieldKind,
};
use psiv_core::ModState;
use psiv_data::mods::{CompiledScript, DeclarativeScriptStep};

use super::commands::PsivModCommand;

/// Typed host opcodes executed by PSIV's `kit-script` coroutines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PsivScriptOp {
    /// Adds a saturating delta to a `<pack_id>:<name>` mod variable.
    AddVar {
        /// Validated state key.
        key: String,
        /// Signed delta.
        delta: i64,
    },
    /// Adjusts party meseta.
    GrantMeseta {
        /// Signed amount.
        amount: i32,
    },
    /// Emits a named signal to other waiting coroutines.
    EmitSignal {
        /// Signal name.
        signal: String,
        /// Integer payload.
        value: i64,
    },
}

/// Lowers a mount-validated [`CompiledScript`] into a statically validated
/// [`kit_script::ScriptProgram`].
///
/// # Errors
///
/// Returns a formatted validation error if the lowered bytecode violates
/// [`ScriptLimits::default`].
pub(super) fn lower_compiled_script(
    script: &CompiledScript,
) -> Result<Arc<ScriptProgram<PsivScriptOp>>, String> {
    let mut code = Vec::with_capacity(script.steps.len() * 3 + 2);
    let mut exprs = Vec::new();

    for (idx, step) in script.steps.iter().enumerate() {
        match step {
            DeclarativeScriptStep::WaitFrames { frames } => {
                code.push(Instr::Yield(YieldKind::WaitFrames(*frames)));
            }
            DeclarativeScriptStep::WaitSignal { signal } => {
                code.push(Instr::Yield(YieldKind::WaitSignal(signal.clone())));
                code.push(Instr::Pop);
            }
            DeclarativeScriptStep::SetFlag { key, flag } => {
                code.push(Instr::Push(ScriptVal::Bool(*flag)));
                code.push(Instr::WriteFlag(key.clone()));
            }
            DeclarativeScriptStep::SetVar { key, value } => {
                code.push(Instr::Push(ScriptVal::Int(i64::from(*value))));
                code.push(Instr::WriteVar(key.clone()));
            }
            DeclarativeScriptStep::AddVar { key, delta } => {
                code.push(Instr::HostCall {
                    op: PsivScriptOp::AddVar {
                        key: key.clone(),
                        delta: i64::from(*delta),
                    },
                    arity: 0,
                    step_cost: 2,
                });
                code.push(Instr::Pop);
            }
            DeclarativeScriptStep::EvalSetVar { key, .. } => {
                let prog = script
                    .step_exprs
                    .get(&idx)
                    .ok_or_else(|| {
                        format!(
                            "script `{}` step #{idx}: missing compiled EvalSetVar expression",
                            script.script_id
                        )
                    })?
                    .clone();
                let expr_index = u32::try_from(exprs.len())
                    .map_err(|_| "script expression table overflow".to_owned())?;
                exprs.push(prog);
                code.push(Instr::ReadVar(key.clone()));
                code.push(Instr::EvalExpr {
                    expr_index,
                    arg_count: 1,
                });
                code.push(Instr::WriteVar(key.clone()));
            }
            DeclarativeScriptStep::GrantMeseta { amount } => {
                code.push(Instr::HostCall {
                    op: PsivScriptOp::GrantMeseta { amount: *amount },
                    arity: 0,
                    step_cost: 2,
                });
                code.push(Instr::Pop);
            }
            DeclarativeScriptStep::EmitSignal { signal, value } => {
                code.push(Instr::HostCall {
                    op: PsivScriptOp::EmitSignal {
                        signal: signal.clone(),
                        value: i64::from(*value),
                    },
                    arity: 0,
                    step_cost: 2,
                });
                code.push(Instr::Pop);
            }
        }
    }

    code.push(Instr::Push(ScriptVal::Unit));
    code.push(Instr::Return);

    let program = ScriptProgram {
        local_count: 0,
        code,
        exprs,
    };
    program.validate(&ScriptLimits::default()).map_err(|errs| {
        let joined = errs
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; ");
        format!(
            "script `{}` bytecode validation failed: {joined}",
            script.script_id
        )
    })?;
    Ok(Arc::new(program))
}

/// Authoritative [`ScriptHost`] enforcing per-pack capabilities and `<pack_id>:`
/// state-key ownership using the scheduler-supplied [`ExecContext`].
pub(super) struct PsivScriptHost<'a> {
    layer_caps: &'a [CapabilitySet],
    base_state: &'a ModState,
    staged_flags: BTreeMap<String, bool>,
    staged_vars: BTreeMap<String, i64>,
    commands: CommandBuffer<PsivModCommand>,
}

impl<'a> PsivScriptHost<'a> {
    pub(super) fn new(
        layer_caps: &'a [CapabilitySet],
        base_state: &'a ModState,
        max_commands: usize,
    ) -> Self {
        Self {
            layer_caps,
            base_state,
            staged_flags: BTreeMap::new(),
            staged_vars: BTreeMap::new(),
            commands: CommandBuffer::new(max_commands),
        }
    }

    pub(super) fn into_commands(mut self) -> Vec<kit_runtime::CommandEnvelope<PsivModCommand>> {
        self.commands.drain()
    }

    fn caps_for(&self, layer: usize) -> CapabilitySet {
        self.layer_caps.get(layer).cloned().unwrap_or_default()
    }

    fn current_var(&self, key: &str) -> i64 {
        self.staged_vars
            .get(key)
            .copied()
            .unwrap_or_else(|| self.base_state.var(key))
    }
}

impl ScriptHost<PsivScriptOp> for PsivScriptHost<'_> {
    fn exec(
        &mut self,
        ctx: &ExecContext<'_>,
        op: &PsivScriptOp,
        _args: &[ScriptVal],
    ) -> Result<HostStep, String> {
        let caps = self.caps_for(ctx.layer);
        match op {
            PsivScriptOp::AddVar { key, delta } => {
                self.commands
                    .push(
                        ctx.layer,
                        ctx.owner,
                        &caps,
                        PsivModCommand::AddVar {
                            key: key.clone(),
                            delta: *delta,
                        },
                    )
                    .map_err(|e| e.to_string())?;
                let next = self.current_var(key).saturating_add(*delta);
                self.staged_vars.insert(key.clone(), next);
                Ok(HostStep::Return(ScriptVal::Int(next)))
            }
            PsivScriptOp::GrantMeseta { amount } => {
                self.commands
                    .push(
                        ctx.layer,
                        ctx.owner,
                        &caps,
                        PsivModCommand::GrantMeseta { amount: *amount },
                    )
                    .map_err(|e| e.to_string())?;
                Ok(HostStep::Return(ScriptVal::Unit))
            }
            PsivScriptOp::EmitSignal { signal, value } => {
                self.commands
                    .push(
                        ctx.layer,
                        ctx.owner,
                        &caps,
                        PsivModCommand::EmitSignal {
                            signal: signal.clone(),
                            value: *value,
                        },
                    )
                    .map_err(|e| e.to_string())?;
                Ok(HostStep::Return(ScriptVal::Unit))
            }
        }
    }

    fn read_flag(&mut self, _ctx: &ExecContext<'_>, key: &str) -> Result<bool, String> {
        kit_state::validate_state_key(key).map_err(|e| e.to_string())?;
        Ok(self
            .staged_flags
            .get(key)
            .copied()
            .unwrap_or_else(|| self.base_state.flag(key)))
    }

    fn write_flag(&mut self, ctx: &ExecContext<'_>, key: &str, value: bool) -> Result<(), String> {
        let caps = self.caps_for(ctx.layer);
        self.commands
            .push(
                ctx.layer,
                ctx.owner,
                &caps,
                PsivModCommand::SetFlag {
                    key: key.to_owned(),
                    value,
                },
            )
            .map_err(|e| e.to_string())?;
        self.staged_flags.insert(key.to_owned(), value);
        Ok(())
    }

    fn read_var(&mut self, _ctx: &ExecContext<'_>, key: &str) -> Result<i64, String> {
        kit_state::validate_state_key(key).map_err(|e| e.to_string())?;
        Ok(self.current_var(key))
    }

    fn write_var(&mut self, ctx: &ExecContext<'_>, key: &str, value: i64) -> Result<(), String> {
        let caps = self.caps_for(ctx.layer);
        self.commands
            .push(
                ctx.layer,
                ctx.owner,
                &caps,
                PsivModCommand::SetVar {
                    key: key.to_owned(),
                    value,
                },
            )
            .map_err(|e| e.to_string())?;
        self.staged_vars.insert(key.to_owned(), value);
        Ok(())
    }
}
