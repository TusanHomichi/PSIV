//! PSIV's deterministic mod runtime built on `kit-expr`, `kit-runtime`,
//! `kit-script`, and `kit-state`.
//!
//! When no mod rules, hooks, providers, or scripts are active, [`PsivModRuntime`]
//! stays inert (`is_active() == false`, `has_battle_overrides() == false`) so
//! vanilla sessions execute untouched retail code with zero overhead.

mod battle_adapter;
mod commands;
mod hooks;
mod scripts;
mod wasm;

pub use battle_adapter::PsivBattleAdapter;
pub(crate) use commands::validate_combined_mod_state;
pub use commands::{MAX_MOD_DIAGNOSTICS, MAX_PENDING_COMMANDS, PsivModCommand};
pub use hooks::{HookCallback, HookContext, HookContextError, HookOutcome, HookPayload};
pub use scripts::PsivScriptOp;
pub use wasm::ProviderEvalOutcome;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

use kit_pack::PackId;
use kit_runtime::{
    CapabilitySet, CommandEnvelope, DispatchTracker, HookId, HookMeta, HookPhase, HookRegistry,
    PackOrderGraph, ProviderRegistry, ProviderSlotId, ProviderSource, RuntimeBudget,
};
use kit_script::{
    CoroutineId, SchedulerBudget, SchedulerLimits, ScriptBudget, ScriptProgram, ScriptScheduler,
    ScriptVal,
};
use kit_state::{ModStateFile, ModuleState, StateError, StateLimits};
use psiv_core::{GameState, ModState};
use psiv_data::mods::{
    CAP_SIM_SCRIPT, CompiledProvider, CompiledRules, CompiledWasmProvider, HOOK_BATTLE_DAMAGE,
    HOOK_BATTLE_VICTORY, PROVIDER_BATTLE_AI, PROVIDER_BATTLE_DAMAGE, PROVIDER_BATTLE_REWARDS,
    host_capabilities_set,
};

use commands::{apply_state_and_world_commands, push_diagnostic};
use hooks::{
    PsivHookHandler, dispatch_post_action, dispatch_pre_action, dispatch_register_phase,
    phase_from_wire, validate_compiled_rules_capabilities, validate_registry_capabilities,
};
use scripts::{PsivScriptHost, lower_compiled_script};

/// Programmatic battle damage provider callback.
pub type DamageProviderCallback = Arc<dyn Fn(u16, u16, u16, u16, u16, i16) -> i16 + Send + Sync>;
/// Programmatic battle reward provider callback.
pub type RewardsProviderCallback = Arc<dyn Fn(u16, u16, bool) -> u16 + Send + Sync>;
/// Programmatic battle AI enemy-target callback.
pub type AiProviderCallback = Arc<dyn Fn(u8, u8, u16, u8) -> u8 + Send + Sync>;

/// Replaceable subsystem provider registered in [`kit_runtime::ProviderRegistry`].
#[derive(Clone)]
pub enum PsivProvider {
    /// Compiled declarative provider from `rules/*.json`.
    Declarative(Box<CompiledProvider>),
    /// Compiled sandboxed `kit-wasm` provider from `rules/*.json`.
    Wasm(Box<CompiledWasmProvider>),
    /// Programmatic physical damage provider (`battle.damage`).
    DamageCallback(DamageProviderCallback),
    /// Programmatic victory reward provider (`battle.rewards`).
    RewardsCallback(RewardsProviderCallback),
    /// Programmatic enemy targeting AI provider (`battle.ai`).
    AiCallback(AiProviderCallback),
}

impl fmt::Debug for PsivProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Declarative(p) => f.debug_tuple("Declarative").field(&p.provider_id).finish(),
            Self::Wasm(p) => f.debug_tuple("Wasm").field(&p.provider_id).finish(),
            Self::DamageCallback(_) => f.write_str("DamageCallback(..)"),
            Self::RewardsCallback(_) => f.write_str("RewardsCallback(..)"),
            Self::AiCallback(_) => f.write_str("AiCallback(..)"),
        }
    }
}

#[derive(Debug, Clone)]
struct RegisteredScript {
    layer: usize,
    pack: PackId,
    autostart: bool,
    program: Arc<ScriptProgram<PsivScriptOp>>,
}

/// Deterministic mod runtime attached to a [`crate::Runtime`].
pub struct PsivModRuntime {
    order: PackOrderGraph,
    layer_caps: Vec<CapabilitySet>,
    rules: CompiledRules,
    hooks: HookRegistry<PsivHookHandler>,
    providers: ProviderRegistry<PsivProvider>,
    scripts: BTreeMap<String, RegisteredScript>,
    scheduler: ScriptScheduler<PsivScriptOp>,
    pending_commands: Vec<CommandEnvelope<PsivModCommand>>,
    dispatch: DispatchTracker,
    budget: RuntimeBudget,
    pending_victory_budget: Option<RuntimeBudget>,
    script_budget: SchedulerBudget,
    poisoned_wasm_providers: BTreeSet<String>,
    diagnostics: Vec<String>,
    modules: BTreeMap<PackId, ModuleState>,
}

impl fmt::Debug for PsivModRuntime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PsivModRuntime")
            .field("layers", &self.order.layer_count())
            .field("active_coroutines", &self.scheduler.active_count())
            .field("pending_commands", &self.pending_commands.len())
            .field("diagnostics", &self.diagnostics.len())
            .field("modules", &self.modules.len())
            .finish()
    }
}

impl Default for PsivModRuntime {
    fn default() -> Self {
        Self::empty()
    }
}

impl PsivModRuntime {
    /// Inert runtime for unmodified games (zero hooks, formulas, providers, or
    /// scripts).
    #[must_use]
    pub fn empty() -> Self {
        let order = PackOrderGraph::from_layers(Vec::new(), &[]).expect("empty graph");
        Self {
            order,
            layer_caps: Vec::new(),
            rules: CompiledRules::default(),
            hooks: HookRegistry::new(),
            providers: ProviderRegistry::new(),
            scripts: BTreeMap::new(),
            scheduler: ScriptScheduler::new(SchedulerLimits::default()),
            pending_commands: Vec::new(),
            dispatch: DispatchTracker::new(),
            budget: RuntimeBudget::default(),
            pending_victory_budget: None,
            script_budget: SchedulerBudget::default(),
            poisoned_wasm_providers: BTreeSet::new(),
            diagnostics: Vec::new(),
            modules: BTreeMap::new(),
        }
    }

    /// Builds a validated [`PsivModRuntime`] from mount-compiled
    /// [`CompiledRules`] (hooks, providers, formulas, rule tables, and scripts).
    ///
    /// # Errors
    ///
    /// Returns a formatted error if the pack order graph, capability grants,
    /// hook registry, provider registry, or lowered script bytecode fails
    /// validation.
    pub fn from_compiled_rules(rules: &CompiledRules) -> Result<Self, String> {
        if rules.is_empty() && rules.layer_packs.is_empty() {
            return Ok(Self::empty());
        }
        let order =
            PackOrderGraph::from_layers(rules.layer_packs.clone(), &rules.layer_order_edges)
                .map_err(|e| e.to_string())?;
        let host_caps = host_capabilities_set();
        let layer_caps: Vec<CapabilitySet> = rules
            .layer_capabilities
            .iter()
            .map(|declared| CapabilitySet::granted(&host_caps, declared))
            .collect();

        validate_compiled_rules_capabilities(&order, &layer_caps, rules)?;

        let mut hook_builder = HookRegistry::builder();
        for hook in &rules.hooks {
            let id = HookId::new(&hook.hook).map_err(|e| e.to_string())?;
            let meta = HookMeta {
                layer: hook.layer,
                pack: hook.pack.clone(),
                handler_id: hook.handler_id.clone(),
                phase: phase_from_wire(hook.phase),
                priority: hook.priority,
            };
            hook_builder.register(
                id,
                meta,
                PsivHookHandler::Declarative(Box::new(hook.clone())),
            );
        }
        let hooks = hook_builder.build(&order).map_err(|errs| {
            errs.iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n")
        })?;

        let mut prov_builder = ProviderRegistry::builder();
        for prov in &rules.providers {
            let slot = ProviderSlotId::new(&prov.slot).map_err(|e| e.to_string())?;
            let source = ProviderSource {
                layer: prov.layer,
                pack: prov.pack.clone(),
                provider_id: prov.provider_id.clone(),
            };
            prov_builder.register(
                slot,
                source,
                PsivProvider::Declarative(Box::new(prov.clone())),
            );
        }
        for prov in &rules.wasm_providers {
            let slot = ProviderSlotId::new(&prov.slot).map_err(|e| e.to_string())?;
            let source = ProviderSource {
                layer: prov.layer,
                pack: prov.pack.clone(),
                provider_id: prov.provider_id.clone(),
            };
            prov_builder.register(slot, source, PsivProvider::Wasm(Box::new(prov.clone())));
        }
        let providers = prov_builder.build(&order).map_err(|errs| {
            errs.iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n")
        })?;

        validate_registry_capabilities(&order, &layer_caps, &hooks, &providers)?;

        let mut scripts = BTreeMap::new();
        for (id, script) in &rules.scripts {
            if order.pack_id(script.layer) != Some(&script.pack) {
                return Err(format!(
                    "script `{id}` layer {} does not match pack `{}`",
                    script.layer, script.pack
                ));
            }
            let program = lower_compiled_script(script)?;
            scripts.insert(
                id.clone(),
                RegisteredScript {
                    layer: script.layer,
                    pack: script.pack.clone(),
                    autostart: script.autostart,
                    program,
                },
            );
        }

        Ok(Self {
            order,
            layer_caps,
            rules: rules.clone(),
            hooks,
            providers,
            scripts,
            scheduler: ScriptScheduler::new(SchedulerLimits::default()),
            pending_commands: Vec::new(),
            dispatch: DispatchTracker::new(),
            budget: RuntimeBudget::default(),
            pending_victory_budget: None,
            script_budget: SchedulerBudget::default(),
            poisoned_wasm_providers: BTreeSet::new(),
            diagnostics: Vec::new(),
            modules: BTreeMap::new(),
        })
    }

    /// Starts a builder for assembling programmatic Rust hooks and providers
    /// over a [`PackOrderGraph`].
    #[must_use]
    pub fn builder(order: PackOrderGraph, layer_caps: Vec<CapabilitySet>) -> PsivModRuntimeBuilder {
        PsivModRuntimeBuilder {
            order,
            layer_caps,
            rules: CompiledRules::default(),
            hooks: HookRegistry::builder(),
            providers: ProviderRegistry::builder(),
            scripts: BTreeMap::new(),
        }
    }

    /// Whether any mod rule, hook, provider, or script is active.
    #[must_use]
    pub fn is_active(&self) -> bool {
        !self.rules.is_empty()
            || self.hooks.hook_ids().next().is_some()
            || !self.providers.is_empty()
            || !self.scripts.is_empty()
            || self.scheduler.active_count() > 0
    }

    /// Whether any battle formula, rule table, `battle.damage` hook, or battle
    /// provider is active. When `false`, [`crate::Runtime::battle_round`] passes
    /// `None` so untouched retail math executes directly.
    #[must_use]
    pub fn has_battle_overrides(&self) -> bool {
        if !self.rules.formulas.is_empty() || !self.rules.rule_tables.is_empty() {
            return true;
        }
        for slot_name in [
            PROVIDER_BATTLE_DAMAGE,
            PROVIDER_BATTLE_REWARDS,
            PROVIDER_BATTLE_AI,
        ] {
            if let Ok(slot) = ProviderSlotId::new(slot_name)
                && self.providers.get(&slot).is_some()
            {
                return true;
            }
        }
        for hook_name in [HOOK_BATTLE_DAMAGE, HOOK_BATTLE_VICTORY] {
            if let Ok(id) = HookId::new(hook_name)
                && (!self.hooks.handlers(&id, HookPhase::Before).is_empty()
                    || self.hooks.replace_for(&id).is_some()
                    || !self.hooks.handlers(&id, HookPhase::After).is_empty()
                    || !self.hooks.handlers(&id, HookPhase::Observe).is_empty())
            {
                return true;
            }
        }
        false
    }

    /// Whether any sandboxed WASM provider is registered.
    #[must_use]
    pub fn has_wasm_providers(&self) -> bool {
        self.providers
            .iter()
            .any(|(_, reg)| matches!(reg.provider, PsivProvider::Wasm(_)))
    }

    /// Whether `provider_id` has been poisoned by a runtime trap or fuel
    /// exhaustion in this session.
    #[must_use]
    pub fn is_wasm_provider_poisoned(&self, provider_id: &str) -> bool {
        self.poisoned_wasm_providers.contains(provider_id)
    }

    /// Active pack load-order graph.
    #[must_use]
    pub fn order_graph(&self) -> &PackOrderGraph {
        &self.order
    }

    /// Active subsystem provider registry.
    #[must_use]
    pub fn providers(&self) -> &ProviderRegistry<PsivProvider> {
        &self.providers
    }

    /// Number of currently live cooperative script coroutines.
    #[must_use]
    pub fn active_coroutines(&self) -> usize {
        self.scheduler.active_count()
    }

    /// Bounded runtime diagnostics recorded on formula/hook/script errors.
    #[must_use]
    pub fn diagnostics(&self) -> &[String] {
        &self.diagnostics
    }

    /// Persistent per-module structured state (`kit-state::ModuleState`).
    #[must_use]
    pub fn modules(&self) -> &BTreeMap<PackId, ModuleState> {
        &self.modules
    }

    /// Replaces the in-memory per-module state map (used when loading a save).
    pub(crate) fn set_modules(&mut self, modules: BTreeMap<PackId, ModuleState>) {
        self.modules = modules;
    }

    /// Validates and updates one mod's structured persistent state against
    /// [`StateLimits::default`] combined with the current `flags`/`vars`.
    ///
    /// # Errors
    ///
    /// Returns [`StateError`] if `schema_version == 0`, JSON depth exceeds
    /// limits, module count exceeds limits, or total encoded sidecar bytes
    /// exceed [`StateLimits::max_file_bytes`].
    pub fn set_module_state_with_live_state(
        &mut self,
        live_state: &ModState,
        pack: PackId,
        schema_version: u32,
        state: serde_json::Value,
    ) -> Result<(), StateError> {
        let mut probe = ModStateFile {
            schema_version: kit_state::MOD_STATE_SCHEMA_VERSION,
            flags: live_state.flags().clone(),
            vars: live_state.vars().clone(),
            modules: self.modules.clone(),
        };
        probe.set_module(pack, schema_version, state, &StateLimits::default())?;
        probe.validate(&StateLimits::default())?;
        self.modules = probe.modules;
        Ok(())
    }

    /// Validates and updates one mod's structured persistent state standalone.
    ///
    /// # Errors
    ///
    /// As [`Self::set_module_state_with_live_state`].
    pub fn set_module_state(
        &mut self,
        pack: PackId,
        schema_version: u32,
        state: serde_json::Value,
    ) -> Result<(), StateError> {
        self.set_module_state_with_live_state(&ModState::default(), pack, schema_version, state)
    }

    /// Resets all transient runtime state (active coroutines, queued commands,
    /// dispatch depth tracker, and diagnostics), runs `Register` phase hooks,
    /// and spawns authorized `autostart` scripts.
    ///
    /// Called BEFORE map/event initialization on New Game, Continue, and save
    /// load so stale coroutines or pending commands from an earlier session
    /// never leak into a newly loaded game.
    pub fn reset_transient_state(&mut self) {
        self.scheduler = ScriptScheduler::new(SchedulerLimits::default());
        self.pending_commands.clear();
        self.dispatch = DispatchTracker::new();
        self.pending_victory_budget = None;
        self.poisoned_wasm_providers.clear();
        self.diagnostics.clear();

        dispatch_register_phase(
            &self.hooks,
            &self.layer_caps,
            &mut self.dispatch,
            self.budget,
            &mut self.pending_commands,
            &mut self.diagnostics,
        );

        let autostart: Vec<(String, usize, PackId)> = self
            .scripts
            .iter()
            .filter(|(_, s)| s.autostart)
            .map(|(id, s)| (id.clone(), s.layer, s.pack.clone()))
            .collect();
        for (id, layer, pack) in autostart {
            let has_cap = self
                .layer_caps
                .get(layer)
                .is_some_and(|c| c.contains(CAP_SIM_SCRIPT));
            if !has_cap {
                push_diagnostic(
                    &mut self.diagnostics,
                    format!(
                        "autostart script `{id}` (pack `{pack}`) refused: missing capability `{CAP_SIM_SCRIPT}`"
                    ),
                );
                continue;
            }
            if let Err(err) = self.spawn_script(&id) {
                push_diagnostic(
                    &mut self.diagnostics,
                    format!("autostart script `{id}` (pack `{pack}`) failed to spawn: {err}"),
                );
            }
        }
    }

    /// Spawns a declared script by id, returning its deterministic [`CoroutineId`].
    ///
    /// # Errors
    ///
    /// Unknown script id or scheduler capacity/validation failure.
    pub fn spawn_script(&mut self, script_id: &str) -> Result<CoroutineId, String> {
        let entry = self
            .scripts
            .get(script_id)
            .ok_or_else(|| format!("unknown mod script `{script_id}`"))?;
        self.scheduler
            .spawn(entry.layer, entry.pack.clone(), Arc::clone(&entry.program))
            .map_err(|e| e.to_string())
    }

    /// Delivers a named signal to all waiting coroutines.
    pub fn deliver_signal(&mut self, signal: &str, value: i64) {
        let report =
            self.scheduler
                .deliver_signal(signal, &ScriptVal::Int(value), ScriptBudget::default());
        for (id, owner, err) in report.faulted {
            push_diagnostic(
                &mut self.diagnostics,
                format!("script {id} (pack `{owner}`) faulted on signal `{signal}`: {err}"),
            );
        }
    }

    /// Overrides the per-event [`RuntimeBudget`] (test-only helper for budget
    /// sharing and exhaustion regression tests).
    #[cfg(test)]
    pub fn set_budget(&mut self, budget: RuntimeBudget) {
        self.budget = budget;
    }

    /// Dispatches pre-action (`Before` + `Replace`) phases for `payload`.
    pub fn dispatch_pre(&mut self, payload: &HookPayload) -> HookOutcome {
        self.dispatch_pre_with_cancel(payload, true)
    }

    fn dispatch_pre_with_cancel(
        &mut self,
        payload: &HookPayload,
        allow_cancel: bool,
    ) -> HookOutcome {
        dispatch_pre_action(
            &self.hooks,
            &self.layer_caps,
            &mut self.dispatch,
            self.budget,
            &mut self.pending_commands,
            &mut self.diagnostics,
            payload,
            allow_cancel,
        )
    }

    /// Dispatches post-action (`After` if `!cancelled`, then `Observe`) using
    /// the remaining budget returned by [`Self::dispatch_pre`].
    pub fn dispatch_post(
        &mut self,
        payload: &HookPayload,
        cancelled: bool,
        remaining_budget: RuntimeBudget,
    ) {
        dispatch_post_action(
            &self.hooks,
            &self.layer_caps,
            &mut self.dispatch,
            remaining_budget,
            &mut self.pending_commands,
            &mut self.diagnostics,
            payload,
            cancelled,
        );
    }

    /// Returns a [`PsivBattleAdapter`] implementing [`psiv_core::battle::BattleFormulaHooks`].
    pub fn battle_adapter(&mut self) -> PsivBattleAdapter<'_> {
        PsivBattleAdapter::new(self, None)
    }

    /// Returns a [`PsivBattleAdapter`] with a read-only [`ModState`] snapshot
    /// for WASM `"psiv"` host state queries (`read_flag` / `read_var`).
    pub fn battle_adapter_with_state(&mut self, state: Option<ModState>) -> PsivBattleAdapter<'_> {
        PsivBattleAdapter::new(self, state)
    }

    /// Pre-tick hook dispatch (`field.tick` `Before`). Returns `None` if a
    /// `Before` handler cancelled this field tick, or `Some(remaining_budget)`
    /// to pass to [`Self::on_field_tick_post`].
    pub fn on_field_tick_pre(
        &mut self,
        map_id: u16,
        tick_count: u16,
        game: &mut GameState,
    ) -> Option<RuntimeBudget> {
        if !self.is_active() {
            return Some(self.budget);
        }
        let payload = HookPayload::FieldTick {
            map_id,
            tick_count,
            meseta: game.money(),
        };
        let pre = self.dispatch_pre(&payload);
        if pre.cancelled {
            self.dispatch_post(&payload, true, pre.remaining_budget);
            self.flush_commands(game);
            return None;
        }
        self.flush_commands(game);
        Some(pre.remaining_budget)
    }

    /// Steps cooperative `kit-script` coroutines (rolling back any faulted
    /// coroutine's commands), runs `field.tick` `After`/`Observe` under
    /// `remaining_budget`, and commits queued commands atomically to `game`.
    pub fn on_field_tick_post(
        &mut self,
        map_id: u16,
        tick_count: u16,
        remaining_budget: RuntimeBudget,
        game: &mut GameState,
    ) {
        if !self.is_active() {
            return;
        }
        if self.scheduler.active_count() > 0 {
            let remaining = MAX_PENDING_COMMANDS.saturating_sub(self.pending_commands.len());
            let mut host = PsivScriptHost::new(&self.layer_caps, game.mod_state(), remaining);
            let report = self.scheduler.tick_all(&mut host, self.script_budget);
            let mut faulted_ids = BTreeSet::new();
            for (id, owner, err) in report.faulted {
                faulted_ids.insert(id);
                push_diagnostic(
                    &mut self.diagnostics,
                    format!("script {id} (pack `{owner}`) faulted: {err}"),
                );
            }
            self.pending_commands
                .extend(host.into_committed_commands(&faulted_ids));
            self.flush_commands(game);
        }
        let payload = HookPayload::FieldTick {
            map_id,
            tick_count,
            meseta: game.money(),
        };
        self.dispatch_post(&payload, false, remaining_budget);
        self.flush_commands(game);
    }

    /// Convenience combined field tick used by standalone unit tests (runs pre
    /// hook, scripts unless cancelled, and post hook).
    pub fn tick_field(&mut self, map_id: u16, tick_count: u16, game: &mut GameState) {
        if let Some(remaining) = self.on_field_tick_pre(map_id, tick_count, game) {
            self.on_field_tick_post(map_id, tick_count, remaining, game);
        }
    }

    /// Preflight `field.map_enter` (`Before`) BEFORE committing a map transition.
    /// Returns `None` if cancelled (aborting the map transition before any state
    /// changes), or `Some(remaining_budget)` to pass into [`Self::on_map_enter_post`].
    pub fn on_map_enter_pre(
        &mut self,
        map_id: u16,
        spawn_index: u16,
        game: &mut GameState,
    ) -> Option<RuntimeBudget> {
        if !self.is_active() {
            return Some(self.budget);
        }
        let payload = HookPayload::FieldMapEnter {
            map_id,
            spawn_index,
        };
        let pre = self.dispatch_pre(&payload);
        if pre.cancelled {
            self.dispatch_post(&payload, true, pre.remaining_budget);
            self.flush_commands(game);
            return None;
        }
        self.flush_commands(game);
        Some(pre.remaining_budget)
    }

    /// Post-commit `field.map_enter` (`After`/`Observe`) after a map transition
    /// has committed.
    pub fn on_map_enter_post(
        &mut self,
        map_id: u16,
        spawn_index: u16,
        remaining_budget: RuntimeBudget,
        game: &mut GameState,
    ) {
        if !self.is_active() {
            return;
        }
        let payload = HookPayload::FieldMapEnter {
            map_id,
            spawn_index,
        };
        self.dispatch_post(&payload, false, remaining_budget);
        self.flush_commands(game);
    }

    /// Initial runtime boot `field.map_enter` (`Before` with cancellation
    /// disallowed because there is no prior map, followed by `After`/`Observe`).
    pub fn on_map_enter_initial(&mut self, map_id: u16, spawn_index: u16, game: &mut GameState) {
        if !self.is_active() {
            return;
        }
        let payload = HookPayload::FieldMapEnter {
            map_id,
            spawn_index,
        };
        let pre = self.dispatch_pre_with_cancel(&payload, false);
        self.dispatch_post(&payload, false, pre.remaining_budget);
        self.flush_commands(game);
    }

    /// Dispatches `battle.start` pre-action BEFORE initial battle RNG rolls.
    /// Returns `None` if cancelled, or `Some(remaining_budget)` to pass to
    /// [`Self::on_battle_start_post`].
    pub fn on_battle_start_pre(
        &mut self,
        formation_id: u16,
        enemy_count: usize,
        party_count: usize,
        is_boss: bool,
        game: &mut GameState,
    ) -> Option<RuntimeBudget> {
        if !self.is_active() {
            return Some(self.budget);
        }
        let payload = HookPayload::BattleStart {
            formation_id,
            enemy_count,
            party_count,
            is_boss,
        };
        let pre = self.dispatch_pre(&payload);
        if pre.cancelled {
            self.dispatch_post(&payload, true, pre.remaining_budget);
            self.flush_commands(game);
            return None;
        }
        self.flush_commands(game);
        Some(pre.remaining_budget)
    }

    /// Dispatches `battle.start` post-action (`After`/`Observe`) AFTER the
    /// battle has been rolled and installed.
    pub fn on_battle_start_post(
        &mut self,
        formation_id: u16,
        enemy_count: usize,
        party_count: usize,
        is_boss: bool,
        remaining_budget: RuntimeBudget,
        game: &mut GameState,
    ) {
        if !self.is_active() {
            return;
        }
        let payload = HookPayload::BattleStart {
            formation_id,
            enemy_count,
            party_count,
            is_boss,
        };
        self.dispatch_post(&payload, false, remaining_budget);
        self.flush_commands(game);
    }

    /// Dispatches `battle.victory` pre-action during battle round settlement
    /// (BEFORE victory reward formulas/providers or `BattleEvent::Rewarded`),
    /// leaving queued commands buffered for [`Self::flush_commands`] and saving
    /// the remaining budget for [`Self::on_battle_victory_post`].
    pub(super) fn on_battle_victory_pre_buffered(
        &mut self,
        total_exp: u16,
        living_count: u16,
        base_meseta: u16,
        is_vehicle: bool,
    ) -> bool {
        if !self.is_active() {
            self.pending_victory_budget = Some(self.budget);
            return false;
        }
        let payload = HookPayload::BattleVictory {
            total_exp,
            living_count,
            base_meseta,
            resolved_meseta: base_meseta,
            is_vehicle,
        };
        let pre = self.dispatch_pre(&payload);
        if pre.cancelled {
            self.dispatch_post(&payload, true, pre.remaining_budget);
            self.pending_victory_budget = None;
            return true;
        }
        self.pending_victory_budget = Some(pre.remaining_budget);
        false
    }

    /// Dispatches `battle.victory` pre-action directly (used when victory
    /// settlement runs without an earlier `round_with_hooks` preflight).
    pub fn on_battle_victory_pre(
        &mut self,
        total_exp: u16,
        living_count: u16,
        base_meseta: u16,
        is_vehicle: bool,
        game: &mut GameState,
    ) -> bool {
        let cancelled =
            self.on_battle_victory_pre_buffered(total_exp, living_count, base_meseta, is_vehicle);
        self.flush_commands(game);
        cancelled
    }

    /// Dispatches `battle.victory` post-action (`After`/`Observe`) AFTER
    /// victory rewards, drops, and level-ups have settled, preserving the
    /// unmodified `base_meseta` alongside the settled `resolved_meseta`.
    pub fn on_battle_victory_post(
        &mut self,
        total_exp: u16,
        living_count: u16,
        base_meseta: u16,
        resolved_meseta: u16,
        is_vehicle: bool,
        game: &mut GameState,
    ) {
        let remaining_budget = self.pending_victory_budget.take().unwrap_or(self.budget);
        if !self.is_active() {
            return;
        }
        let payload = HookPayload::BattleVictory {
            total_exp,
            living_count,
            base_meseta,
            resolved_meseta,
            is_vehicle,
        };
        self.dispatch_post(&payload, false, remaining_budget);
        self.flush_commands(game);
    }

    /// Commits all queued, already-authorized commands to `game` and the script
    /// scheduler in deterministic emission order, validating prospective state
    /// mutations against combined [`StateLimits::default`] before applying.
    pub fn flush_commands(&mut self, game: &mut GameState) {
        if self.pending_commands.is_empty() {
            return;
        }
        let queued = std::mem::take(&mut self.pending_commands);
        let script_commands =
            apply_state_and_world_commands(queued, &self.modules, game, &mut self.diagnostics);
        for (pack, cmd) in script_commands {
            match cmd {
                PsivModCommand::EmitSignal { signal, value } => {
                    self.deliver_signal(&signal, value);
                }
                PsivModCommand::SpawnScript { script } => match self.scripts.get(&script) {
                    Some(entry) if entry.pack != pack => {
                        push_diagnostic(
                            &mut self.diagnostics,
                            format!(
                                "pack `{pack}` cannot spawn foreign script `{script}` owned by `{}`",
                                entry.pack
                            ),
                        );
                    }
                    Some(_) => {
                        if let Err(err) = self.spawn_script(&script) {
                            push_diagnostic(
                                &mut self.diagnostics,
                                format!("pack `{pack}` SpawnScript `{script}` failed: {err}"),
                            );
                        }
                    }
                    None => {
                        push_diagnostic(
                            &mut self.diagnostics,
                            format!(
                                "pack `{pack}` SpawnScript `{script}` failed: unknown mod script `{script}`"
                            ),
                        );
                    }
                },
                PsivModCommand::SetFlag { .. }
                | PsivModCommand::SetVar { .. }
                | PsivModCommand::AddVar { .. }
                | PsivModCommand::GrantMeseta { .. } => {}
            }
        }
    }
}

/// Builder for constructing a [`PsivModRuntime`] with programmatic Rust hooks,
/// providers, and scripts.
pub struct PsivModRuntimeBuilder {
    order: PackOrderGraph,
    layer_caps: Vec<CapabilitySet>,
    rules: CompiledRules,
    hooks: kit_runtime::hooks::HookRegistryBuilder<PsivHookHandler>,
    providers: kit_runtime::provider::ProviderRegistryBuilder<PsivProvider>,
    scripts: BTreeMap<String, RegisteredScript>,
}

impl PsivModRuntimeBuilder {
    /// Registers a programmatic Rust hook handler.
    pub fn register_hook(
        &mut self,
        hook: HookId,
        meta: HookMeta,
        callback: HookCallback,
    ) -> &mut Self {
        self.hooks
            .register(hook, meta, PsivHookHandler::Callback(callback));
        self
    }

    /// Registers a replaceable subsystem provider.
    pub fn register_provider(
        &mut self,
        slot: ProviderSlotId,
        source: ProviderSource,
        provider: PsivProvider,
    ) -> &mut Self {
        self.providers.register(slot, source, provider);
        self
    }

    /// Registers a validated [`kit_script::ScriptProgram`].
    pub fn register_script(
        &mut self,
        script_id: impl Into<String>,
        layer: usize,
        pack: PackId,
        autostart: bool,
        program: Arc<ScriptProgram<PsivScriptOp>>,
    ) -> &mut Self {
        self.scripts.insert(
            script_id.into(),
            RegisteredScript {
                layer,
                pack,
                autostart,
                program,
            },
        );
        self
    }

    /// Finalizes and validates all hook, provider, script, and capability
    /// registrations against the [`PackOrderGraph`].
    ///
    /// # Errors
    ///
    /// Unordered `Replace` hook or exclusive provider conflicts, missing
    /// `sim.battle` capability, invalid layers/owners, or duplicate registrations.
    pub fn build(self) -> Result<PsivModRuntime, String> {
        let hooks = self.hooks.build(&self.order).map_err(|errs| {
            errs.iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n")
        })?;
        let providers = self.providers.build(&self.order).map_err(|errs| {
            errs.iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n")
        })?;
        validate_registry_capabilities(&self.order, &self.layer_caps, &hooks, &providers)?;

        for (id, script) in &self.scripts {
            if self.order.pack_id(script.layer) != Some(&script.pack) {
                return Err(format!(
                    "script `{id}` layer {} does not match pack `{}` in pack order graph",
                    script.layer, script.pack
                ));
            }
        }

        Ok(PsivModRuntime {
            order: self.order,
            layer_caps: self.layer_caps,
            rules: self.rules,
            hooks,
            providers,
            scripts: self.scripts,
            scheduler: ScriptScheduler::new(SchedulerLimits::default()),
            pending_commands: Vec::new(),
            dispatch: DispatchTracker::new(),
            budget: RuntimeBudget::default(),
            pending_victory_budget: None,
            script_budget: SchedulerBudget::default(),
            poisoned_wasm_providers: BTreeSet::new(),
            diagnostics: Vec::new(),
            modules: BTreeMap::new(),
        })
    }
}

#[cfg(test)]
mod tests;
