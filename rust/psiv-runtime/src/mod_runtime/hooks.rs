//! 5-phase hook dispatch and sealed [`HookContext`].
//!
//! [`HookContext`] keeps the underlying command buffer, dispatch scope, phase,
//! layer, and pack identity private so neither declarative rules nor
//! programmatic Rust callbacks can spoof ownership, bypass capability or
//! namespace checks, or mutate state during [`HookPhase::Observe`].
//!
//! Event dispatch splits cleanly around the host's default action, sharing
//! one [`RuntimeBudget`] across pre- and post-action phases:
//! 1. [`dispatch_pre_action`]: `Before` -> (if not cancelled, on `battle.damage`
//!    only) `Replace`.
//! 2. Host executes the default action / provider / formula ONLY when neither
//!    cancelled nor replaced nor replace-faulted.
//! 3. [`dispatch_post_action`]: (if not cancelled) `After` with the completed
//!    result -> `Observe` (strictly read-only).
//!
//! `HookPhase::Replace` is supported strictly on `battle.damage`; lifecycle
//! hook points (`field.tick`, `field.map_enter`, `battle.start`,
//! `battle.victory`) support `Register`, `Before` (cancellation), `After`,
//! and `Observe`.

use std::fmt;
use std::sync::Arc;

use kit_expr::{EvalBudget, Val, eval};
use kit_pack::PackId;
use kit_runtime::{
    CapabilitySet, CommandBuffer, CommandEnvelope, CommandError, DispatchScope, DispatchTracker,
    HookId, HookPhase, HookRegistry, PackOrderGraph, ProviderRegistry, RuntimeBudget,
};
use psiv_data::mods::{
    CAP_SIM_BATTLE, CompiledHook, CompiledRules, HOOK_BATTLE_DAMAGE, HookPhaseWire,
};

use super::PsivProvider;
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
    /// Startup / session-reset `Register` phase (0-argument signature).
    Register,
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
    ///
    /// In `Before`/`Replace`, `default_damage` holds the untouched retail damage
    /// word; in `After`/`Observe`, `default_damage` holds the final resolved
    /// damage word produced by the default action, provider, or formula.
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
        /// Retail damage word (pre-action) or resolved damage word (post-action).
        default_damage: i16,
    },
    /// Fired on battle victory reward settlement (`battle.victory`).
    BattleVictory {
        /// Total experience pool.
        total_exp: u16,
        /// Number of living recipients.
        living_count: u16,
        /// Unmodified base meseta pool (identical in `Before`, `After`, and `Observe`).
        base_meseta: u16,
        /// Settled meseta payout (`base_meseta` in `Before`; final payout in `After`/`Observe`).
        resolved_meseta: u16,
        /// Whether the battle used a vehicle.
        is_vehicle: bool,
    },
    /// Fired after entering a field map (`field.map_enter`).
    FieldMapEnter {
        /// Loaded map identifier.
        map_id: u16,
        /// Selected entry spawn index (`0` for warps/loads without a named spawn).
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
            Self::Register => "register",
            Self::BattleStart { .. } => psiv_data::mods::HOOK_BATTLE_START,
            Self::BattleDamage { .. } => psiv_data::mods::HOOK_BATTLE_DAMAGE,
            Self::BattleVictory { .. } => psiv_data::mods::HOOK_BATTLE_VICTORY,
            Self::FieldMapEnter { .. } => psiv_data::mods::HOOK_FIELD_MAP_ENTER,
            Self::FieldTick { .. } => psiv_data::mods::HOOK_FIELD_TICK,
        }
    }

    /// Whether this hook point belongs to the `battle.*` domain.
    #[must_use]
    pub const fn is_battle_hook(&self) -> bool {
        matches!(
            self,
            Self::BattleStart { .. } | Self::BattleDamage { .. } | Self::BattleVictory { .. }
        )
    }

    /// Whether `override_value` is supported on this hook point.
    #[must_use]
    pub const fn supports_override(&self) -> bool {
        matches!(self, Self::BattleDamage { .. })
    }

    /// Encodes payload fields as positional [`kit_expr::Val`] arguments matching
    /// [`psiv_data::mods::hook_signature`] (or 0 arguments for [`Self::Register`]).
    #[must_use]
    pub fn to_expr_vals(&self) -> Vec<Val> {
        match *self {
            Self::Register => Vec::new(),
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
                resolved_meseta,
                is_vehicle,
            } => vec![
                Val::Int(i64::from(total_exp)),
                Val::Int(i64::from(living_count)),
                Val::Int(i64::from(base_meseta)),
                Val::Int(i64::from(resolved_meseta)),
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
    /// Cancellation is not permitted on this invocation (e.g. initial runtime boot).
    CancelNotAllowed,
    /// `override_value` is only supported in `Before` or `Replace` on
    /// overrideable hooks (`battle.damage`).
    OverrideNotPermitted,
    /// Pack lacked a required host capability (such as `sim.battle`).
    MissingCapability(&'static str),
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
            Self::CancelNotAllowed => {
                f.write_str("cancellation is not permitted on this hook invocation")
            }
            Self::OverrideNotPermitted => f.write_str(
                "`override_value` is only allowed in `before` or `replace` on overrideable hooks",
            ),
            Self::MissingCapability(cap) => {
                write!(f, "hook operation requires capability `{cap}`")
            }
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
    can_cancel: bool,
    can_override: bool,
    is_battle_hook: bool,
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

    /// Cancels the default action (`Before` phase only; requires `sim.battle`
    /// on `battle.*` hooks).
    ///
    /// # Errors
    ///
    /// Returns [`HookContextError::CancelOnlyInBefore`] outside `Before`, or
    /// [`HookContextError::MissingCapability`] if a battle hook lacks
    /// `sim.battle`.
    pub fn cancel(&mut self) -> Result<(), HookContextError> {
        if self.phase != HookPhase::Before {
            return Err(HookContextError::CancelOnlyInBefore);
        }
        if !self.can_cancel {
            return Err(HookContextError::CancelNotAllowed);
        }
        if self.is_battle_hook && !self.granted.contains(CAP_SIM_BATTLE) {
            return Err(HookContextError::MissingCapability(CAP_SIM_BATTLE));
        }
        *self.cancelled = true;
        Ok(())
    }

    /// Sets the integer override result (`Before` or `Replace` phase on
    /// overrideable hooks; requires `sim.battle` on `battle.*` hooks).
    ///
    /// # Errors
    ///
    /// Returns [`HookContextError::OverrideNotPermitted`] or
    /// [`HookContextError::MissingCapability`].
    pub fn set_override_value(&mut self, value: i64) -> Result<(), HookContextError> {
        if !self.can_override || !matches!(self.phase, HookPhase::Before | HookPhase::Replace) {
            return Err(HookContextError::OverrideNotPermitted);
        }
        if self.is_battle_hook && !self.granted.contains(CAP_SIM_BATTLE) {
            return Err(HookContextError::MissingCapability(CAP_SIM_BATTLE));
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

/// Outcome of dispatching the pre-action (`Before` + `Replace`) phases.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HookOutcome {
    /// Whether a `Before` handler cancelled the default action.
    pub cancelled: bool,
    /// Optional integer override produced by `Before` or `Replace`.
    pub override_value: Option<i64>,
    /// Whether a winning `Replace` handler matched and executed cleanly.
    pub replaced: bool,
    /// Whether a winning `Replace` handler errored/faulted or hit the event
    /// budget during evaluation (caller must fall back to untouched retail
    /// rather than another mod's provider or formula).
    pub replace_faulted: bool,
    /// Remaining per-event budget to pass into [`dispatch_post_action`] so
    /// pre- and post-action phases share one handler and command budget.
    pub remaining_budget: RuntimeBudget,
}

#[derive(Debug, Clone, Copy, Default)]
struct PhaseRunReport {
    ran_any: bool,
    faulted_any: bool,
}

/// Runs `Before` and (if not cancelled) `Replace` phases for `payload`,
/// returning the remaining per-event [`RuntimeBudget`] for [`dispatch_post_action`].
#[expect(
    clippy::too_many_arguments,
    reason = "internal hook dispatch keeps split borrows over runtime fields"
)]
pub(super) fn dispatch_pre_action(
    hooks: &HookRegistry<PsivHookHandler>,
    layer_caps: &[CapabilitySet],
    tracker: &mut DispatchTracker,
    budget: RuntimeBudget,
    pending_commands: &mut Vec<CommandEnvelope<PsivModCommand>>,
    diagnostics: &mut Vec<String>,
    payload: &HookPayload,
    allow_cancel: bool,
) -> HookOutcome {
    let mut outcome = HookOutcome {
        remaining_budget: budget,
        ..HookOutcome::default()
    };
    let Ok(hook_id) = HookId::new(payload.hook_name()) else {
        return outcome;
    };
    if hooks.handlers(&hook_id, HookPhase::Before).is_empty()
        && hooks.replace_for(&hook_id).is_none()
    {
        return outcome;
    }

    let expr_vals = payload.to_expr_vals();
    let mut remaining_budget = budget;

    let entered = tracker.enter(budget, |scope| {
        let _ = run_phase(
            hooks,
            &hook_id,
            HookPhase::Before,
            layer_caps,
            scope,
            pending_commands,
            diagnostics,
            payload,
            &expr_vals,
            allow_cancel,
            &mut outcome.cancelled,
            &mut outcome.override_value,
        );

        if !outcome.cancelled && hooks.replace_for(&hook_id).is_some() {
            let rep = run_phase(
                hooks,
                &hook_id,
                HookPhase::Replace,
                layer_caps,
                scope,
                pending_commands,
                diagnostics,
                payload,
                &expr_vals,
                false,
                &mut outcome.cancelled,
                &mut outcome.override_value,
            );
            outcome.replaced = rep.ran_any;
            outcome.replace_faulted = rep.faulted_any;
        }

        remaining_budget = RuntimeBudget {
            max_reentry_depth: budget.max_reentry_depth,
            max_hooks_per_event: budget
                .max_hooks_per_event
                .saturating_sub(scope.hooks_used()),
            max_commands_per_event: budget
                .max_commands_per_event
                .saturating_sub(scope.commands_used()),
        };
    });

    if let Err(err) = entered {
        push_diagnostic(
            diagnostics,
            format!("hook pre-dispatch `{}` refused: {err}", payload.hook_name()),
        );
        if hooks.replace_for(&hook_id).is_some() {
            outcome.replace_faulted = true;
        }
        remaining_budget = RuntimeBudget {
            max_reentry_depth: budget.max_reentry_depth,
            max_hooks_per_event: 0,
            max_commands_per_event: 0,
        };
    }

    outcome.remaining_budget = remaining_budget;
    outcome
}

/// Runs `After` (when `!cancelled`) and `Observe` (always, read-only) AFTER
/// the host has executed the default action / provider / formula, sharing
/// `remaining_budget` from [`dispatch_pre_action`].
#[expect(
    clippy::too_many_arguments,
    reason = "internal hook dispatch keeps split borrows over runtime fields"
)]
pub(super) fn dispatch_post_action(
    hooks: &HookRegistry<PsivHookHandler>,
    layer_caps: &[CapabilitySet],
    tracker: &mut DispatchTracker,
    remaining_budget: RuntimeBudget,
    pending_commands: &mut Vec<CommandEnvelope<PsivModCommand>>,
    diagnostics: &mut Vec<String>,
    payload: &HookPayload,
    cancelled: bool,
) {
    let Ok(hook_id) = HookId::new(payload.hook_name()) else {
        return;
    };
    let has_after = !cancelled && !hooks.handlers(&hook_id, HookPhase::After).is_empty();
    let has_observe = !hooks.handlers(&hook_id, HookPhase::Observe).is_empty();
    if !has_after && !has_observe {
        return;
    }

    let expr_vals = payload.to_expr_vals();
    let mut cancelled_flag = cancelled;
    let mut override_value = None;

    let entered = tracker.enter(remaining_budget, |scope| {
        if has_after {
            let _ = run_phase(
                hooks,
                &hook_id,
                HookPhase::After,
                layer_caps,
                scope,
                pending_commands,
                diagnostics,
                payload,
                &expr_vals,
                false,
                &mut cancelled_flag,
                &mut override_value,
            );
        }
        if has_observe {
            let _ = run_phase(
                hooks,
                &hook_id,
                HookPhase::Observe,
                layer_caps,
                scope,
                pending_commands,
                diagnostics,
                payload,
                &expr_vals,
                false,
                &mut cancelled_flag,
                &mut override_value,
            );
        }
    });

    if let Err(err) = entered {
        push_diagnostic(
            diagnostics,
            format!(
                "hook post-dispatch `{}` refused: {err}",
                payload.hook_name()
            ),
        );
    }
}

/// Runs `Register` phase hooks across all registered hook points on session
/// reset using the dedicated 0-argument [`HookPayload::Register`] payload.
pub(super) fn dispatch_register_phase(
    hooks: &HookRegistry<PsivHookHandler>,
    layer_caps: &[CapabilitySet],
    tracker: &mut DispatchTracker,
    budget: RuntimeBudget,
    pending_commands: &mut Vec<CommandEnvelope<PsivModCommand>>,
    diagnostics: &mut Vec<String>,
) {
    let payload = HookPayload::Register;
    let expr_vals: [Val; 0] = [];
    let hook_ids: Vec<HookId> = hooks.hook_ids().cloned().collect();
    for hook_id in hook_ids {
        if hooks.handlers(&hook_id, HookPhase::Register).is_empty() {
            continue;
        }
        let mut cancelled = false;
        let mut override_value = None;
        let res = tracker.enter(budget, |scope| {
            let _ = run_phase(
                hooks,
                &hook_id,
                HookPhase::Register,
                layer_caps,
                scope,
                pending_commands,
                diagnostics,
                &payload,
                &expr_vals,
                false,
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
    allow_cancel: bool,
    cancelled: &mut bool,
    override_value: &mut Option<i64>,
) -> PhaseRunReport {
    let mut report = PhaseRunReport::default();
    let empty_caps = CapabilitySet::new();
    for reg in hooks.handlers(hook_id, phase) {
        if let Err(err) = scope.record_hook() {
            push_diagnostic(
                diagnostics,
                format!("hook `{hook_id}` ({phase}) budget exceeded: {err}"),
            );
            report.faulted_any = true;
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
            can_cancel: allow_cancel,
            can_override: payload.supports_override(),
            is_battle_hook: payload.is_battle_hook(),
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
                    report.ran_any = true;
                    pending_commands.extend(staging.drain());
                }
            }
            Err(err) => {
                // Atomic per-handler rollback: discard staged commands and
                // restore pre-handler cancellation/override state.
                staging.clear();
                *cancelled = prev_cancelled;
                *override_value = prev_override;
                report.faulted_any = true;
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
    report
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

pub(super) fn require_layer_cap(
    order: &PackOrderGraph,
    layer_caps: &[CapabilitySet],
    layer: usize,
    cap: &str,
    what: &str,
) -> Result<(), String> {
    let pack = order.pack_id(layer).map_or("unknown", PackId::as_str);
    if !layer_caps.get(layer).is_some_and(|c| c.contains(cap)) {
        return Err(format!("pack `{pack}` {what} requires capability `{cap}`"));
    }
    Ok(())
}

pub(super) fn validate_registry_capabilities(
    order: &PackOrderGraph,
    layer_caps: &[CapabilitySet],
    hooks: &HookRegistry<PsivHookHandler>,
    providers: &ProviderRegistry<PsivProvider>,
) -> Result<(), String> {
    for hook_id in hooks.hook_ids() {
        if let Some(rep) = hooks.replace_for(hook_id) {
            if hook_id.as_str() != HOOK_BATTLE_DAMAGE {
                return Err(format!(
                    "pack `{}` registers `replace` hook `{}` on `{hook_id}`, which is only supported on `{HOOK_BATTLE_DAMAGE}`",
                    rep.meta.pack, rep.meta.handler_id
                ));
            }
            require_layer_cap(
                order,
                layer_caps,
                rep.meta.layer,
                CAP_SIM_BATTLE,
                &format!("`replace` hook on `{hook_id}`"),
            )?;
        }
    }
    for (slot, reg) in providers.iter() {
        if slot.as_str().starts_with("battle.") {
            require_layer_cap(
                order,
                layer_caps,
                reg.source.layer,
                CAP_SIM_BATTLE,
                &format!("battle provider on `{slot}`"),
            )?;
            if matches!(reg.provider, PsivProvider::Wasm(_)) {
                require_layer_cap(
                    order,
                    layer_caps,
                    reg.source.layer,
                    psiv_data::mods::CAP_WASM_BATTLE,
                    &format!("WASM battle provider on `{slot}`"),
                )?;
            }
        }
    }
    Ok(())
}

pub(super) fn validate_compiled_rules_capabilities(
    order: &PackOrderGraph,
    layer_caps: &[CapabilitySet],
    rules: &CompiledRules,
) -> Result<(), String> {
    let mut verified_formulas = 0usize;
    for slot in psiv_data::mods::psiv_formula_catalog().slots().keys() {
        if rules.formulas.get(slot).is_none() {
            continue;
        }
        verified_formulas += 1;
        if !slot.starts_with("battle.") {
            continue;
        }
        let Some((pack, _)) = rules.formula_sources.get(slot) else {
            return Err(format!(
                "battle formula `{slot}` is missing owner provenance in compiled rules"
            ));
        };
        let Some(layer) = rules.layer_packs.iter().position(|p| p == pack) else {
            return Err(format!(
                "battle formula `{slot}` owner `{pack}` is absent from pack order graph"
            ));
        };
        require_layer_cap(
            order,
            layer_caps,
            layer,
            CAP_SIM_BATTLE,
            &format!("battle formula `{slot}`"),
        )?;
    }
    if verified_formulas != rules.formulas.len() {
        return Err(
            "compiled rules contain unrecognized formula overrides without capability provenance"
                .to_owned(),
        );
    }
    for slot in rules.rule_tables.keys() {
        if !slot.starts_with("battle.") {
            continue;
        }
        let Some((pack, _)) = rules.rule_table_sources.get(slot) else {
            return Err(format!(
                "battle rule table `{slot}` is missing owner provenance in compiled rules"
            ));
        };
        let Some(layer) = rules.layer_packs.iter().position(|p| p == pack) else {
            return Err(format!(
                "battle rule table `{slot}` owner `{pack}` is absent from pack order graph"
            ));
        };
        require_layer_cap(
            order,
            layer_caps,
            layer,
            CAP_SIM_BATTLE,
            &format!("battle rule table `{slot}`"),
        )?;
    }
    Ok(())
}
