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

pub use battle_adapter::PsivBattleAdapter;
pub use commands::{MAX_MOD_DIAGNOSTICS, MAX_PENDING_COMMANDS, PsivModCommand};
pub use hooks::{HookCallback, HookContext, HookContextError, HookOutcome, HookPayload};
pub use scripts::PsivScriptOp;

use std::collections::BTreeMap;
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
use psiv_core::GameState;
use psiv_data::mods::{
    CompiledProvider, CompiledRules, HOOK_BATTLE_DAMAGE, PROVIDER_BATTLE_AI,
    PROVIDER_BATTLE_DAMAGE, PROVIDER_BATTLE_REWARDS, host_capabilities_set,
};

use commands::push_diagnostic;
use hooks::{PsivHookHandler, dispatch_event, dispatch_register_phase, phase_from_wire};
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
    script_budget: SchedulerBudget,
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
            script_budget: SchedulerBudget::default(),
            diagnostics: Vec::new(),
            modules: BTreeMap::new(),
        }
    }

    /// Builds a validated [`PsivModRuntime`] from mount-compiled
    /// [`CompiledRules`] (hooks, providers, formulas, rule tables, and scripts).
    ///
    /// # Errors
    ///
    /// Returns a formatted error if the pack order graph, hook registry,
    /// provider registry, or lowered script bytecode fails validation.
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
        let providers = prov_builder.build(&order).map_err(|errs| {
            errs.iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n")
        })?;

        let mut scripts = BTreeMap::new();
        for (id, script) in &rules.scripts {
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
            script_budget: SchedulerBudget::default(),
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
        if let Ok(dmg_id) = HookId::new(HOOK_BATTLE_DAMAGE) {
            return !self.hooks.handlers(&dmg_id, HookPhase::Before).is_empty()
                || self.hooks.replace_for(&dmg_id).is_some()
                || !self.hooks.handlers(&dmg_id, HookPhase::After).is_empty()
                || !self.hooks.handlers(&dmg_id, HookPhase::Observe).is_empty();
        }
        false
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
    /// [`StateLimits::default`].
    ///
    /// # Errors
    ///
    /// Returns [`StateError`] if `schema_version == 0`, JSON depth exceeds
    /// limits, or module count exceeds limits.
    pub fn set_module_state(
        &mut self,
        pack: PackId,
        schema_version: u32,
        state: serde_json::Value,
    ) -> Result<(), StateError> {
        let mut probe = ModStateFile {
            schema_version: kit_state::MOD_STATE_SCHEMA_VERSION,
            flags: BTreeMap::new(),
            vars: BTreeMap::new(),
            modules: self.modules.clone(),
        };
        probe.set_module(pack, schema_version, state, &StateLimits::default())?;
        self.modules = probe.modules;
        Ok(())
    }

    /// Resets all transient runtime state (active coroutines, queued commands,
    /// dispatch depth tracker, and diagnostics), runs `Register` phase hooks,
    /// and spawns `autostart` scripts.
    ///
    /// Called BEFORE map/event initialization on New Game, Continue, and save
    /// load so stale coroutines or pending commands from an earlier session
    /// never leak into a newly loaded game.
    pub fn reset_transient_state(&mut self) {
        self.scheduler = ScriptScheduler::new(SchedulerLimits::default());
        self.pending_commands.clear();
        self.dispatch = DispatchTracker::new();
        self.diagnostics.clear();

        dispatch_register_phase(
            &self.hooks,
            &self.layer_caps,
            &mut self.dispatch,
            self.budget,
            &mut self.pending_commands,
            &mut self.diagnostics,
        );

        let autostart: Vec<String> = self
            .scripts
            .iter()
            .filter(|(_, s)| s.autostart)
            .map(|(id, _)| id.clone())
            .collect();
        for id in autostart {
            let _ = self.spawn_script(&id);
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

    /// Dispatches a hook payload through the 5-phase pipeline.
    pub fn dispatch_hook(&mut self, payload: &HookPayload, run_after: bool) -> HookOutcome {
        dispatch_event(
            &self.hooks,
            &self.layer_caps,
            &mut self.dispatch,
            self.budget,
            &mut self.pending_commands,
            &mut self.diagnostics,
            payload,
            run_after,
        )
    }

    /// Returns a [`PsivBattleAdapter`] implementing [`psiv_core::battle::BattleFormulaHooks`].
    pub fn battle_adapter(&mut self) -> PsivBattleAdapter<'_> {
        PsivBattleAdapter::new(self)
    }

    /// Runs `field.tick` hooks, steps all cooperative `kit-script` coroutines,
    /// and commits queued commands atomically to `game`.
    pub fn tick_field(&mut self, map_id: u16, tick_count: u16, game: &mut GameState) {
        if !self.is_active() {
            return;
        }
        let payload = HookPayload::FieldTick {
            map_id,
            tick_count,
            meseta: game.money(),
        };
        let _ = self.dispatch_hook(&payload, true);
        self.flush_commands(game);

        if self.scheduler.active_count() > 0 {
            let remaining = MAX_PENDING_COMMANDS.saturating_sub(self.pending_commands.len());
            let mut host = PsivScriptHost::new(&self.layer_caps, game.mod_state(), remaining);
            let report = self.scheduler.tick_all(&mut host, self.script_budget);
            for (id, owner, err) in report.faulted {
                push_diagnostic(
                    &mut self.diagnostics,
                    format!("script {id} (pack `{owner}`) faulted: {err}"),
                );
            }
            self.pending_commands.extend(host.into_commands());
            self.flush_commands(game);
        }
    }

    /// Dispatches `field.map_enter` and commits queued commands.
    pub fn on_map_enter(&mut self, map_id: u16, spawn_index: u16, game: &mut GameState) {
        if !self.is_active() {
            return;
        }
        let payload = HookPayload::FieldMapEnter {
            map_id,
            spawn_index,
        };
        let _ = self.dispatch_hook(&payload, true);
        self.flush_commands(game);
    }

    /// Dispatches `battle.start` and commits queued commands.
    pub fn on_battle_start(
        &mut self,
        formation_id: u16,
        enemy_count: usize,
        party_count: usize,
        is_boss: bool,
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
        let _ = self.dispatch_hook(&payload, true);
        self.flush_commands(game);
    }

    /// Dispatches `battle.victory` and commits queued commands.
    pub fn on_battle_victory(
        &mut self,
        total_exp: u16,
        living_count: u16,
        base_meseta: u16,
        is_vehicle: bool,
        game: &mut GameState,
    ) {
        if !self.is_active() {
            return;
        }
        let payload = HookPayload::BattleVictory {
            total_exp,
            living_count,
            base_meseta,
            is_vehicle,
        };
        let _ = self.dispatch_hook(&payload, true);
        self.flush_commands(game);
    }

    /// Commits all queued, already-authorized commands to `game` and the script
    /// scheduler in deterministic emission order.
    pub fn flush_commands(&mut self, game: &mut GameState) {
        if self.pending_commands.is_empty() {
            return;
        }
        let queued = std::mem::take(&mut self.pending_commands);
        for env in queued {
            match env.command {
                PsivModCommand::SetFlag { key, value } => {
                    if let Err(err) = game.mod_state_mut().set_flag(&key, value) {
                        push_diagnostic(
                            &mut self.diagnostics,
                            format!("pack `{}` SetFlag `{key}` failed: {err}", env.pack),
                        );
                    }
                }
                PsivModCommand::SetVar { key, value } => {
                    if let Err(err) = game.mod_state_mut().set_var(&key, value) {
                        push_diagnostic(
                            &mut self.diagnostics,
                            format!("pack `{}` SetVar `{key}` failed: {err}", env.pack),
                        );
                    }
                }
                PsivModCommand::AddVar { key, delta } => {
                    if let Err(err) = game.mod_state_mut().add_var(&key, delta) {
                        push_diagnostic(
                            &mut self.diagnostics,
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
                PsivModCommand::EmitSignal { signal, value } => {
                    self.deliver_signal(&signal, value);
                }
                PsivModCommand::SpawnScript { script } => {
                    if let Err(err) = self.spawn_script(&script) {
                        push_diagnostic(
                            &mut self.diagnostics,
                            format!("pack `{}` SpawnScript `{script}` failed: {err}", env.pack),
                        );
                    }
                }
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

    /// Finalizes and validates all hook and provider registrations against the
    /// [`PackOrderGraph`].
    ///
    /// # Errors
    ///
    /// Unordered `Replace` hook or exclusive provider conflicts, invalid layers,
    /// or duplicate registrations.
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
            script_budget: SchedulerBudget::default(),
            diagnostics: Vec::new(),
            modules: BTreeMap::new(),
        })
    }
}

#[cfg(test)]
mod tests;
