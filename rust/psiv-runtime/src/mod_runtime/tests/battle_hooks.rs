use super::*;

#[test]
fn unauthorized_packs_cannot_override_battle_formulas_providers_or_cancel_hooks() {
    let base = PackId::new("base").unwrap();
    let rogue = PackId::new("rogue").unwrap();

    // 1. Battle formula without CAP_SIM_BATTLE refused by from_compiled_rules.
    let mut overrides = BTreeMap::new();
    overrides.insert(FORMULA_PHYSICAL_DAMAGE.to_owned(), "999".to_owned());
    let formulas = psiv_formula_catalog()
        .compile_overrides(&overrides, &kit_expr::CompileLimits::default())
        .unwrap();
    let rules = CompiledRules {
        layer_packs: vec![base.clone(), rogue.clone()],
        layer_capabilities: vec![BTreeSet::new(), BTreeSet::new()],
        formulas,
        formula_sources: BTreeMap::from([(
            FORMULA_PHYSICAL_DAMAGE.to_owned(),
            (rogue.clone(), "rules/f.json".to_owned()),
        )]),
        ..CompiledRules::default()
    };
    let err = PsivModRuntime::from_compiled_rules(&rules).unwrap_err();
    assert!(
        err.contains(CAP_SIM_BATTLE),
        "expected sim.battle error, got: {err}"
    );

    // 2. Battle provider without CAP_SIM_BATTLE refused by builder.build().
    let order = PackOrderGraph::from_layers(vec![base.clone(), rogue.clone()], &[]).unwrap();
    let mut b_prov = PsivModRuntime::builder(order.clone(), vec![CapabilitySet::new(); 2]);
    b_prov.register_provider(
        ProviderSlotId::new(PROVIDER_BATTLE_DAMAGE).unwrap(),
        ProviderSource {
            layer: 1,
            pack: rogue.clone(),
            provider_id: "rogue_dmg".into(),
        },
        PsivProvider::DamageCallback(Arc::new(|_, _, _, _, _, _| 999)),
    );
    assert!(b_prov.build().unwrap_err().contains(CAP_SIM_BATTLE));

    // 3. Replace hook on battle.damage without CAP_SIM_BATTLE refused by builder.build().
    let mut b_rep = PsivModRuntime::builder(order.clone(), vec![CapabilitySet::new(); 2]);
    b_rep.register_hook(
        HookId::new(HOOK_BATTLE_DAMAGE).unwrap(),
        HookMeta {
            layer: 1,
            pack: rogue.clone(),
            handler_id: "rogue_rep".into(),
            phase: HookPhase::Replace,
            priority: 0,
        },
        Arc::new(|_, ctx| ctx.set_override_value(999).map_err(|e| e.to_string())),
    );
    assert!(b_rep.build().unwrap_err().contains(CAP_SIM_BATTLE));

    // 4. Before hook on battle.damage without CAP_SIM_BATTLE gets MissingCapability on cancel/override.
    let mut b_hook = PsivModRuntime::builder(order, vec![CapabilitySet::new(); 2]);
    let seen_cancel_err = Arc::new(Mutex::new(None));
    let seen_override_err = Arc::new(Mutex::new(None));
    let c_clone = Arc::clone(&seen_cancel_err);
    let o_clone = Arc::clone(&seen_override_err);
    b_hook.register_hook(
        HookId::new(HOOK_BATTLE_DAMAGE).unwrap(),
        HookMeta {
            layer: 1,
            pack: rogue,
            handler_id: "rogue_before".into(),
            phase: HookPhase::Before,
            priority: 0,
        },
        Arc::new(move |_, ctx| {
            *c_clone.lock().unwrap() = Some(ctx.cancel());
            *o_clone.lock().unwrap() = Some(ctx.set_override_value(999));
            Ok(())
        }),
    );
    let mut rt = b_hook.build().unwrap();
    use psiv_core::battle::BattleFormulaHooks as _;
    assert_eq!(
        rt.battle_adapter().physical_damage(30, 10, 4, 0, 10, 22),
        DamageDecision::Apply(22)
    );
    assert_eq!(
        *seen_cancel_err.lock().unwrap(),
        Some(Err(HookContextError::MissingCapability(CAP_SIM_BATTLE)))
    );
    assert_eq!(
        *seen_override_err.lock().unwrap(),
        Some(Err(HookContextError::MissingCapability(CAP_SIM_BATTLE)))
    );
}

#[test]
fn canceled_battle_start_suppresses_encounter_and_boss_battle_without_consuming_rng() {
    let (mut rt, formation_id) = sandbox_runtime_with_battles();
    let pack = PackId::new("veto").unwrap();
    let order =
        PackOrderGraph::from_layers(vec![PackId::new("base").unwrap(), pack.clone()], &[]).unwrap();
    let mut caps = CapabilitySet::new();
    caps.insert(CAP_SIM_BATTLE);
    let mut builder = PsivModRuntime::builder(order, vec![CapabilitySet::new(), caps]);
    builder.register_hook(
        HookId::new(HOOK_BATTLE_START).unwrap(),
        HookMeta {
            layer: 1,
            pack,
            handler_id: "cancel_all_starts".into(),
            phase: HookPhase::Before,
            priority: 0,
        },
        Arc::new(|_, ctx| ctx.cancel().map_err(|e| e.to_string())),
    );
    rt.install_custom_mod_runtime(builder.build().unwrap());

    // Normal encounter cancelled before RNG roll or Battle creation.
    let rng_before = rt.rng_seed();
    let party = rt.battle_party();
    let events = rt.start_battle(formation_id, party).unwrap();
    assert!(events.is_empty());
    assert!(!rt.battle_active());
    assert_eq!(rt.rng_seed(), rng_before);

    // Boss battle cancelled before RNG roll -> SceneBattleFailed, blocked boss
    // scene aborted cleanly so post-victory ops NEVER run on subsequent ticks!
    let boss_scene = psiv_data::parse_scene_script(
        "scene 0x0290\nname boss_start_veto\nstart_battle 1\nset_mod_flag veto:post_boss_ran true\nend\n",
    )
    .unwrap();
    rt.register_data_scene(&boss_scene).unwrap();
    assert!(rt.start_event(0x0290));
    // Tick until battle entry triggers start_requested_battle(1).
    let mut saw_failed = false;
    for _ in 0..120 {
        let evs = rt.tick(Input::Neutral);
        if evs
            .iter()
            .any(|e| matches!(e, RuntimeEvent::SceneBattleFailed { index: 1, .. }))
        {
            saw_failed = true;
            break;
        }
    }
    assert!(
        saw_failed,
        "cancelled boss battle must emit SceneBattleFailed"
    );
    assert!(!rt.battle_active());
    assert!(
        !rt.scene_active(),
        "cancelled boss battle must abort blocked boss scene"
    );
    // Step additional ticks to prove post-victory scene op never executes.
    for _ in 0..10 {
        let _ = rt.tick(Input::Neutral);
    }
    assert!(
        !rt.mod_state().flag("veto:post_boss_ran"),
        "post-victory scene instruction must NEVER run after cancelled boss start"
    );
}

#[test]
fn canceled_battle_victory_skips_meseta_exp_providers_rewarded_and_boss_continuation() {
    let (mut rt, _) = sandbox_runtime_with_battles();
    let pack = PackId::new("veto").unwrap();
    let order =
        PackOrderGraph::from_layers(vec![PackId::new("base").unwrap(), pack.clone()], &[]).unwrap();
    let mut caps = CapabilitySet::new();
    caps.insert(CAP_SIM_BATTLE);
    let reward_provider_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let rpc = Arc::clone(&reward_provider_calls);
    let mut builder = PsivModRuntime::builder(order, vec![CapabilitySet::new(), caps]);
    builder.register_provider(
        ProviderSlotId::new(PROVIDER_BATTLE_REWARDS).unwrap(),
        ProviderSource {
            layer: 1,
            pack: pack.clone(),
            provider_id: "spy_rewards".into(),
        },
        PsivProvider::RewardsCallback(Arc::new(move |base_m, _, _| {
            rpc.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            base_m.saturating_mul(2)
        })),
    );
    builder.register_hook(
        HookId::new(HOOK_BATTLE_VICTORY).unwrap(),
        HookMeta {
            layer: 1,
            pack,
            handler_id: "cancel_victory".into(),
            phase: HookPhase::Before,
            priority: 0,
        },
        Arc::new(|_, ctx| ctx.cancel().map_err(|e| e.to_string())),
    );
    rt.install_custom_mod_runtime(builder.build().unwrap());

    // Launch a REAL boss scene that sets `veto:boss_victory_op` after `start_battle 1`.
    let boss_scene = psiv_data::parse_scene_script(
        "scene 0x0291\nname boss_victory_veto\nstart_battle 1\nset_mod_flag veto:boss_victory_op true\nend\n",
    )
    .unwrap();
    rt.register_data_scene(&boss_scene).unwrap();
    assert!(rt.start_event(0x0291));
    let mut started = false;
    for _ in 0..120 {
        let evs = rt.tick(Input::Neutral);
        if evs
            .iter()
            .any(|e| matches!(e, RuntimeEvent::SceneBattleStarted { index: 1, .. }))
        {
            started = true;
            break;
        }
    }
    assert!(started, "boss scene should start boss battle 1");
    assert!(
        rt.scene_active(),
        "boss scene stays blocked waiting on battle"
    );

    // Win the battle: verify NO `BattleEvent::Rewarded` is emitted and reward
    // provider is NEVER called!
    let mut won = false;
    let mut saw_rewarded = false;
    for _ in 0..30 {
        let events = rt
            .battle_round(&RoundOrders::Commands(vec![
                Command::Attack,
                Command::Attack,
            ]))
            .unwrap();
        if events
            .iter()
            .any(|e| matches!(e, BattleEvent::Rewarded { .. }))
        {
            saw_rewarded = true;
        }
        if events.iter().any(|e| {
            matches!(
                e,
                BattleEvent::Ended {
                    outcome: Outcome::Victory,
                    ..
                }
            )
        }) {
            won = true;
            break;
        }
    }
    assert!(won, "sandbox boss formation should be winnable");
    assert!(
        !saw_rewarded,
        "cancelled victory must NOT emit BattleEvent::Rewarded"
    );
    assert_eq!(
        reward_provider_calls.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "cancelled victory must NOT invoke battle reward providers/formulas"
    );

    let money_before = rt.game().money();
    let exp_before: Vec<u32> = rt
        .game()
        .party_members()
        .into_iter()
        .filter_map(|id| rt.game().roster().get(id).map(|s| s.experience))
        .collect();
    let levels = rt.finish_battle_for_outcome(Outcome::Victory, 500);
    assert!(
        levels.is_empty(),
        "cancelled victory must skip level-ups/drops"
    );
    assert_eq!(
        rt.game().money(),
        money_before,
        "cancelled victory must not grant meseta"
    );
    let exp_after: Vec<u32> = rt
        .game()
        .party_members()
        .into_iter()
        .filter_map(|id| rt.game().roster().get(id).map(|s| s.experience))
        .collect();
    assert_eq!(
        exp_after, exp_before,
        "cancelled victory must not grant EXP"
    );
    assert!(
        !rt.scene_active(),
        "cancelled boss victory must abort the blocked boss scene"
    );
    // Tick further to prove the post-victory scene op NEVER executes.
    for _ in 0..10 {
        let _ = rt.tick(Input::Neutral);
    }
    assert!(
        !rt.mod_state().flag("veto:boss_victory_op"),
        "post-victory boss scene continuation must NEVER run when victory was cancelled"
    );
}

#[test]
fn after_hook_observes_computed_provider_damage_and_post_victory_settlement() {
    let base = PackId::new("base").unwrap();
    let mod_a = PackId::new("mod.a").unwrap();
    let order = PackOrderGraph::from_layers(vec![base, mod_a.clone()], &[]).unwrap();
    let mut caps = CapabilitySet::new();
    caps.insert(CAP_SIM_BATTLE);

    let seen_before = Arc::new(Mutex::new(None));
    let seen_after = Arc::new(Mutex::new(None));
    let seen_observe = Arc::new(Mutex::new(None));
    let sb = Arc::clone(&seen_before);
    let sa = Arc::clone(&seen_after);
    let so = Arc::clone(&seen_observe);

    let mut builder = PsivModRuntime::builder(order, vec![CapabilitySet::new(), caps]);
    builder.register_provider(
        ProviderSlotId::new(PROVIDER_BATTLE_DAMAGE).unwrap(),
        ProviderSource {
            layer: 1,
            pack: mod_a.clone(),
            provider_id: "fixed77".into(),
        },
        PsivProvider::DamageCallback(Arc::new(|_, _, _, _, _, _| 77)),
    );
    builder.register_hook(
        HookId::new(HOOK_BATTLE_DAMAGE).unwrap(),
        HookMeta {
            layer: 1,
            pack: mod_a.clone(),
            handler_id: "b".into(),
            phase: HookPhase::Before,
            priority: 0,
        },
        Arc::new(move |payload, _| {
            if let HookPayload::BattleDamage { default_damage, .. } = payload {
                *sb.lock().unwrap() = Some(*default_damage);
            }
            Ok(())
        }),
    );
    builder.register_hook(
        HookId::new(HOOK_BATTLE_DAMAGE).unwrap(),
        HookMeta {
            layer: 1,
            pack: mod_a.clone(),
            handler_id: "a".into(),
            phase: HookPhase::After,
            priority: 0,
        },
        Arc::new(move |payload, _| {
            if let HookPayload::BattleDamage { default_damage, .. } = payload {
                *sa.lock().unwrap() = Some(*default_damage);
            }
            Ok(())
        }),
    );
    builder.register_hook(
        HookId::new(HOOK_BATTLE_DAMAGE).unwrap(),
        HookMeta {
            layer: 1,
            pack: mod_a,
            handler_id: "o".into(),
            phase: HookPhase::Observe,
            priority: 0,
        },
        Arc::new(move |payload, _| {
            if let HookPayload::BattleDamage { default_damage, .. } = payload {
                *so.lock().unwrap() = Some(*default_damage);
            }
            Ok(())
        }),
    );

    let mut rt = builder.build().unwrap();
    use psiv_core::battle::BattleFormulaHooks as _;
    assert_eq!(
        rt.battle_adapter().physical_damage(30, 10, 4, 0, 10, 15),
        DamageDecision::Apply(77)
    );
    assert_eq!(*seen_before.lock().unwrap(), Some(15));
    assert_eq!(
        *seen_after.lock().unwrap(),
        Some(77),
        "After must observe computed provider result"
    );
    assert_eq!(
        *seen_observe.lock().unwrap(),
        Some(77),
        "Observe must observe computed provider result"
    );
}

#[test]
fn failed_replace_hook_falls_back_directly_to_retail_skipping_other_mod_providers() {
    let base = PackId::new("base").unwrap();
    let mod_a = PackId::new("mod.a").unwrap();
    let mod_b = PackId::new("mod.b").unwrap();
    let order =
        PackOrderGraph::from_layers(vec![base, mod_a.clone(), mod_b.clone()], &[(2, 1)]).unwrap();
    let mut caps = CapabilitySet::new();
    caps.insert(CAP_SIM_BATTLE);

    let mut builder =
        PsivModRuntime::builder(order, vec![CapabilitySet::new(), caps.clone(), caps]);
    builder.register_provider(
        ProviderSlotId::new(PROVIDER_BATTLE_DAMAGE).unwrap(),
        ProviderSource {
            layer: 1,
            pack: mod_a,
            provider_id: "mod_a_provider".into(),
        },
        PsivProvider::DamageCallback(Arc::new(|_, _, _, _, _, _| 777)),
    );
    builder.register_hook(
        HookId::new(HOOK_BATTLE_DAMAGE).unwrap(),
        HookMeta {
            layer: 2,
            pack: mod_b,
            handler_id: "faulty_replace".into(),
            phase: HookPhase::Replace,
            priority: 0,
        },
        Arc::new(|_, _| Err("replace eval failure".into())),
    );

    let mut rt = builder.build().unwrap();
    use psiv_core::battle::BattleFormulaHooks as _;
    assert_eq!(
        rt.battle_adapter().physical_damage(30, 10, 4, 0, 10, 19),
        DamageDecision::Apply(19),
        "failed Replace must fall back directly to untouched retail damage, not another mod's provider"
    );
    assert!(!rt.diagnostics().is_empty());
}

#[test]
fn reward_bonus_receives_total_exp_victory_receives_base_meseta_and_register_on_battle_hook_works()
{
    let scratch = psiv_testkit::scratch_dir("psiv-phase12-payloads");
    let sandbox = psiv_testkit::sandbox_pack();
    let mods_dir = scratch.join("mods");
    std::fs::create_dir_all(&mods_dir).unwrap();

    let mod_dir = mods_dir.join("paymod");
    init_mod_dir(
        &mod_dir,
        &json!({
            "schema_version": 1,
            "id": "paymod",
            "name": "Payload Mod",
            "version": "1.0.0",
            "kind": "overlay",
            "capabilities": [CAP_SIM_BATTLE, CAP_SIM_STATE]
        }),
    )
    .unwrap();
    let rules_path = mod_dir.join("patches/rules/pay.json");
    std::fs::create_dir_all(rules_path.parent().unwrap()).unwrap();
    std::fs::write(
        &rules_path,
        serde_json::to_string_pretty(&json!({
            "formulas": {
                "battle.victory_meseta": "base_meseta * 2"
            },
            "rule_tables": {
                "battle.reward_bonus": [
                    { "id": "exp_check", "priority": 10, "when": "total_exp == 123", "value": "50" }
                ]
            },
            "hooks": {
                "reg_battle": {
                    "hook": "battle.start",
                    "phase": "register",
                    "when": "true",
                    "commands": [
                        { "op": "set_flag", "key": "paymod:reg_ok", "flag": true }
                    ]
                },
                "spawn_check": {
                    "hook": "field.map_enter",
                    "phase": "after",
                    "when": "spawn_index == 1",
                    "commands": [
                        { "op": "set_flag", "key": "paymod:spawn1", "flag": true }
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
            id: PackId::new("paymod").unwrap(),
            enabled: true,
        }],
    };
    let plan = catalog.plan(&settings);
    let (overlay, validated) = catalog.load_validated(&plan).unwrap();

    // 1. battle.reward_bonus sees real total_exp (123 -> +50, 0 -> +0).
    let mut mod_rt = PsivModRuntime::from_compiled_rules(overlay.compiled_rules()).unwrap();
    use psiv_core::battle::BattleFormulaHooks as _;
    assert_eq!(
        mod_rt.battle_adapter().victory_meseta(100, 123, 2, false),
        250
    );
    assert_eq!(
        mod_rt.battle_adapter().victory_meseta(100, 0, 2, false),
        200
    );

    // 2. Register hook on battle.start with `when: "true"` runs cleanly AND nonzero
    // entry_override spawn_index reaches field.map_enter on New Game.
    let map_id = validated
        .game_data
        .manifest()
        .game_start
        .as_ref()
        .unwrap()
        .map
        .id;
    let session = Session::start(validated.game_data)
        .with_battles(validated.battle_files.unwrap())
        .with_mod_rules(overlay.compiled_rules().clone())
        .with_entry_override(Some((map_id, 1)))
        .new_game()
        .unwrap();
    assert!(session.runtime().mod_state().flag("paymod:reg_ok"));
    assert!(session.runtime().mod_state().flag("paymod:spawn1"));

    // 3. Real battle victory passes unmodified base_meseta to battle.victory Before
    // while applying effective_meseta (base * 2) to game.money().
    let (mut rt, formation_id) = sandbox_runtime_with_battles();
    let base_pack = PackId::new("base").unwrap();
    let pay_pack = PackId::new("paymod").unwrap();
    let order = PackOrderGraph::from_layers(vec![base_pack, pay_pack.clone()], &[]).unwrap();
    let mut caps = CapabilitySet::new();
    caps.insert(CAP_SIM_BATTLE);
    let seen_before_meseta = Arc::new(Mutex::new(None));
    let seen_after_meseta = Arc::new(Mutex::new(None));
    let seen_after_resolved = Arc::new(Mutex::new(None));
    let sbm = Arc::clone(&seen_before_meseta);
    let sam = Arc::clone(&seen_after_meseta);
    let sar = Arc::clone(&seen_after_resolved);
    let mut builder = PsivModRuntime::builder(order, vec![CapabilitySet::new(), caps]);
    builder.register_provider(
        ProviderSlotId::new(PROVIDER_BATTLE_REWARDS).unwrap(),
        ProviderSource {
            layer: 1,
            pack: pay_pack.clone(),
            provider_id: "double_meseta".into(),
        },
        PsivProvider::RewardsCallback(Arc::new(|base_m, _, _| base_m.saturating_mul(2))),
    );
    builder.register_hook(
        HookId::new(HOOK_BATTLE_VICTORY).unwrap(),
        HookMeta {
            layer: 1,
            pack: pay_pack.clone(),
            handler_id: "obs_pre".into(),
            phase: HookPhase::Before,
            priority: 0,
        },
        Arc::new(move |payload, _| {
            if let HookPayload::BattleVictory { base_meseta, .. } = payload {
                *sbm.lock().unwrap() = Some(*base_meseta);
            }
            Ok(())
        }),
    );
    builder.register_hook(
        HookId::new(HOOK_BATTLE_VICTORY).unwrap(),
        HookMeta {
            layer: 1,
            pack: pay_pack,
            handler_id: "obs_post".into(),
            phase: HookPhase::After,
            priority: 0,
        },
        Arc::new(move |payload, _| {
            if let HookPayload::BattleVictory {
                base_meseta,
                resolved_meseta,
                ..
            } = payload
            {
                *sam.lock().unwrap() = Some(*base_meseta);
                *sar.lock().unwrap() = Some(*resolved_meseta);
            }
            Ok(())
        }),
    );
    rt.install_custom_mod_runtime(builder.build().unwrap());
    let party = rt.battle_party();
    rt.start_battle(formation_id, party).unwrap();
    for _ in 0..30 {
        let evs = rt
            .battle_round(&RoundOrders::Commands(vec![
                Command::Attack,
                Command::Attack,
            ]))
            .unwrap();
        if evs.iter().any(|e| matches!(e, BattleEvent::Ended { .. })) {
            break;
        }
    }
    let raw_base_meseta = rt.battle().unwrap().pools().meseta;
    let money_before = rt.game().money();
    rt.finish_battle_for_outcome(Outcome::Victory, 0);
    assert_eq!(
        *seen_before_meseta.lock().unwrap(),
        Some(raw_base_meseta),
        "Before must see unmodified base_meseta"
    );
    assert_eq!(
        *seen_after_meseta.lock().unwrap(),
        Some(raw_base_meseta),
        "After must preserve unmodified base_meseta"
    );
    assert_eq!(
        *seen_after_resolved.lock().unwrap(),
        Some(raw_base_meseta.saturating_mul(2)),
        "After must expose settled resolved_meseta separately"
    );
    assert_eq!(
        rt.game().money(),
        money_before + u32::from(raw_base_meseta.saturating_mul(2))
    );

    let _ = std::fs::remove_dir_all(&scratch);
}

#[test]
fn vehicle_physical_attack_routes_through_battle_formula_hooks() {
    let (mut rt_vanilla, formation_id) = sandbox_runtime_with_battles();
    let (mut rt_mod, _) = sandbox_runtime_with_battles();

    let mut overrides = BTreeMap::new();
    overrides.insert(FORMULA_PHYSICAL_DAMAGE.to_owned(), "42".to_owned());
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

    rt_vanilla.set_vehicle_index(1).unwrap();
    rt_mod.set_vehicle_index(1).unwrap();
    let party_v = rt_vanilla.battle_party();
    let party_m = rt_mod.battle_party();
    rt_vanilla.start_battle(formation_id, party_v).unwrap();
    rt_mod.start_battle(formation_id, party_m).unwrap();

    let orders = RoundOrders::Commands(vec![Command::Attack]);
    let ev_v = rt_vanilla.battle_round(&orders).unwrap();
    let ev_m = rt_mod.battle_round(&orders).unwrap();

    assert_eq!(rt_mod.rng_seed(), rt_vanilla.rng_seed());
    assert!(
        ev_m.iter().any(|e| matches!(
            e,
            BattleEvent::Resolved {
                actor,
                damage: Some(42),
                ..
            } if actor.get() == 1
        )),
        "expected vehicle physical attack damage override 42, got: {ev_m:?}"
    );
    assert_ne!(ev_m, ev_v);
}

#[test]
fn compiled_rules_rejects_missing_or_unknown_battle_formula_and_table_owners() {
    let base = PackId::new("base").unwrap();
    let ghost = PackId::new("ghost").unwrap();

    let mut overrides = BTreeMap::new();
    overrides.insert(FORMULA_PHYSICAL_DAMAGE.to_owned(), "1".to_owned());
    let formulas = psiv_formula_catalog()
        .compile_overrides(&overrides, &kit_expr::CompileLimits::default())
        .unwrap();

    // Missing formula_sources rejected even if base has CAP_SIM_BATTLE.
    let missing_formula_src = CompiledRules {
        layer_packs: vec![base.clone()],
        layer_capabilities: vec![battle_cap_set()],
        formulas: formulas.clone(),
        ..CompiledRules::default()
    };
    assert!(
        PsivModRuntime::from_compiled_rules(&missing_formula_src)
            .unwrap_err()
            .contains("missing owner provenance")
    );

    // Unknown pack in formula_sources rejected.
    let unknown_formula_src = CompiledRules {
        layer_packs: vec![base.clone()],
        layer_capabilities: vec![battle_cap_set()],
        formulas,
        formula_sources: sources_for(&ghost, [FORMULA_PHYSICAL_DAMAGE]),
        ..CompiledRules::default()
    };
    assert!(
        PsivModRuntime::from_compiled_rules(&unknown_formula_src)
            .unwrap_err()
            .contains("absent from pack order graph")
    );

    // Missing & unknown rule_table_sources rejected.
    let sigs = psiv_data::mods::psiv_rule_table_signatures();
    let tbl = kit_expr::CompiledRuleTable::compile(
        &[kit_expr::RuleEntry {
            id: Some("b".to_owned()),
            priority: 1,
            when: None,
            value: "damage + 1".to_owned(),
        }],
        sigs.get(RULE_TABLE_DAMAGE_MODIFIERS).unwrap(),
        &kit_expr::HostRegistry::new(),
        &kit_expr::CompileLimits::default(),
    )
    .unwrap();
    let mut rule_tables = BTreeMap::new();
    rule_tables.insert(RULE_TABLE_DAMAGE_MODIFIERS.to_owned(), tbl);

    let missing_tbl_src = CompiledRules {
        layer_packs: vec![base.clone()],
        layer_capabilities: vec![battle_cap_set()],
        rule_tables: rule_tables.clone(),
        ..CompiledRules::default()
    };
    assert!(
        PsivModRuntime::from_compiled_rules(&missing_tbl_src)
            .unwrap_err()
            .contains("missing owner provenance")
    );

    let unknown_tbl_src = CompiledRules {
        layer_packs: vec![base],
        layer_capabilities: vec![battle_cap_set()],
        rule_tables,
        rule_table_sources: sources_for(&ghost, [RULE_TABLE_DAMAGE_MODIFIERS]),
        ..CompiledRules::default()
    };
    assert!(
        PsivModRuntime::from_compiled_rules(&unknown_tbl_src)
            .unwrap_err()
            .contains("absent from pack order graph")
    );
}

#[test]
fn builder_rejects_replace_phase_on_non_damage_hook_points() {
    let base = PackId::new("base").unwrap();
    let pack = PackId::new("mod.a").unwrap();
    let order = PackOrderGraph::from_layers(vec![base, pack.clone()], &[]).unwrap();
    let mut caps = CapabilitySet::new();
    caps.insert(CAP_SIM_BATTLE);

    for hook in [
        HOOK_FIELD_TICK,
        psiv_data::mods::HOOK_FIELD_MAP_ENTER,
        HOOK_BATTLE_START,
        HOOK_BATTLE_VICTORY,
    ] {
        let mut builder =
            PsivModRuntime::builder(order.clone(), vec![CapabilitySet::new(), caps.clone()]);
        builder.register_hook(
            HookId::new(hook).unwrap(),
            HookMeta {
                layer: 1,
                pack: pack.clone(),
                handler_id: "bad_replace".into(),
                phase: HookPhase::Replace,
                priority: 0,
            },
            Arc::new(|_, _| Ok(())),
        );
        let err = builder.build().unwrap_err();
        assert!(
            err.contains("only supported on `battle.damage`"),
            "hook `{hook}` should reject Replace, got: {err}"
        );
    }
}

#[test]
fn shared_event_budget_across_pre_and_post_and_budget_exhausted_replace_fallback() {
    let base = PackId::new("base").unwrap();
    let mod_a = PackId::new("mod.a").unwrap();
    let mod_b = PackId::new("mod.b").unwrap();
    let order =
        PackOrderGraph::from_layers(vec![base, mod_a.clone(), mod_b.clone()], &[(2, 1)]).unwrap();
    let mut caps = CapabilitySet::new();
    caps.insert(CAP_SIM_BATTLE);

    let after_ran = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let after_flag = Arc::clone(&after_ran);

    let mut builder =
        PsivModRuntime::builder(order, vec![CapabilitySet::new(), caps.clone(), caps]);
    builder.register_provider(
        ProviderSlotId::new(PROVIDER_BATTLE_DAMAGE).unwrap(),
        ProviderSource {
            layer: 1,
            pack: mod_a.clone(),
            provider_id: "prov777".into(),
        },
        PsivProvider::DamageCallback(Arc::new(|_, _, _, _, _, _| 777)),
    );
    // 1 Before hook consumes the entire 1-hook event budget.
    builder.register_hook(
        HookId::new(HOOK_BATTLE_DAMAGE).unwrap(),
        HookMeta {
            layer: 1,
            pack: mod_a.clone(),
            handler_id: "pre1".into(),
            phase: HookPhase::Before,
            priority: 0,
        },
        Arc::new(|_, _| Ok(())),
    );
    // Replace hits budget exhaustion -> must mark replace_faulted and fall back
    // directly to untouched retail damage (NOT prov777!).
    builder.register_hook(
        HookId::new(HOOK_BATTLE_DAMAGE).unwrap(),
        HookMeta {
            layer: 2,
            pack: mod_b,
            handler_id: "rep_starved".into(),
            phase: HookPhase::Replace,
            priority: 0,
        },
        Arc::new(|_, ctx| ctx.set_override_value(555).map_err(|e| e.to_string())),
    );
    // After shares the same 1-hook event budget -> must NOT run!
    builder.register_hook(
        HookId::new(HOOK_BATTLE_DAMAGE).unwrap(),
        HookMeta {
            layer: 1,
            pack: mod_a,
            handler_id: "post_starved".into(),
            phase: HookPhase::After,
            priority: 0,
        },
        Arc::new(move |_, _| {
            after_flag.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }),
    );

    let mut rt = builder.build().unwrap();
    rt.set_budget(kit_runtime::RuntimeBudget {
        max_reentry_depth: 4,
        max_hooks_per_event: 1,
        max_commands_per_event: 16,
    });

    use psiv_core::battle::BattleFormulaHooks as _;
    assert_eq!(
        rt.battle_adapter().physical_damage(30, 10, 4, 0, 10, 23),
        DamageDecision::Apply(23),
        "budget-exhausted Replace must fall back directly to untouched retail damage"
    );
    assert!(
        !after_ran.load(std::sync::atomic::Ordering::SeqCst),
        "post-action hook must share pre-action event budget and not exceed max_hooks_per_event"
    );
    assert!(
        rt.diagnostics()
            .iter()
            .any(|d| d.contains("budget exceeded")),
        "expected budget exceeded diagnostic, got: {:?}",
        rt.diagnostics()
    );
}

#[test]
fn debug_battle_and_probe_do_not_install_battle_mode_when_cancelled() {
    let scratch = psiv_testkit::scratch_dir("psiv-phase12-debug-cancel");
    let sandbox = psiv_testkit::sandbox_pack();
    let mods_dir = scratch.join("mods");
    std::fs::create_dir_all(&mods_dir).unwrap();

    let mod_dir = mods_dir.join("vetomod");
    init_mod_dir(
        &mod_dir,
        &json!({
            "schema_version": 1,
            "id": "vetomod",
            "name": "Veto Mod",
            "version": "1.0.0",
            "kind": "overlay",
            "capabilities": [CAP_SIM_BATTLE]
        }),
    )
    .unwrap();
    let rules_path = mod_dir.join("patches/rules/veto.json");
    std::fs::create_dir_all(rules_path.parent().unwrap()).unwrap();
    std::fs::write(
        &rules_path,
        serde_json::to_string_pretty(&json!({
            "hooks": {
                "veto_start": {
                    "hook": "battle.start",
                    "phase": "before",
                    "cancel": true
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
            id: PackId::new("vetomod").unwrap(),
            enabled: true,
        }],
    };
    let plan = catalog.plan(&settings);
    let (overlay, validated) = catalog.load_validated(&plan).unwrap();
    let battles = validated.battle_files.unwrap();
    let formation_id = battles.formations.formations[0].id.unwrap();

    let mut session = Session::start(validated.game_data)
        .with_battles(battles)
        .with_mod_rules(overlay.compiled_rules().clone())
        .field()
        .unwrap();

    let dbg_frame = session.debug_battle(formation_id);
    assert!(dbg_frame.view.is_none());
    assert!(!session.runtime().battle_active());
    let probe_frame =
        session.debug_battle_probe(formation_id, crate::BattleTimeline::debug_audio_probe());
    assert!(probe_frame.view.is_none());
    assert!(!session.runtime().battle_active());

    let _ = std::fs::remove_dir_all(&scratch);
}
