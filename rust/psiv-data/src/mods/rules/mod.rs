//! Declarative mod rules (`rules/*.json`): `kit-expr` formula & rule-table
//! overrides, declarative 5-phase hooks, replaceable subsystem providers, and
//! cooperative `kit-script` coroutines.
//!
//! Mounted as an open optional `kit-pack` document family (`rules/*.json`) with
//! strictly typed `Ty::Table` maps so individual slots patch cleanly, retain
//! per-slot ledger provenance, and reject unordered conflicts and split
//! cross-pack ownership of compound entries at mount time.

mod compile;
mod wasm_compile;

pub(super) use compile::compile_mounted_rules;
pub use wasm_compile::{
    CompiledWasmProvider, DEFAULT_WASM_CALL_FUEL, KNOWN_WASM_PROVIDER_SLOTS, MAX_WASM_CALL_FUEL,
    PSIV_WASM_IMPORT_MODULE, WasmProviderSpec, psiv_wasm_engine, psiv_wasm_policy,
};

use kit_expr::{
    CompiledOverrides, CompiledRuleTable, FormulaCatalog, HostRegistry, Program, RuleEntry,
    Signature, ValTy,
};
use kit_pack::PackId;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Capability required to affect battle execution or emit battle commands.
pub const CAP_SIM_BATTLE: &str = "sim.battle";
/// Capability required to emit field/world commands (e.g. meseta grants).
pub const CAP_SIM_WORLD: &str = "sim.world";
/// Capability required to mutate `<pack_id>:` persistent mod flags/variables.
pub const CAP_SIM_STATE: &str = "sim.state";
/// Capability required to spawn or signal cooperative mod scripts.
pub const CAP_SIM_SCRIPT: &str = "sim.script";
/// Capability required to execute sandboxed `kit-wasm` battle providers.
pub const CAP_WASM_BATTLE: &str = "wasm_battle";

/// All runtime capabilities offered by PSIV's host to packs declaring them in
/// `mod.json`.
pub const HOST_CAPABILITIES: &[&str] = &[
    CAP_SIM_BATTLE,
    CAP_SIM_WORLD,
    CAP_SIM_STATE,
    CAP_SIM_SCRIPT,
    CAP_WASM_BATTLE,
];

/// Formula slot: physical attack damage word before `clamp_damage`.
pub const FORMULA_PHYSICAL_DAMAGE: &str = "battle.physical_damage";
/// Formula slot: technique damage word before `clamp_damage`.
pub const FORMULA_TECH_DAMAGE: &str = "battle.tech_damage";
/// Formula slot: healing amount before `add_healing`.
pub const FORMULA_HEALING: &str = "battle.healing";
/// Formula slot: physical hit/crit verdict (`0` = Miss, `1` = Normal, `2` = Crit).
pub const FORMULA_HIT_CHANCE: &str = "battle.hit_chance";
/// Formula slot: battle escape success boolean.
pub const FORMULA_ESCAPE_CHANCE: &str = "battle.escape_chance";
/// Formula slot: per-member victory experience share.
pub const FORMULA_VICTORY_EXP: &str = "battle.victory_exp";
/// Formula slot: victory meseta payout.
pub const FORMULA_VICTORY_MESETA: &str = "battle.victory_meseta";

/// Rule-table slot: ordered damage modifiers applied after base damage.
pub const RULE_TABLE_DAMAGE_MODIFIERS: &str = "battle.damage_modifiers";
/// Rule-table slot: ordered bonus meseta added on battle victory.
pub const RULE_TABLE_REWARD_BONUS: &str = "battle.reward_bonus";

/// Hook point fired when a battle begins.
pub const HOOK_BATTLE_START: &str = "battle.start";
/// Hook point fired around physical damage resolution.
pub const HOOK_BATTLE_DAMAGE: &str = "battle.damage";
/// Hook point fired on battle victory reward settlement.
pub const HOOK_BATTLE_VICTORY: &str = "battle.victory";
/// Hook point fired after entering a field map.
pub const HOOK_FIELD_MAP_ENTER: &str = "field.map_enter";
/// Hook point fired once per simulation tick in the field.
pub const HOOK_FIELD_TICK: &str = "field.tick";

/// Provider slot: replaceable physical damage provider.
pub const PROVIDER_BATTLE_DAMAGE: &str = "battle.damage";
/// Provider slot: replaceable victory reward provider.
pub const PROVIDER_BATTLE_REWARDS: &str = "battle.rewards";
/// Provider slot: replaceable enemy target selection AI provider.
pub const PROVIDER_BATTLE_AI: &str = "battle.ai";

pub(super) const KNOWN_HOOKS: &[&str] = &[
    HOOK_BATTLE_START,
    HOOK_BATTLE_DAMAGE,
    HOOK_BATTLE_VICTORY,
    HOOK_FIELD_MAP_ENTER,
    HOOK_FIELD_TICK,
];

pub(super) const KNOWN_PROVIDERS: &[&str] = &[
    PROVIDER_BATTLE_DAMAGE,
    PROVIDER_BATTLE_REWARDS,
    PROVIDER_BATTLE_AI,
];

/// Returns the set of capabilities offered by PSIV's host for [`kit_pack::LoadOptions`].
#[must_use]
pub fn host_capabilities_set() -> BTreeSet<String> {
    HOST_CAPABILITIES.iter().map(|&c| c.to_owned()).collect()
}

/// Wire form of a `kit-expr` rule-table entry with `JsonSchema` support.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RuleEntryWire {
    /// Optional rule identifier for diagnostics.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Higher priority evaluates earlier; ties preserve declaration order.
    #[serde(default)]
    pub priority: i32,
    /// Optional boolean `kit-expr` predicate; omitted means always matches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
    /// Result `kit-expr` expression evaluated when `when` matches.
    pub value: String,
}

impl RuleEntryWire {
    /// Converts to `kit_expr::RuleEntry`.
    #[must_use]
    pub fn to_kit_entry(&self) -> RuleEntry {
        RuleEntry {
            id: self.id.clone(),
            priority: self.priority,
            when: self.when.clone(),
            value: self.value.clone(),
        }
    }
}

/// Wire representation of a `kit-runtime` 5-phase hook execution phase.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum HookPhaseWire {
    /// Pure read-only telemetry / trigger observation.
    Observe,
    /// Pre-action interceptor that may veto or override before the default runs.
    Before,
    /// Exclusive replacement of the default action implementation.
    Replace,
    /// Post-action handler queuing follow-up commands.
    After,
    /// Mount / session-reset registration phase.
    Register,
}

/// Typed, capability-gated command emitted declaratively by a hook.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum DeclarativeCommand {
    /// Sets or clears a namespaced mod flag (`sim.state`, own `<pack_id>:` namespace).
    SetFlag {
        /// `<pack_id>:<name>` flag key.
        key: String,
        /// Target boolean value.
        flag: bool,
    },
    /// Sets a namespaced mod variable (`sim.state`, own `<pack_id>:` namespace).
    SetVar {
        /// `<pack_id>:<name>` variable key.
        key: String,
        /// Signed integer value.
        value: i32,
    },
    /// Adds a signed delta to a namespaced mod variable (`sim.state`, own namespace).
    AddVar {
        /// `<pack_id>:<name>` variable key.
        key: String,
        /// Signed integer delta.
        delta: i32,
    },
    /// Adjusts party meseta (`sim.world`).
    GrantMeseta {
        /// Signed meseta adjustment (clamped to retail range on commit).
        amount: i32,
    },
    /// Emits a named signal to waiting coroutines (`sim.script`).
    EmitSignal {
        /// Signal name.
        signal: String,
        /// Integer payload pushed to woken coroutines.
        #[serde(default)]
        payload: i32,
    },
    /// Spawns a declared script coroutine by id (`sim.script`).
    SpawnScript {
        /// Script identifier from `rules/*.json`.
        script: String,
    },
}

/// Declarative hook entry in `rules/*.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DeclarativeHook {
    /// PSIV hook point identifier (`battle.start`, `battle.damage`, etc.).
    pub hook: String,
    /// Execution phase.
    pub phase: HookPhaseWire,
    /// Priority (higher runs earlier in non-`Replace` phases).
    #[serde(default)]
    pub priority: i32,
    /// Optional boolean `kit-expr` guard evaluated against the hook's inputs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
    /// Cancels the default action (`phase == "before"` only).
    #[serde(default)]
    pub cancel: bool,
    /// Optional `kit-expr` integer override (`battle.damage` in `before`/`replace`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub override_value: Option<String>,
    /// Typed capability-gated commands emitted when the hook fires.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<DeclarativeCommand>,
}

/// Declarative replaceable subsystem provider in `rules/*.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DeclarativeProvider {
    /// Subsystem slot (`battle.damage`, `battle.rewards`, `battle.ai`).
    pub slot: String,
    /// Optional `kit-expr` formula implementing the provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub formula: Option<String>,
    /// Optional ordered `kit-expr` rule table implementing the provider.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<RuleEntryWire>,
}

/// One sequential step in a declarative `kit-script` coroutine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum DeclarativeScriptStep {
    /// Suspends the coroutine for `frames` simulation ticks.
    WaitFrames {
        /// Number of ticks to suspend (`>= 1`).
        frames: u32,
    },
    /// Suspends the coroutine until `signal` is delivered.
    WaitSignal {
        /// Signal name to await.
        signal: String,
    },
    /// Writes a namespaced boolean flag (`sim.state`, own namespace).
    SetFlag {
        /// `<pack_id>:<name>` flag key.
        key: String,
        /// Target boolean value.
        flag: bool,
    },
    /// Writes a namespaced integer variable (`sim.state`, own namespace).
    SetVar {
        /// `<pack_id>:<name>` variable key.
        key: String,
        /// Signed integer value.
        value: i32,
    },
    /// Adds `delta` to a namespaced integer variable (`sim.state`, own namespace).
    AddVar {
        /// `<pack_id>:<name>` variable key.
        key: String,
        /// Signed integer delta.
        delta: i32,
    },
    /// Evaluates `expr` with `(current: Int) -> Int` and writes the result to `key`.
    EvalSetVar {
        /// `<pack_id>:<name>` variable key.
        key: String,
        /// `kit-expr` expression taking `current: Int` and returning `Int`.
        expr: String,
    },
    /// Adjusts party meseta (`sim.world`).
    GrantMeseta {
        /// Signed meseta adjustment.
        amount: i32,
    },
    /// Emits a named signal to other waiting coroutines (`sim.script`).
    EmitSignal {
        /// Signal name.
        signal: String,
        /// Integer payload.
        #[serde(default)]
        payload: i32,
    },
}

/// Declarative cooperative `kit-script` coroutine in `rules/*.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DeclarativeScript {
    /// Whether this script spawns automatically on session/save initialization.
    #[serde(default)]
    pub autostart: bool,
    /// Ordered steps lowered to `kit-script` bytecode.
    pub steps: Vec<DeclarativeScriptStep>,
}

/// One `rules/*.json` document in a root pack or overlay (`patches/rules/*.json`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RulesDocument {
    /// Named `kit-expr` formula overrides (`slot_id` -> expression source).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub formulas: BTreeMap<String, String>,
    /// Named `kit-expr` ordered rule tables (`slot_id` -> ordered rules).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub rule_tables: BTreeMap<String, Vec<RuleEntryWire>>,
    /// Declarative 5-phase event hooks (`handler_id` -> hook).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub hooks: BTreeMap<String, DeclarativeHook>,
    /// Declarative replaceable subsystem providers (`provider_id` -> provider).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub providers: BTreeMap<String, DeclarativeProvider>,
    /// Sandboxed `kit-wasm` replaceable subsystem providers (`slot_id` -> spec).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub wasm_providers: BTreeMap<String, WasmProviderSpec>,
    /// Declarative cooperative scripts (`script_id` -> script).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub scripts: BTreeMap<String, DeclarativeScript>,
}

/// Compiled declarative hook paired with its authoritative pack ownership.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledHook {
    /// Load-order layer (`0` = root, `1..` = overlays).
    pub layer: usize,
    /// Owning pack identifier.
    pub pack: PackId,
    /// Handler identifier within `pack`.
    pub handler_id: String,
    /// Source document path (`rules/*.json`).
    pub source_doc: String,
    /// Hook point identifier.
    pub hook: String,
    /// Execution phase.
    pub phase: HookPhaseWire,
    /// Execution priority.
    pub priority: i32,
    /// Compiled boolean guard predicate.
    pub when: Option<Program>,
    /// Whether this `Before` hook cancels the default action.
    pub cancel: bool,
    /// Compiled integer override expression (`battle.damage`).
    pub override_value: Option<Program>,
    /// Typed commands queued when the hook runs.
    pub commands: Vec<DeclarativeCommand>,
}

/// Compiled declarative subsystem provider paired with its pack ownership.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledProvider {
    /// Load-order layer (`0` = root, `1..` = overlays).
    pub layer: usize,
    /// Owning pack identifier.
    pub pack: PackId,
    /// Provider identifier within `pack`.
    pub provider_id: String,
    /// Source document path (`rules/*.json`).
    pub source_doc: String,
    /// Target provider slot (`battle.damage`, `battle.rewards`, `battle.ai`).
    pub slot: String,
    /// Optional compiled formula.
    pub formula: Option<Program>,
    /// Optional compiled ordered rule table.
    pub rule_table: Option<CompiledRuleTable>,
}

/// Compiled declarative script paired with its pack ownership and compiled
/// `EvalSetVar` expression programs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledScript {
    /// Load-order layer (`0` = root, `1..` = overlays).
    pub layer: usize,
    /// Owning pack identifier.
    pub pack: PackId,
    /// Script identifier.
    pub script_id: String,
    /// Source document path (`rules/*.json`).
    pub source_doc: String,
    /// Whether to spawn automatically after session reset.
    pub autostart: bool,
    /// Validated script steps.
    pub steps: Vec<DeclarativeScriptStep>,
    /// Compiled `EvalSetVar` expressions indexed by step position.
    pub step_exprs: BTreeMap<usize, Program>,
}

/// All mount-time compiled rules, hooks, providers, scripts, and pack topology
/// derived from the mounted `Content` stack.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CompiledRules {
    /// Mounted pack identifiers by layer (`0` = root).
    pub layer_packs: Vec<PackId>,
    /// Declared capabilities of each layer (intersected with host caps at runtime).
    pub layer_capabilities: Vec<BTreeSet<String>>,
    /// Direct/transitive `(later_layer, earlier_layer)` ordering edges for overlays.
    pub layer_order_edges: Vec<(usize, usize)>,
    /// Compiled `kit-expr` formula overrides.
    pub formulas: CompiledOverrides,
    /// `(pack_id, doc)` provenance of each winning formula override.
    pub formula_sources: BTreeMap<String, (PackId, String)>,
    /// Compiled `kit-expr` ordered rule tables.
    pub rule_tables: BTreeMap<String, CompiledRuleTable>,
    /// `(pack_id, doc)` provenance of each winning rule table.
    pub rule_table_sources: BTreeMap<String, (PackId, String)>,
    /// Compiled declarative hooks across all mounted packs.
    pub hooks: Vec<CompiledHook>,
    /// Compiled declarative subsystem providers across all mounted packs.
    pub providers: Vec<CompiledProvider>,
    /// Compiled sandboxed `kit-wasm` subsystem providers across all mounted packs.
    pub wasm_providers: Vec<CompiledWasmProvider>,
    /// Compiled declarative scripts by script id.
    pub scripts: BTreeMap<String, CompiledScript>,
}

impl CompiledRules {
    /// Whether no formulas, rule tables, hooks, providers, WASM providers, or
    /// scripts were defined by any mounted pack.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.formulas.is_empty()
            && self.rule_tables.is_empty()
            && self.hooks.is_empty()
            && self.providers.is_empty()
            && self.wasm_providers.is_empty()
            && self.scripts.is_empty()
    }
}

/// Builds PSIV's canonical `kit-expr` [`FormulaCatalog`].
#[must_use]
pub fn psiv_formula_catalog() -> FormulaCatalog {
    let mut catalog = FormulaCatalog::new();
    let damage_sig = Signature::new(ValTy::Int)
        .param("attack", ValTy::Int)
        .param("defence", ValTy::Int)
        .param("element_factor", ValTy::Int)
        .param("bonus", ValTy::Int)
        .param("roll_sum", ValTy::Int)
        .param("default_damage", ValTy::Int);
    catalog.register(
        FORMULA_PHYSICAL_DAMAGE,
        damage_sig.clone(),
        HostRegistry::new(),
    );
    catalog.register(FORMULA_TECH_DAMAGE, damage_sig, HostRegistry::new());
    catalog.register(
        FORMULA_HEALING,
        Signature::new(ValTy::Int)
            .param("power_stat", ValTy::Int)
            .param("power_byte", ValTy::Int)
            .param("roll_sum", ValTy::Int)
            .param("default_heal", ValTy::Int),
        HostRegistry::new(),
    );
    catalog.register(
        FORMULA_HIT_CHANCE,
        Signature::new(ValTy::Int)
            .param("actor", ValTy::Int)
            .param("target", ValTy::Int)
            .param("scale", ValTy::Int)
            .param("miss_le", ValTy::Int)
            .param("crit_gt", ValTy::Int)
            .param("roll", ValTy::Int)
            .param("default_verdict", ValTy::Int),
        HostRegistry::new(),
    );
    catalog.register(
        FORMULA_ESCAPE_CHANCE,
        Signature::new(ValTy::Bool)
            .param("party_agility", ValTy::Int)
            .param("run_chance", ValTy::Int)
            .param("roll", ValTy::Int)
            .param("default_escaped", ValTy::Bool),
        HostRegistry::new(),
    );
    catalog.register(
        FORMULA_VICTORY_EXP,
        Signature::new(ValTy::Int)
            .param("total_exp", ValTy::Int)
            .param("living_count", ValTy::Int)
            .param("is_vehicle", ValTy::Bool)
            .param("default_each", ValTy::Int),
        HostRegistry::new(),
    );
    catalog.register(
        FORMULA_VICTORY_MESETA,
        Signature::new(ValTy::Int)
            .param("base_meseta", ValTy::Int)
            .param("living_count", ValTy::Int)
            .param("is_vehicle", ValTy::Bool),
        HostRegistry::new(),
    );
    catalog
}

/// Returns the typed signature for each declared PSIV rule-table slot.
#[must_use]
pub fn psiv_rule_table_signatures() -> BTreeMap<&'static str, Signature> {
    let mut map = BTreeMap::new();
    map.insert(
        RULE_TABLE_DAMAGE_MODIFIERS,
        Signature::new(ValTy::Int)
            .param("attack", ValTy::Int)
            .param("defence", ValTy::Int)
            .param("element_factor", ValTy::Int)
            .param("bonus", ValTy::Int)
            .param("roll_sum", ValTy::Int)
            .param("damage", ValTy::Int),
    );
    map.insert(
        RULE_TABLE_REWARD_BONUS,
        Signature::new(ValTy::Int)
            .param("total_exp", ValTy::Int)
            .param("living_count", ValTy::Int)
            .param("base_meseta", ValTy::Int)
            .param("is_vehicle", ValTy::Bool),
    );
    map
}

/// Typed `kit-expr` input signature for a hook point's `when` predicate (with
/// return type `ret`).
#[must_use]
pub fn hook_signature(hook: &str, ret: ValTy) -> Option<Signature> {
    match hook {
        HOOK_BATTLE_START => Some(
            Signature::new(ret)
                .param("formation_id", ValTy::Int)
                .param("enemy_count", ValTy::Int)
                .param("party_count", ValTy::Int)
                .param("is_boss", ValTy::Bool),
        ),
        HOOK_BATTLE_DAMAGE => Some(
            Signature::new(ret)
                .param("attack", ValTy::Int)
                .param("defence", ValTy::Int)
                .param("element_factor", ValTy::Int)
                .param("bonus", ValTy::Int)
                .param("roll_sum", ValTy::Int)
                .param("default_damage", ValTy::Int),
        ),
        HOOK_BATTLE_VICTORY => Some(
            Signature::new(ret)
                .param("total_exp", ValTy::Int)
                .param("living_count", ValTy::Int)
                .param("base_meseta", ValTy::Int)
                .param("resolved_meseta", ValTy::Int)
                .param("is_vehicle", ValTy::Bool),
        ),
        HOOK_FIELD_MAP_ENTER => Some(
            Signature::new(ret)
                .param("map_id", ValTy::Int)
                .param("spawn_index", ValTy::Int),
        ),
        HOOK_FIELD_TICK => Some(
            Signature::new(ret)
                .param("map_id", ValTy::Int)
                .param("tick_count", ValTy::Int)
                .param("meseta", ValTy::Int),
        ),
        _ => None,
    }
}

/// Typed `kit-expr` signature for a subsystem provider slot.
#[must_use]
pub fn provider_signature(slot: &str) -> Option<Signature> {
    match slot {
        PROVIDER_BATTLE_DAMAGE => Some(
            Signature::new(ValTy::Int)
                .param("attack", ValTy::Int)
                .param("defence", ValTy::Int)
                .param("element_factor", ValTy::Int)
                .param("bonus", ValTy::Int)
                .param("roll_sum", ValTy::Int)
                .param("default_damage", ValTy::Int),
        ),
        PROVIDER_BATTLE_REWARDS => Some(
            Signature::new(ValTy::Int)
                .param("base_meseta", ValTy::Int)
                .param("living_count", ValTy::Int)
                .param("is_vehicle", ValTy::Bool),
        ),
        PROVIDER_BATTLE_AI => Some(
            Signature::new(ValTy::Int)
                .param("enemy_slot", ValTy::Int)
                .param("living_count", ValTy::Int)
                .param("round", ValTy::Int)
                .param("default_index", ValTy::Int),
        ),
        _ => None,
    }
}

/// Typed signature for `DeclarativeScriptStep::EvalSetVar`.
#[must_use]
pub fn script_eval_var_signature() -> Signature {
    Signature::new(ValTy::Int).param("current", ValTy::Int)
}

/// Typed 0-argument signature for [`HookPhaseWire::Register`] startup predicates.
#[must_use]
pub fn register_hook_signature() -> Signature {
    Signature::new(ValTy::Bool)
}
