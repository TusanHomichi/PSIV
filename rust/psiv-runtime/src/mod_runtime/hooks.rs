//! 5-phase hook dispatch and sealed [`HookContext`].
//!
//! [`HookContext`] intentionally keeps the underlying command buffer, dispatch
//! scope, phase, layer, and pack identity private so neither declarative rules
//! nor programmatic Rust callbacks can spoof ownership, bypass capability or
//! namespace checks, or mutate state during [`HookPhase::Observe`].

use std::fmt;
use std::sync::Arc;

use kit_expr::{EvalBudget, Val, eval};
use kit_pack::PackId;
use kit_runtime::{
    CapabilitySet, CommandBuffer, CommandEnvelope, CommandError, DispatchScope, DispatchTracker,
    HookId, HookPhase, HookRegistry, RuntimeBudget,
};
use psiv_data::mods::{CompiledHook, HookPhaseWire};

use super::commands::{MAX_PENDING_COMMANDS, PsivModCommand, push_diagnostic};

/// Converts wire phase representation to [`kit_runtime::HookPhase`].
#[must_use]
pub const fn phase_from_wire(wire: HookPhaseWire) -> HookPhase {
    match wire {
        HookPhaseWire::Observe => HookPhase::Observe,
        HookPhaseWire::Before => HookPhase::Before,
        HookPhaseWire::Replace => HookPhase::Replace,
        HookPhaseWire::After => HookPhase::After,
        HookPhaseWire::Register => HookPhase::Register,
    }
}

/// Typed event payload passed to registered hook handlers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookPayload {
    /// Fired when a battle begins (`battle.start`).
    BattleStart {
        /// Formation or event battle identifier.
        formation_id: u16,
        /// Number of enemies seated.
        enemy_count: usize,
        /// Number of party members seated.
        party_count: usize,
        /// Whether this is an event/boss battle.
        is_boss: bool,
    },
    /// Fired around physical damage calculation (`battle.damage`).
    BattleDamage {
        /// Attacker attack stat.
        attack: u16,
        /// Target defence stat.
        defence: u16,
        /// Target element factor.
        element_factor: u16,
        /// Weapon/ability bonus word.
        bonus: u16,
        /// Sum of retail damage RNG draws.
        roll_sum: u16,
        /// Untouched retail damage word.
        default_damage: i16,
    },
    /// Fired on battle victory reward settlement (`battle.victory`).
    BattleVictory {
        /// Total experience pool.
        total_exp: u16,
        /// Number of living recipients.
        living_count: u16,
        /// Base meseta pool.
        base_meseta: u16,
        /// Whether the battle used a vehicle.
        is_vehicle: bool,
    },
    /// Fired after entering a field map (`field.map_enter`).
    FieldMapEnter {
        /// Loaded map identifier.
        map_id: u16,
        /// Spawn index (`0` for warps/loads without a named spawn).
        spawn_index: u16,
    },
    /// Fired once per simulation tick in field mode (`field.tick`).
    FieldTick {
        /// Active map identifier.
        map_id: u16,
        /// Wrapped frame counter (`Main_Frame_Count`).
        tick_count: u16,
        /// Current party meseta.
        meseta: u32,
    },
}

impl HookPayload {
    /// Returns the hook point identifier for this payload.
    #[must_use]
    pub const fn hook_name(&self) -> &'static str {
        match self {
            Self::BattleStart { .. } => psiv_data::mods::HOOK_BATTLE_START,
            Self::BattleDamage { .. } => psiv_data::mods::HOOK_BATTLE_DAMAGE,
            Self::BattleVictory { .. } => psiv_data::mods::HOOK_BATTLE_VICTORY,
            Self::FieldMapEnter { .. } => psiv_data::mods::HOOK_FIELD_MAP_ENTER,
            Self::FieldTick { .. } => psiv_data::mods::HOOK_FIELD_TICK,
        }
    }

    /// Whether `override_value` is supported on this hook point.
    #[must_use]
    pub const fn supports_override(&self) -> bool {
        matches!(self, Self::BattleDamage { .. })
    }

    /// Encodes payload fields as positional [`kit_expr::Val`] arguments matching
    /// [`psiv_data::mods::hook_signature`].
    #[must_use]
    pub fn to_expr_vals(&self) -> Vec<Val> {
        match *self {
            Self::BattleStart {
                formation_id,
                enemy_count,
                party_count,
                is_boss,
            } => vec![
                Val::Int(i64::from(formation_id)),
                Val::Int(i64::try_from(enemy_count).unwrap_or(i64::MAX)),
                Val::Int(i64::try_from(party_count).unwrap_or(i64::MAX)),
                Val::Bool(is_boss),
            ],
            Self::BattleDamage {
                attack,
                defence,
                element_factor,
                bonus,
                roll_sum,
                default_damage,
            } => vec![
                Val::Int(i64::from(attack)),
                Val::Int(i64::from(defence)),
                Val::Int(i64::from(element_factor)),
                Val::Int(i64::from(bonus)),
                Val::Int(i64::from(roll_sum)),
                Val::Int(i64::from(default_damage)),
            ],
            Self::BattleVictory {
                total_exp,
                living_count,
                base_meseta,
                is_vehicle,
            } => vec![
                Val::Int(i64::from(total_exp)),
                Val::Int(i64::from(living_count)),
                Val::Int(i64::from(base_meseta)),
                Val::Bool(is_vehicle),
            ],
            Self::FieldMapEnter {
                map_id,
                spawn_index,
            } => vec![
                Val::Int(i64::from(map_id)),
                Val::Int(i64::from(spawn_index)),
            ],
            Self::FieldTick {
                map_id,
                tick_count,
                meseta,
            } => vec![
                Val::Int(i64::from(map_id)),
                Val::Int(i64::from(tick_count)),
                Val::Int(i64::from(meseta)),
            ],
        }
    }
}

/// Failure attempting a restricted operation through [`HookContext`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookContextError {
    /// Handlers in [`HookPhase::Observe`] are strictly read-only.
    ObserveReadOnly,
    /// Only [`HookPhase::Before`] handlers may cancel default actions.
    CancelOnlyInBefore,
    /// `override_value` is only supported in `Before` or `Replace` on
    /// overrideable hooks (`battle.damage`).
    OverrideNotPermitted,
    /// Command emission failed capability, namespace, or budget checks.
    Command(CommandError),
}

impl fmt::Display for HookContextError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ObserveReadOnly => {
                f.write_str("observe phase hooks are read-only and cannot emit commands")
            }
            Self::CancelOnlyInBefore => {
                f.write_str("only `before` phase hooks may cancel the default action")
            }
            Self::OverrideNotPermitted => f.write_str(
                "`override_value` is only allowed in `before` or `replace` on overrideable hooks",
            ),
            Self::Command(err) => err.fmt(f),
        }
    }
}

impl std::error::Error for HookContextError {}

/// Sealed hook execution context preventing identity spoofing and enforcing
/// phase/capability/namespace invariants on every handler invocation.
pub struct HookContext<'a, 's> {
    phase: HookPhase,
    layer: usize,
    pack: &'a PackId,
    granted: &'a CapabilitySet,
    scope: &'a mut DispatchScope<'s>,
    staging: &'a mut CommandBuffer<PsivModCommand>,
    cancelled: &'a mut bool,
    override_value: &'a mut Option<i64>,
    can_override: bool,
}

impl<'a, 's> HookContext<'a, 's> {
    /// Active execution phase for this handler.
    #[must_use]
    pub const fn phase(&self) -> HookPhase {
        self.phase
    }

    /// Authoritative pack id owning this handler.
    #[must_use]
    pub fn pack(&self) -> &PackId {
        self.pack
    }

    /// Whether an earlier `Before` handler already cancelled the default action.
    #[must_use]
    pub const fn is_cancelled(&self) -> bool {
        *self.cancelled
    }

    /// Current override value set by an earlier `Before` or `Replace` handler.
    #[must_use]
    pub const fn override_value(&self) -> Option<i64> {
        *self.override_value
    }

    /// Queues a capability-gated command under the handler's authoritative
    /// `(layer, pack, granted)` identity.
    ///
    /// # Errors
    ///
    /// Returns [`HookContextError::ObserveReadOnly`] in [`HookPhase::Observe`],
    /// or [`HookContextError::Command`] on capability, namespace, or budget
    /// failure.
    pub fn emit(&mut self, command: PsivModCommand) -> Result<(), HookContextError> {
        if self.phase == HookPhase::Observe {
            return Err(HookContextError::ObserveReadOnly);
        }
        self.scope
            .push_command(self.staging, self.layer, self.pack, self.granted, command)
            .map_err(HookContextError::Command)
    }

    /// Cancels the default action (`Before` phase only).
    ///
    /// # Errors
    ///
    /// Returns [`HookContextError::CancelOnlyInBefore`] outside `Before`.
    pub fn cancel(&mut self) -> Result<(), HookContextError> {
        if self.phase != HookPhase::Before {
            return Err(HookContextError::CancelOnlyInBefore);
        }
        *self.cancelled = true;
        Ok(())
    }

    /// Sets the integer override result (`Before` or `Replace` phase on
    /// overrideable hooks).
    ///
    /// # Errors
    ///
    /// Returns [`HookContextError::OverrideNotPermitted`] otherwise.
    pub fn set_override_value(&mut self, value: i64) -> Result<(), HookContextError> {
        if !self.can_override || !matches!(self.phase, HookPhase::Before | HookPhase::Replace) {
            return Err(HookContextError::OverrideNotPermitted);
        }
        *self.override_value = Some(value);
        Ok(())
    }
}

/// Programmatic Rust hook callback type.
pub type HookCallback =
    Arc<dyn Fn(&HookPayload, &mut HookContext<'_, '_>) -> Result<(), String> + Send + Sync>;

/// Hook handler stored in [`kit_runtime::HookRegistry`].
#[derive(Clone)]
pub enum PsivHookHandler {
    /// Compiled declarative hook from `rules/*.json`.
    Declarative(Box<CompiledHook>),
    /// Programmatic Rust callback registered on the runtime builder.
    Callback(HookCallback),
}

impl fmt::Debug for PsivHookHandler {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Declarative(h) => f.debug_tuple("Declarative").field(&h.handler_id).finish(),
            Self::Callback(_) => f.write_str("Callback(..)"),
        }
    }
}

/// Outcome of dispatching an event across its hook phases.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HookOutcome {
    /// Whether a `Before` handler cancelled the default action.
    pub cancelled: bool,
    /// Optional integer override produced by `Before` or `Replace`.
    pub override_value: Option<i64>,
    /// Whether a winning `Replace` handler ran.
    pub replaced: bool,
}

/// Runs `Before`, `Replace`, `After`, and `Observe` phases for `payload` with
/// per-handler atomic rollback on error.
#[expect(
    clippy::too_many_arguments,
    reason = "internal hook dispatch keeps split borrows over runtime fields"
)]
pub(super) fn dispatch_event(
    hooks: &HookRegistry<PsivHookHandler>,
    layer_caps: &[CapabilitySet],
    tracker: &mut DispatchTracker,
    budget: RuntimeBudget,
    pending_commands: &mut Vec<CommandEnvelope<PsivModCommand>>,
    diagnostics: &mut Vec<String>,
    payload: &HookPayload,
    run_after: bool,
) -> HookOutcome {
    let Ok(hook_id) = HookId::new(payload.hook_name()) else {
        return HookOutcome::default();
    };
    let has_any = !hooks.handlers(&hook_id, HookPhase::Before).is_empty()
        || hooks.replace_for(&hook_id).is_some()
        || (run_after && !hooks.handlers(&hook_id, HookPhase::After).is_empty())
        || !hooks.handlers(&hook_id, HookPhase::Observe).is_empty();
    if !has_any {
        return HookOutcome::default();
    }

    let expr_vals = payload.to_expr_vals();
    let mut outcome = HookOutcome::default();

    let entered = tracker.enter(budget, |scope| {
        run_phase(
            hooks,
            &hook_id,
            HookPhase::Before,
            layer_caps,
            scope,
            pending_commands,
            diagnostics,
            payload,
            &expr_vals,
            &mut outcome.cancelled,
            &mut outcome.override_value,
        );

        if !outcome.cancelled {
            if hooks.replace_for(&hook_id).is_some() {
                let ran = run_phase(
                    hooks,
                    &hook_id,
                    HookPhase::Replace,
                    layer_caps,
                    scope,
                    pending_commands,
                    diagnostics,
                    payload,
                    &expr_vals,
                    &mut outcome.cancelled,
                    &mut outcome.override_value,
                );
                outcome.replaced = ran;
            }
            if run_after {
                run_phase(
                    hooks,
                    &hook_id,
                    HookPhase::After,
                    layer_caps,
                    scope,
                    pending_commands,
                    diagnostics,
                    payload,
                    &expr_vals,
                    &mut outcome.cancelled,
                    &mut outcome.override_value,
                );
            }
        }

        run_phase(
            hooks,
            &hook_id,
            HookPhase::Observe,
            layer_caps,
            scope,
            pending_commands,
            diagnostics,
            payload,
            &expr_vals,
            &mut outcome.cancelled,
            &mut outcome.override_value,
        );
    });

    if let Err(err) = entered {
        push_diagnostic(
            diagnostics,
            format!("hook dispatch `{}` refused: {err}", payload.hook_name()),
        );
    }

    outcome
}

/// Runs `Register` phase hooks across all registered hook points on session reset.
pub(super) fn dispatch_register_phase(
    hooks: &HookRegistry<PsivHookHandler>,
    layer_caps: &[CapabilitySet],
    tracker: &mut DispatchTracker,
    budget: RuntimeBudget,
    pending_commands: &mut Vec<CommandEnvelope<PsivModCommand>>,
    diagnostics: &mut Vec<String>,
) {
    let dummy_payload = HookPayload::FieldTick {
        map_id: 0,
        tick_count: 0,
        meseta: 0,
    };
    let expr_vals = dummy_payload.to_expr_vals();
    let hook_ids: Vec<HookId> = hooks.hook_ids().cloned().collect();
    for hook_id in hook_ids {
        if hooks.handlers(&hook_id, HookPhase::Register).is_empty() {
            continue;
        }
        let mut cancelled = false;
        let mut override_value = None;
        let res = tracker.enter(budget, |scope| {
            run_phase(
                hooks,
                &hook_id,
                HookPhase::Register,
                layer_caps,
                scope,
                pending_commands,
                diagnostics,
                &dummy_payload,
                &expr_vals,
                &mut cancelled,
                &mut override_value,
            );
        });
        if let Err(err) = res {
            push_diagnostic(
                diagnostics,
                format!("register hook `{hook_id}` refused: {err}"),
            );
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal phase runner keeps split borrows over runtime fields"
)]
fn run_phase(
    hooks: &HookRegistry<PsivHookHandler>,
    hook_id: &HookId,
    phase: HookPhase,
    layer_caps: &[CapabilitySet],
    scope: &mut DispatchScope<'_>,
    pending_commands: &mut Vec<CommandEnvelope<PsivModCommand>>,
    diagnostics: &mut Vec<String>,
    payload: &HookPayload,
    expr_vals: &[Val],
    cancelled: &mut bool,
    override_value: &mut Option<i64>,
) -> bool {
    let mut ran_any = false;
    let empty_caps = CapabilitySet::new();
    for reg in hooks.handlers(hook_id, phase) {
        if let Err(err) = scope.record_hook() {
            push_diagnostic(
                diagnostics,
                format!("hook `{hook_id}` ({phase}) budget exceeded: {err}"),
            );
            break;
        }
        let granted = layer_caps.get(reg.meta.layer).unwrap_or(&empty_caps);
        let remaining = MAX_PENDING_COMMANDS.saturating_sub(pending_commands.len());
        let mut staging = CommandBuffer::new(remaining);
        let prev_cancelled = *cancelled;
        let prev_override = *override_value;

        let mut ctx = HookContext {
            phase,
            layer: reg.meta.layer,
            pack: &reg.meta.pack,
            granted,
            scope,
            staging: &mut staging,
            cancelled,
            override_value,
            can_override: payload.supports_override(),
        };

        let result = match &reg.handler {
            PsivHookHandler::Declarative(compiled) => {
                run_declarative_hook(compiled, expr_vals, &mut ctx)
            }
            PsivHookHandler::Callback(cb) => cb(payload, &mut ctx).map(|()| true),
        };

        match result {
            Ok(fired) => {
                if fired {
                    ran_any = true;
                    pending_commands.extend(staging.drain());
                }
            }
            Err(err) => {
                // Atomic per-handler rollback: discard staged commands and
                // restore pre-handler cancellation/override state.
                staging.clear();
                *cancelled = prev_cancelled;
                *override_value = prev_override;
                push_diagnostic(
                    diagnostics,
                    format!(
                        "hook `{}` ({phase}, pack `{}` handler `{}`): {err}",
                        hook_id, reg.meta.pack, reg.meta.handler_id
                    ),
                );
            }
        }
    }
    ran_any
}

fn run_declarative_hook(
    compiled: &CompiledHook,
    expr_vals: &[Val],
    ctx: &mut HookContext<'_, '_>,
) -> Result<bool, String> {
    let eval_budget = EvalBudget::default();
    if let Some(when) = &compiled.when {
        let matched = eval(when, expr_vals, eval_budget)
            .map_err(|e| format!("`when` eval failed: {e}"))?
            .as_bool()
            .ok_or_else(|| "`when` did not return bool".to_owned())?;
        if !matched {
            return Ok(false);
        }
    }
    if compiled.cancel {
        ctx.cancel().map_err(|e| e.to_string())?;
    }
    if let Some(expr) = &compiled.override_value {
        let val = eval(expr, expr_vals, eval_budget)
            .map_err(|e| format!("`override_value` eval failed: {e}"))?
            .as_int()
            .ok_or_else(|| "`override_value` did not return int".to_owned())?;
        ctx.set_override_value(val).map_err(|e| e.to_string())?;
    }
    for cmd in &compiled.commands {
        ctx.emit(PsivModCommand::from_declarative(cmd))
            .map_err(|e| e.to_string())?;
    }
    Ok(true)
}
