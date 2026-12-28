//! Cooperative `kit-script` coroutine lowering and authoritative per-pack host
//! with per-coroutine command staging/rollback and namespace-isolated reads.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use kit_runtime::{CapabilitySet, CommandBuffer, CommandEnvelope};
use kit_script::{
    CoroutineId, ExecContext, HostStep, Instr, ScriptHost, ScriptLimits, ScriptProgram, ScriptVal,
    YieldKind,
};
use kit_state::StateKey;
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
            DeclarativeScriptStep::EmitSignal { signal, payload } => {
                code.push(Instr::HostCall {
                    op: PsivScriptOp::EmitSignal {
                        signal: signal.clone(),
                        value: i64::from(*payload),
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

/// Authoritative [`ScriptHost`] enforcing per-pack capabilities, `<pack_id>:`
/// state-key read/write ownership using the scheduler-supplied [`ExecContext`],
/// and per-coroutine command staging so faulted coroutines roll back cleanly
/// without affecting healthy siblings.
pub(super) struct PsivScriptHost<'a> {
    layer_caps: &'a [CapabilitySet],
    base_state: &'a ModState,
    max_commands: usize,
    total_staged: usize,
    /// Per-coroutine read-through overlay so a coroutine sees its own staged
    /// writes on the same tick without leaking staged writes to faulted or
    /// unrelated siblings.
    staged_flags: BTreeMap<CoroutineId, BTreeMap<String, bool>>,
    staged_vars: BTreeMap<CoroutineId, BTreeMap<String, i64>>,
    /// Emission-ordered `(coroutine, envelope)` log; entries from faulted
    /// coroutines are discarded before commit.
    staged_commands: Vec<(CoroutineId, CommandEnvelope<PsivModCommand>)>,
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
            max_commands,
            total_staged: 0,
            staged_flags: BTreeMap::new(),
            staged_vars: BTreeMap::new(),
            staged_commands: Vec::new(),
        }
    }

    /// Returns all staged commands from non-faulted coroutines in exact
    /// emission order, discarding any commands emitted by faulted coroutines.
    pub(super) fn into_committed_commands(
        self,
        faulted: &BTreeSet<CoroutineId>,
    ) -> Vec<CommandEnvelope<PsivModCommand>> {
        self.staged_commands
            .into_iter()
            .filter_map(|(coro, env)| (!faulted.contains(&coro)).then_some(env))
            .collect()
    }

    fn caps_for(&self, layer: usize) -> CapabilitySet {
        self.layer_caps.get(layer).cloned().unwrap_or_default()
    }

    fn check_read_namespace(ctx: &ExecContext<'_>, key: &str) -> Result<(), String> {
        let parsed = StateKey::parse(key).map_err(|e| e.to_string())?;
        if parsed.pack_id() != ctx.owner.as_str() {
            return Err(format!(
                "pack `{}` cannot read foreign state key `{key}` owned by `{}`",
                ctx.owner,
                parsed.pack_id()
            ));
        }
        Ok(())
    }

    fn push_for_coro(
        &mut self,
        ctx: &ExecContext<'_>,
        command: PsivModCommand,
    ) -> Result<(), String> {
        let remaining = self.max_commands.saturating_sub(self.total_staged);
        let mut check = CommandBuffer::new(remaining);
        let caps = self.caps_for(ctx.layer);
        check
            .push(ctx.layer, ctx.owner, &caps, command)
            .map_err(|e| e.to_string())?;
        for env in check.drain() {
            self.total_staged += 1;
            self.staged_commands.push((ctx.coroutine, env));
        }
        Ok(())
    }

    fn current_var(&self, coro: CoroutineId, key: &str) -> i64 {
        self.staged_vars
            .get(&coro)
            .and_then(|m| m.get(key).copied())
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
        match op {
            PsivScriptOp::AddVar { key, delta } => {
                self.push_for_coro(
                    ctx,
                    PsivModCommand::AddVar {
                        key: key.clone(),
                        delta: *delta,
                    },
                )?;
                let next = self.current_var(ctx.coroutine, key).saturating_add(*delta);
                self.staged_vars
                    .entry(ctx.coroutine)
                    .or_default()
                    .insert(key.clone(), next);
                Ok(HostStep::Return(ScriptVal::Int(next)))
            }
            PsivScriptOp::GrantMeseta { amount } => {
                self.push_for_coro(ctx, PsivModCommand::GrantMeseta { amount: *amount })?;
                Ok(HostStep::Return(ScriptVal::Unit))
            }
            PsivScriptOp::EmitSignal { signal, value } => {
                self.push_for_coro(
                    ctx,
                    PsivModCommand::EmitSignal {
                        signal: signal.clone(),
                        value: *value,
                    },
                )?;
                Ok(HostStep::Return(ScriptVal::Unit))
            }
        }
    }

    fn read_flag(&mut self, ctx: &ExecContext<'_>, key: &str) -> Result<bool, String> {
        Self::check_read_namespace(ctx, key)?;
        Ok(self
            .staged_flags
            .get(&ctx.coroutine)
            .and_then(|m| m.get(key).copied())
            .unwrap_or_else(|| self.base_state.flag(key)))
    }

    fn write_flag(&mut self, ctx: &ExecContext<'_>, key: &str, value: bool) -> Result<(), String> {
        self.push_for_coro(
            ctx,
            PsivModCommand::SetFlag {
                key: key.to_owned(),
                value,
            },
        )?;
        self.staged_flags
            .entry(ctx.coroutine)
            .or_default()
            .insert(key.to_owned(), value);
        Ok(())
    }

    fn read_var(&mut self, ctx: &ExecContext<'_>, key: &str) -> Result<i64, String> {
        Self::check_read_namespace(ctx, key)?;
        Ok(self.current_var(ctx.coroutine, key))
    }

    fn write_var(&mut self, ctx: &ExecContext<'_>, key: &str, value: i64) -> Result<(), String> {
        self.push_for_coro(
            ctx,
            PsivModCommand::SetVar {
                key: key.to_owned(),
                value,
            },
        )?;
        self.staged_vars
            .entry(ctx.coroutine)
            .or_default()
            .insert(key.to_owned(), value);
        Ok(())
    }
}
