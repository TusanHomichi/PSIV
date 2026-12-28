//! Unit & integration tests for PSIV's Phase 1 (`kit-expr`) + Phase 2
//! (`kit-runtime`, `kit-script`, `kit-state`) mod runtime adoption.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use kit_pack::PackId;
use kit_runtime::{
    CapabilitySet, HookId, HookMeta, HookPhase, PackOrderGraph, ProviderSlotId, ProviderSource,
};
use psiv_core::battle::{
    BattleEvent, Command, DamageDecision, FighterId, Outcome, RoundOrders, Verdict,
};
use psiv_core::{GameState, Input, StepFrames};
use psiv_data::mods::{
    CAP_SIM_BATTLE, CAP_SIM_SCRIPT, CAP_SIM_STATE, CAP_SIM_WORLD, CompiledRules,
    FORMULA_ESCAPE_CHANCE, FORMULA_HEALING, FORMULA_HIT_CHANCE, FORMULA_PHYSICAL_DAMAGE,
    FORMULA_TECH_DAMAGE, FORMULA_VICTORY_EXP, FORMULA_VICTORY_MESETA, HOOK_BATTLE_DAMAGE,
    HOOK_BATTLE_START, HOOK_BATTLE_VICTORY, HOOK_FIELD_TICK, ModCatalog, PROVIDER_BATTLE_AI,
    PROVIDER_BATTLE_DAMAGE, PROVIDER_BATTLE_REWARDS, RULE_TABLE_DAMAGE_MODIFIERS,
    RULE_TABLE_REWARD_BONUS, Selection, init_mod_dir, psiv_formula_catalog,
};
use psiv_data::{BattleFiles, GameData, ModSettings};
use serde_json::json;

use super::{HookContextError, HookPayload, PsivModCommand, PsivModRuntime, PsivProvider};
use crate::{Pad, Runtime, RuntimeEvent, SaveStore, Session};

fn battle_cap_set() -> BTreeSet<String> {
    BTreeSet::from([CAP_SIM_BATTLE.to_owned()])
}

fn sources_for<'a>(
    pack: &PackId,
    slots: impl IntoIterator<Item = &'a str>,
) -> BTreeMap<String, (PackId, String)> {
    slots
        .into_iter()
        .map(|s| (s.to_owned(), (pack.clone(), "rules/test.json".to_owned())))
        .collect()
}

fn sandbox_runtime_with_battles() -> (Runtime, u16) {
    let pack = psiv_testkit::sandbox_pack();
    let data = Arc::new(GameData::load(&pack).unwrap());
    let mut battles = BattleFiles::load(&pack).unwrap();
    let mut boss = battles.formations.formations[0].clone();
    boss.event_battle_index = Some(1);
    boss.id = None;
    battles.formations.boss_formations.push(boss);
    let start = data.manifest().game_start.as_ref().unwrap();
    let mut rt = Runtime::new(
        Arc::clone(&data),
        start.map.id,
        psiv_core::Cell::new(start.x_cell as u16, start.y_cell as u16),
        psiv_core::Direction::Down,
        StepFrames::default(),
    )
    .unwrap();
    rt.enable_battles(&battles).unwrap();
    let formation_id = battles.formations.formations[0].id.unwrap();
    (rt, formation_id)
}

#[test]
fn vanilla_unmodified_battle_is_bit_identical_with_inert_mod_runtime() {
    let (mut rt1, formation_id) = sandbox_runtime_with_battles();
    let (mut rt2, _) = sandbox_runtime_with_battles();
    assert!(!rt1.mod_runtime().is_active());
    assert!(!rt1.mod_runtime().has_battle_overrides());

    let party1 = rt1.battle_party();
    let party2 = rt2.battle_party();
    let start1 = rt1.start_battle(formation_id, party1).unwrap();
    let start2 = rt2.start_battle(formation_id, party2).unwrap();
    assert_eq!(start1, start2);

    let orders = RoundOrders::Commands(vec![Command::Attack, Command::Attack]);
    let seed_before = rt1.rng_seed();
    let ev1 = rt1.battle_round(&orders).unwrap();
    let ev2 = rt2.battle_round(&orders).unwrap();
    assert_eq!(ev1, ev2);
    assert_eq!(rt1.rng_seed(), rt2.rng_seed());
    // Independent golden expectations so both sides cannot drift silently.
    assert_eq!(seed_before, 0x9536_365B);
    assert_eq!(rt1.rng_seed(), 0x52E1_B493);
    assert_eq!(start1.len(), 1);
    assert_eq!(ev1.len(), 6);
    let damages: Vec<(u8, Option<u16>)> = ev1
        .iter()
        .filter_map(|e| match e {
            BattleEvent::Resolved { actor, damage, .. } => Some((actor.get(), *damage)),
            _ => None,
        })
        .collect();
    assert_eq!(damages, vec![(1, Some(18)), (6, Some(1))]);
}

#[test]
fn kit_expr_formula_override_and_eval_error_fallback_preserve_rng() {
    let (mut rt_vanilla, formation_id) = sandbox_runtime_with_battles();
    let (mut rt_mod, _) = sandbox_runtime_with_battles();
    let (mut rt_err, _) = sandbox_runtime_with_battles();

    // Formula setting physical damage to exact 3 (non-lethal so the same turns
    // execute) and hit verdict to guaranteed Normal (1).
    let mut overrides = BTreeMap::new();
    overrides.insert(FORMULA_PHYSICAL_DAMAGE.to_owned(), "3".to_owned());
    overrides.insert(FORMULA_HIT_CHANCE.to_owned(), "1".to_owned());
    let formulas = psiv_formula_catalog()
        .compile_overrides(&overrides, &kit_expr::CompileLimits::default())
        .unwrap();
    let base_pack = PackId::new("base").unwrap();
    let rules = CompiledRules {
        layer_packs: vec![base_pack.clone()],
        layer_capabilities: vec![battle_cap_set()],
        formulas,
        formula_sources: sources_for(&base_pack, [FORMULA_PHYSICAL_DAMAGE, FORMULA_HIT_CHANCE]),
        ..CompiledRules::default()
    };
    rt_mod.install_mod_rules(&rules).unwrap();
    assert!(rt_mod.mod_runtime().has_battle_overrides());

    // Formula dividing by zero must record a bounded diagnostic and fall back
    // to exact retail damage without panicking or mutating RNG.
    let mut err_overrides = BTreeMap::new();
    err_overrides.insert(FORMULA_PHYSICAL_DAMAGE.to_owned(), "1 / 0".to_owned());
    let err_formulas = psiv_formula_catalog()
        .compile_overrides(&err_overrides, &kit_expr::CompileLimits::default())
        .unwrap();
    let err_rules = CompiledRules {
        layer_packs: vec![base_pack.clone()],
        layer_capabilities: vec![battle_cap_set()],
        formulas: err_formulas,
        formula_sources: sources_for(&base_pack, [FORMULA_PHYSICAL_DAMAGE]),
        ..CompiledRules::default()
    };
    rt_err.install_mod_rules(&err_rules).unwrap();

    let party_v = rt_vanilla.battle_party();
    let party_m = rt_mod.battle_party();
    let party_e = rt_err.battle_party();
    rt_vanilla.start_battle(formation_id, party_v).unwrap();
    rt_mod.start_battle(formation_id, party_m).unwrap();
    rt_err.start_battle(formation_id, party_e).unwrap();

    let orders = RoundOrders::Commands(vec![Command::Attack, Command::Defend]);
    let ev_v = rt_vanilla.battle_round(&orders).unwrap();
    let ev_m = rt_mod.battle_round(&orders).unwrap();
    let ev_e = rt_err.battle_round(&orders).unwrap();

    assert_eq!(
        rt_mod.rng_seed(),
        rt_vanilla.rng_seed(),
        "formula override must not alter retail RNG draws"
    );
    assert!(
        ev_m.iter().any(|e| matches!(
            e,
            BattleEvent::Resolved {
                damage: Some(3),
                ..
            }
        )),
        "expected 3 damage from formula override, got: {ev_m:?}"
    );
    assert_eq!(ev_e, ev_v, "eval error must fall back cleanly to retail");
    assert_eq!(rt_err.rng_seed(), rt_vanilla.rng_seed());
    assert!(
        !rt_err.mod_runtime().diagnostics().is_empty(),
        "eval error must record a runtime diagnostic"
    );
}

#[test]
fn all_formula_slots_and_rule_tables_evaluate_through_battle_adapter() {
    let mut overrides = BTreeMap::new();
    overrides.insert(
        FORMULA_PHYSICAL_DAMAGE.to_owned(),
        "default_damage + 10".to_owned(),
    );
    overrides.insert(
        FORMULA_TECH_DAMAGE.to_owned(),
        "default_damage + 20".to_owned(),
    );
    overrides.insert(FORMULA_HEALING.to_owned(), "default_heal + 15".to_owned());
    overrides.insert(FORMULA_HIT_CHANCE.to_owned(), "2".to_owned());
    overrides.insert(FORMULA_ESCAPE_CHANCE.to_owned(), "true".to_owned());
    overrides.insert(
        FORMULA_VICTORY_EXP.to_owned(),
        "default_each * 3".to_owned(),
    );
    overrides.insert(
        FORMULA_VICTORY_MESETA.to_owned(),
        "base_meseta * 2".to_owned(),
    );

    let formulas = psiv_formula_catalog()
        .compile_overrides(&overrides, &kit_expr::CompileLimits::default())
        .unwrap();
    let sigs = psiv_data::mods::psiv_rule_table_signatures();
    let dmg_table = kit_expr::CompiledRuleTable::compile(
        &[kit_expr::RuleEntry {
            id: Some("boost".to_owned()),
            priority: 10,
            when: Some("damage >= 15".to_owned()),
            value: "damage + 5".to_owned(),
        }],
        sigs.get(RULE_TABLE_DAMAGE_MODIFIERS).unwrap(),
        &kit_expr::HostRegistry::new(),
        &kit_expr::CompileLimits::default(),
    )
    .unwrap();
    let reward_table = kit_expr::CompiledRuleTable::compile(
        &[kit_expr::RuleEntry {
            id: Some("bonus".to_owned()),
            priority: 10,
            when: None,
            value: "25".to_owned(),
        }],
        sigs.get(RULE_TABLE_REWARD_BONUS).unwrap(),
        &kit_expr::HostRegistry::new(),
        &kit_expr::CompileLimits::default(),
    )
    .unwrap();

    let mut rule_tables = BTreeMap::new();
    rule_tables.insert(RULE_TABLE_DAMAGE_MODIFIERS.to_owned(), dmg_table);
    rule_tables.insert(RULE_TABLE_REWARD_BONUS.to_owned(), reward_table);

    let base_pack = PackId::new("base").unwrap();
    let rules = CompiledRules {
        layer_packs: vec![base_pack.clone()],
        layer_capabilities: vec![battle_cap_set()],
        formula_sources: sources_for(
            &base_pack,
            [
                FORMULA_PHYSICAL_DAMAGE,
                FORMULA_TECH_DAMAGE,
                FORMULA_HEALING,
                FORMULA_HIT_CHANCE,
                FORMULA_ESCAPE_CHANCE,
                FORMULA_VICTORY_EXP,
                FORMULA_VICTORY_MESETA,
            ],
        ),
        rule_table_sources: sources_for(
            &base_pack,
            [RULE_TABLE_DAMAGE_MODIFIERS, RULE_TABLE_REWARD_BONUS],
        ),
        formulas,
        rule_tables,
        ..CompiledRules::default()
    };
    let mut rt = PsivModRuntime::from_compiled_rules(&rules).unwrap();
    let mut adapter = rt.battle_adapter();
    use psiv_core::battle::BattleFormulaHooks as _;

    // 10 + 10 = 20 (>= 15) -> +5 from rule table = 25
    assert_eq!(
        adapter.physical_damage(30, 10, 4, 0, 10, 10),
        DamageDecision::Apply(25)
    );
    // 10 + 20 = 30 (>= 15) -> +5 from rule table = 35
    assert_eq!(
        adapter.tech_damage(30, 10, 4, 0, 10, 10),
        DamageDecision::Apply(35)
    );
    assert_eq!(adapter.healing(20, 10, 10, 30), 45);
    assert_eq!(
        adapter.hit_chance(10, 10, 2, 8, 0x74, 0, Verdict::Miss),
        Verdict::Critical
    );
    assert!(adapter.escape_chance(10, 99, 0, false));
    assert_eq!(adapter.victory_exp(100, 2, false, 50), 150);
    // 100 * 2 + 25 bonus = 225
    assert_eq!(adapter.victory_meseta(100, 80, 2, false), 225);
}

#[test]
fn five_phase_hooks_sealed_context_cancellation_capabilities_and_atomic_rollback() {
    let base = PackId::new("base").unwrap();
    let mod_a = PackId::new("mod.a").unwrap();
    let mod_b = PackId::new("mod.b").unwrap();
    let order =
        PackOrderGraph::from_layers(vec![base, mod_a.clone(), mod_b.clone()], &[(2, 1)]).unwrap();

    let mut caps_a = CapabilitySet::new();
    caps_a.insert(CAP_SIM_STATE);
    caps_a.insert(CAP_SIM_BATTLE);
    let caps_b = CapabilitySet::new(); // No CAP_SIM_STATE!

    let log: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let mut builder = PsivModRuntime::builder(order, vec![CapabilitySet::new(), caps_a, caps_b]);

    let tick_id = HookId::new(HOOK_FIELD_TICK).unwrap();
    let dmg_id = HookId::new(HOOK_BATTLE_DAMAGE).unwrap();

    // Register phase runs on reset.
    {
        let log = Arc::clone(&log);
        builder.register_hook(
            tick_id.clone(),
            HookMeta {
                layer: 1,
                pack: mod_a.clone(),
                handler_id: "reg".into(),
                phase: HookPhase::Register,
                priority: 0,
            },
            Arc::new(move |_, ctx| {
                log.lock().unwrap().push("register".into());
                ctx.emit(PsivModCommand::SetFlag {
                    key: "mod.a:registered".into(),
                    value: true,
                })
                .map_err(|e| e.to_string())
            }),
        );
    }

    // Observe phase refuses emit and cancel strictly.
    {
        let log = Arc::clone(&log);
        builder.register_hook(
            tick_id.clone(),
            HookMeta {
                layer: 1,
                pack: mod_a.clone(),
                handler_id: "obs".into(),
                phase: HookPhase::Observe,
                priority: 0,
            },
            Arc::new(move |_, ctx| {
                log.lock().unwrap().push("observe".into());
                assert_eq!(
                    ctx.emit(PsivModCommand::SetFlag {
                        key: "mod.a:bad".into(),
                        value: true,
                    }),
                    Err(HookContextError::ObserveReadOnly)
                );
                assert_eq!(ctx.cancel(), Err(HookContextError::CancelOnlyInBefore));
                Ok(())
            }),
        );
    }

    // Before handler in mod.a emits a valid command and then errors -> atomic rollback!
    builder.register_hook(
        tick_id.clone(),
        HookMeta {
            layer: 1,
            pack: mod_a.clone(),
            handler_id: "faulty".into(),
            phase: HookPhase::Before,
            priority: 10,
        },
        Arc::new(|_, ctx| {
            ctx.emit(PsivModCommand::SetFlag {
                key: "mod.a:rolled_back".into(),
                value: true,
            })
            .unwrap();
            Err("simulated handler fault".into())
        }),
    );

    // After handler in mod.a writes its own namespace, fails on foreign namespace.
    {
        let log = Arc::clone(&log);
        builder.register_hook(
            tick_id.clone(),
            HookMeta {
                layer: 1,
                pack: mod_a.clone(),
                handler_id: "after_ok".into(),
                phase: HookPhase::After,
                priority: 0,
            },
            Arc::new(move |_, ctx| {
                log.lock().unwrap().push("after".into());
                let foreign = ctx.emit(PsivModCommand::SetFlag {
                    key: "mod.b:stolen".into(),
                    value: true,
                });
                assert!(foreign.is_err());
                ctx.emit(PsivModCommand::SetVar {
                    key: "mod.a:ticks".into(),
                    value: 42,
                })
                .map_err(|e| e.to_string())
            }),
        );
    }

    // Handler in mod.b lacks CAP_SIM_STATE -> denied.
    builder.register_hook(
        tick_id,
        HookMeta {
            layer: 2,
            pack: mod_b,
            handler_id: "no_cap".into(),
            phase: HookPhase::After,
            priority: -1,
        },
        Arc::new(|_, ctx| {
            ctx.emit(PsivModCommand::SetFlag {
                key: "mod.b:denied".into(),
                value: true,
            })
            .map_err(|e| e.to_string())
        }),
    );

    // Before hook on battle.damage cancels damage cleanly.
    builder.register_hook(
        dmg_id,
        HookMeta {
            layer: 1,
            pack: mod_a,
            handler_id: "veto".into(),
            phase: HookPhase::Before,
            priority: 5,
        },
        Arc::new(|_, ctx| ctx.cancel().map_err(|e| e.to_string())),
    );

    let mut rt = builder.build().unwrap();
    let mut game = GameState::new();
    rt.reset_transient_state();
    rt.flush_commands(&mut game);
    assert!(game.mod_state().flag("mod.a:registered"));

    rt.tick_field(0x10, 1, &mut game);
    assert!(!game.mod_state().flag("mod.a:rolled_back"));
    assert_eq!(game.mod_state().var("mod.a:ticks"), 42);
    assert!(!game.mod_state().flag("mod.b:denied"));
    assert!(!game.mod_state().flag("mod.b:stolen"));
    assert_eq!(*log.lock().unwrap(), vec!["register", "after", "observe"]);

    use psiv_core::battle::BattleFormulaHooks as _;
    assert_eq!(
        rt.battle_adapter().physical_damage(50, 10, 4, 0, 10, 40),
        DamageDecision::Cancelled
    );
}

#[test]
fn provider_registry_replaces_damage_rewards_and_ai_and_rejects_unordered_conflicts() {
    let base = PackId::new("base").unwrap();
    let a = PackId::new("pack.a").unwrap();
    let b = PackId::new("pack.b").unwrap();

    let mut battle_caps = CapabilitySet::new();
    battle_caps.insert(CAP_SIM_BATTLE);

    let unordered =
        PackOrderGraph::from_layers(vec![base.clone(), a.clone(), b.clone()], &[]).unwrap();
    let mut bad = PsivModRuntime::builder(
        unordered,
        vec![
            CapabilitySet::new(),
            battle_caps.clone(),
            battle_caps.clone(),
        ],
    );
    let dmg_slot = ProviderSlotId::new(PROVIDER_BATTLE_DAMAGE).unwrap();
    bad.register_provider(
        dmg_slot.clone(),
        ProviderSource {
            layer: 1,
            pack: a.clone(),
            provider_id: "p1".into(),
        },
        PsivProvider::DamageCallback(Arc::new(|_, _, _, _, _, _| 10)),
    );
    bad.register_provider(
        dmg_slot.clone(),
        ProviderSource {
            layer: 2,
            pack: b.clone(),
            provider_id: "p2".into(),
        },
        PsivProvider::DamageCallback(Arc::new(|_, _, _, _, _, _| 20)),
    );
    assert!(bad.build().is_err());

    let ordered = PackOrderGraph::from_layers(vec![base, a.clone(), b.clone()], &[(2, 1)]).unwrap();
    let mut good = PsivModRuntime::builder(
        ordered,
        vec![CapabilitySet::new(), battle_caps.clone(), battle_caps],
    );
    good.register_provider(
        dmg_slot,
        ProviderSource {
            layer: 1,
            pack: a,
            provider_id: "p1".into(),
        },
        PsivProvider::DamageCallback(Arc::new(|_, _, _, _, _, _| 10)),
    );
    good.register_provider(
        ProviderSlotId::new(PROVIDER_BATTLE_DAMAGE).unwrap(),
        ProviderSource {
            layer: 2,
            pack: b.clone(),
            provider_id: "p2".into(),
        },
        PsivProvider::DamageCallback(Arc::new(|_, _, _, _, _, _| 88)),
    );
    good.register_provider(
        ProviderSlotId::new(PROVIDER_BATTLE_REWARDS).unwrap(),
        ProviderSource {
            layer: 2,
            pack: b.clone(),
            provider_id: "r1".into(),
        },
        PsivProvider::RewardsCallback(Arc::new(|base_m, _, _| base_m + 500)),
    );
    good.register_provider(
        ProviderSlotId::new(PROVIDER_BATTLE_AI).unwrap(),
        ProviderSource {
            layer: 2,
            pack: b,
            provider_id: "ai1".into(),
        },
        PsivProvider::AiCallback(Arc::new(|_, living, _, _| living.saturating_sub(1))),
    );

    let mut rt = good.build().unwrap();
    let mut adapter = rt.battle_adapter();
    use psiv_core::battle::BattleFormulaHooks as _;
    assert_eq!(
        adapter.physical_damage(30, 10, 4, 0, 10, 15),
        DamageDecision::Apply(88)
    );
    assert_eq!(adapter.victory_meseta(100, 50, 2, false), 600);
    assert_eq!(adapter.enemy_target(0, 3, 1, 0), 2);
}

#[test]
fn end_to_end_rules_scripts_paired_save_and_transient_reset_before_map_init() {
    let scratch = psiv_testkit::scratch_dir("psiv-phase12-e2e");
    let sandbox = psiv_testkit::sandbox_pack();
    let mods_dir = scratch.join("mods");
    let save_dir = scratch.join("saves");
    std::fs::create_dir_all(&mods_dir).unwrap();

    let mod_dir = mods_dir.join("questmod");
    init_mod_dir(
        &mod_dir,
        &json!({
            "schema_version": 1,
            "id": "questmod",
            "name": "Quest Mod",
            "version": "1.0.0",
            "kind": "overlay",
            "capabilities": [CAP_SIM_BATTLE, CAP_SIM_STATE, CAP_SIM_WORLD, CAP_SIM_SCRIPT]
        }),
    )
    .unwrap();
    let rules_path = mod_dir.join("patches/rules/quest.json");
    std::fs::create_dir_all(rules_path.parent().unwrap()).unwrap();
    std::fs::write(
        &rules_path,
        serde_json::to_string_pretty(&json!({
            "formulas": {
                "battle.physical_damage": "default_damage + 12"
            },
            "hooks": {
                "enter_flag": {
                    "hook": "field.map_enter",
                    "phase": "after",
                    "commands": [
                        { "op": "add_var", "key": "questmod:map_enters", "delta": 1 }
                    ]
                }
            },
            "scripts": {
                "ticker": {
                    "autostart": true,
                    "steps": [
                        { "op": "set_var", "key": "questmod:counter", "value": 10 },
                        { "op": "wait_frames", "frames": 2 },
                        { "op": "eval_set_var", "key": "questmod:counter", "expr": "current * 3 + 1" },
                        { "op": "grant_meseta", "amount": 250 },
                        { "op": "emit_signal", "signal": "done", "payload": 1 }
                    ]
                },
                "waiter": {
                    "autostart": true,
                    "steps": [
                        { "op": "wait_signal", "signal": "done" },
                        { "op": "set_flag", "key": "questmod:signal_received", "flag": true }
                    ]
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let catalog = ModCatalog::scan(&sandbox, &Selection::Folder(mods_dir)).unwrap();
    let settings = ModSettings {
        root: None,
        entries: vec![kit_pack::ModEntry {
            id: PackId::new("questmod").unwrap(),
            enabled: true,
        }],
    };
    let plan = catalog.plan(&settings);
    let (overlay, validated) = catalog.load_validated(&plan).unwrap();
    let store = SaveStore::new(&save_dir);

    let mut session = Session::start(validated.game_data.clone())
        .with_battles(validated.battle_files.clone().unwrap())
        .with_saves(store.clone())
        .with_mod_rules(overlay.compiled_rules().clone())
        .field()
        .unwrap();

    // `field.map_enter` ran at startup and both autostart coroutines spawned.
    assert_eq!(session.runtime().mod_state().var("questmod:map_enters"), 1);
    assert_eq!(session.runtime().mod_runtime().active_coroutines(), 2);

    // Tick 1: ticker sets counter=10 and suspends for 2 frames.
    let _ = session.frame(Pad::NEUTRAL);
    assert_eq!(session.runtime().mod_state().var("questmod:counter"), 10);
    assert!(
        !session
            .runtime()
            .mod_state()
            .flag("questmod:signal_received")
    );

    // Tick 2..5: ticker finishes wait, evaluates 10 * 3 + 1 = 31, grants 250 meseta,
    // emits signal "done" waking waiter which sets flag.
    let money_before = session.runtime().game().money();
    for _ in 0..4 {
        let _ = session.frame(Pad::NEUTRAL);
    }
    assert_eq!(session.runtime().mod_state().var("questmod:counter"), 31);
    assert!(
        session
            .runtime()
            .mod_state()
            .flag("questmod:signal_received")
    );
    assert_eq!(session.runtime().game().money(), money_before + 250);
    assert_eq!(session.runtime().mod_runtime().active_coroutines(), 0);

    // Persist structured module state alongside flags/vars using paired kit-state save.
    let mut rt_save = Runtime::new(
        validated.game_data.clone(),
        session.runtime().map_id().0,
        session.runtime().state().cell(),
        session.runtime().state().facing(),
        StepFrames::default(),
    )
    .unwrap();
    rt_save.install_mod_rules(overlay.compiled_rules()).unwrap();
    rt_save
        .mod_state_mut()
        .set_var("questmod:counter", 31)
        .unwrap();
    rt_save
        .set_mod_module_state(
            PackId::new("questmod").unwrap(),
            2,
            json!({ "stage": "boss_unlocked", "kills": 7 }),
        )
        .unwrap();
    rt_save.save_slot(&save_dir, 0).unwrap();

    // Loading the save via Session::start().continue_slot() restores flags/vars/modules
    // AND resets transient runtime state (fresh autostart coroutines) BEFORE map init.
    let loaded = Session::start(validated.game_data)
        .with_battles(validated.battle_files.unwrap())
        .with_saves(store)
        .with_mod_rules(overlay.compiled_rules().clone())
        .continue_slot(0)
        .unwrap();
    assert_eq!(loaded.runtime().mod_state().var("questmod:counter"), 31);
    assert_eq!(loaded.runtime().mod_state().var("questmod:map_enters"), 2);
    assert_eq!(loaded.runtime().mod_runtime().active_coroutines(), 2);
    let mod_entry = loaded
        .runtime()
        .mod_runtime()
        .modules()
        .get(&PackId::new("questmod").unwrap())
        .expect("module state persisted across paired save/load");
    assert_eq!(mod_entry.schema_version, 2);
    assert_eq!(mod_entry.state["stage"], "boss_unlocked");

    let _ = rt_save.tick(Input::Neutral);
    let _ = std::fs::remove_dir_all(&scratch);
}

#[test]
fn kit_script_mixed_owner_isolation_prevents_cross_pack_state_writes() {
    let base = PackId::new("base").unwrap();
    let alpha = PackId::new("alpha").unwrap();
    let beta = PackId::new("beta").unwrap();
    let order = PackOrderGraph::from_layers(vec![base, alpha.clone(), beta], &[]).unwrap();

    let mut caps_alpha = CapabilitySet::new();
    caps_alpha.insert(CAP_SIM_STATE);
    caps_alpha.insert(CAP_SIM_SCRIPT);
    let mut caps_beta = CapabilitySet::new();
    caps_beta.insert(CAP_SIM_STATE);

    let program = Arc::new(kit_script::ScriptProgram {
        local_count: 0,
        code: vec![
            kit_script::Instr::Push(kit_script::ScriptVal::Bool(true)),
            kit_script::Instr::WriteFlag("beta:secret".to_owned()),
            kit_script::Instr::Push(kit_script::ScriptVal::Unit),
            kit_script::Instr::Return,
        ],
        exprs: Vec::new(),
    });

    let mut builder =
        PsivModRuntime::builder(order, vec![CapabilitySet::new(), caps_alpha, caps_beta]);
    builder.register_script("steal", 1, alpha, true, program);
    let mut rt = builder.build().unwrap();
    let mut game = GameState::new();
    rt.reset_transient_state();
    rt.tick_field(0x10, 1, &mut game);

    assert!(
        !game.mod_state().flag("beta:secret"),
        "alpha coroutine must never write beta's namespace"
    );
    assert!(
        rt.diagnostics()
            .iter()
            .any(|d| d.contains("cannot write foreign state key")),
        "expected foreign namespace diagnostic, got: {:?}",
        rt.diagnostics()
    );
    assert_eq!(
        rt.active_coroutines(),
        0,
        "faulted coroutine must be reaped"
    );
}

#[test]
fn runtime_battle_round_applies_mod_rules_and_flushes_battle_hooks() {
    let (mut rt, formation_id) = sandbox_runtime_with_battles();

    let pack_a = PackId::new("battlemod").unwrap();
    let order =
        PackOrderGraph::from_layers(vec![PackId::new("base").unwrap(), pack_a.clone()], &[])
            .unwrap();
    let mut caps = CapabilitySet::new();
    caps.insert(CAP_SIM_STATE);
    caps.insert(CAP_SIM_BATTLE);
    let mut builder = PsivModRuntime::builder(order, vec![CapabilitySet::new(), caps]);
    builder.register_hook(
        HookId::new("battle.start").unwrap(),
        HookMeta {
            layer: 1,
            pack: pack_a.clone(),
            handler_id: "mark_start".into(),
            phase: HookPhase::After,
            priority: 0,
        },
        Arc::new(|_, ctx| {
            ctx.emit(PsivModCommand::SetFlag {
                key: "battlemod:started".into(),
                value: true,
            })
            .map_err(|e| e.to_string())
        }),
    );
    builder.register_provider(
        ProviderSlotId::new(PROVIDER_BATTLE_DAMAGE).unwrap(),
        ProviderSource {
            layer: 1,
            pack: pack_a,
            provider_id: "fixed_dmg".into(),
        },
        PsivProvider::DamageCallback(Arc::new(|_, _, _, _, _, _| 99)),
    );
    let mod_rt = builder.build().unwrap();
    rt.install_custom_mod_runtime(mod_rt);

    let party = rt.battle_party();
    let _ = rt.start_battle(formation_id, party).unwrap();
    assert!(rt.mod_state().flag("battlemod:started"));

    let enemy_id = FighterId::new(5).unwrap();
    let events = rt
        .battle_round(&RoundOrders::Commands(vec![
            Command::AttackTarget(enemy_id),
            Command::Defend,
        ]))
        .unwrap();
    for ev in &events {
        if let BattleEvent::Resolved {
            actor,
            damage: Some(amount),
            ..
        } = ev
            && actor.get() == 1
        {
            assert_eq!(*amount, 99);
        }
    }
}

mod battle_hooks;
mod round3_regressions;
mod scripts_and_saves;
mod wasm_providers;
