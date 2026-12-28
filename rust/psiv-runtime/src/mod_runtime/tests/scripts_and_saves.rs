use super::*;

#[test]
fn cross_pack_script_authority_leaks_are_denied() {
    let base = PackId::new("base").unwrap();
    let alpha = PackId::new("alpha").unwrap();
    let beta = PackId::new("beta").unwrap();
    let order = PackOrderGraph::from_layers(vec![base, alpha.clone(), beta.clone()], &[]).unwrap();

    // 1. Invalid builder script layer/owner rejected.
    let mut bad_builder = PsivModRuntime::builder(order.clone(), vec![CapabilitySet::new(); 3]);
    bad_builder.register_script(
        "wrong_layer",
        2,
        alpha.clone(),
        false,
        Arc::new(kit_script::ScriptProgram {
            local_count: 0,
            code: vec![
                kit_script::Instr::Push(kit_script::ScriptVal::Unit),
                kit_script::Instr::Return,
            ],
            exprs: Vec::new(),
        }),
    );
    assert!(bad_builder.build().is_err());

    // 2. Cross-pack SpawnScript denied + autostart without CAP_SIM_SCRIPT denied + cross-pack read denied.
    let mut caps_alpha = CapabilitySet::new();
    caps_alpha.insert(CAP_SIM_STATE);
    caps_alpha.insert(CAP_SIM_SCRIPT);
    let caps_beta = CapabilitySet::new(); // No CAP_SIM_SCRIPT!

    let mut builder =
        PsivModRuntime::builder(order, vec![CapabilitySet::new(), caps_alpha, caps_beta]);
    // alpha hook tries to spawn beta's script.
    builder.register_hook(
        HookId::new(HOOK_FIELD_TICK).unwrap(),
        HookMeta {
            layer: 1,
            pack: alpha.clone(),
            handler_id: "cross_spawn".into(),
            phase: HookPhase::After,
            priority: 0,
        },
        Arc::new(|_, ctx| {
            ctx.emit(PsivModCommand::SpawnScript {
                script: "beta_job".into(),
            })
            .map_err(|e| e.to_string())
        }),
    );
    // beta autostart script lacks CAP_SIM_SCRIPT.
    builder.register_script(
        "beta_job",
        2,
        beta,
        true,
        Arc::new(kit_script::ScriptProgram {
            local_count: 0,
            code: vec![
                kit_script::Instr::Push(kit_script::ScriptVal::Bool(true)),
                kit_script::Instr::WriteFlag("beta:ran".to_owned()),
                kit_script::Instr::Push(kit_script::ScriptVal::Unit),
                kit_script::Instr::Return,
            ],
            exprs: Vec::new(),
        }),
    );
    // alpha script tries to read beta's private flag.
    builder.register_script(
        "alpha_spy",
        1,
        alpha,
        true,
        Arc::new(kit_script::ScriptProgram {
            local_count: 0,
            code: vec![
                kit_script::Instr::ReadFlag("beta:secret".to_owned()),
                kit_script::Instr::Return,
            ],
            exprs: Vec::new(),
        }),
    );

    let mut rt = builder.build().unwrap();
    let mut game = GameState::new();
    game.mod_state_mut().set_flag("beta:secret", true).unwrap();
    rt.reset_transient_state();
    // Only alpha_spy spawned; beta_job was refused for missing CAP_SIM_SCRIPT.
    assert_eq!(rt.active_coroutines(), 1);
    assert!(
        rt.diagnostics()
            .iter()
            .any(|d| d.contains("beta_job") && d.contains(CAP_SIM_SCRIPT)),
        "expected missing sim.script autostart diagnostic, got: {:?}",
        rt.diagnostics()
    );

    rt.tick_field(0x10, 1, &mut game);
    assert!(
        !game.mod_state().flag("beta:ran"),
        "foreign SpawnScript must never spawn beta_job"
    );
    assert!(
        rt.diagnostics()
            .iter()
            .any(|d| d.contains("cannot read foreign state key")),
        "expected cross-pack read denial diagnostic, got: {:?}",
        rt.diagnostics()
    );
    assert!(
        rt.diagnostics()
            .iter()
            .any(|d| d.contains("cannot spawn foreign script `beta_job`")),
        "expected cross-pack spawn denial diagnostic, got: {:?}",
        rt.diagnostics()
    );
}

#[test]
fn faulted_script_coroutine_rolls_back_its_commands_while_sibling_commits() {
    let base = PackId::new("base").unwrap();
    let mod_a = PackId::new("mod.a").unwrap();
    let order = PackOrderGraph::from_layers(vec![base, mod_a.clone()], &[]).unwrap();
    let mut caps = CapabilitySet::new();
    caps.insert(CAP_SIM_STATE);
    caps.insert(CAP_SIM_SCRIPT);
    caps.insert(CAP_SIM_WORLD);

    let mut builder = PsivModRuntime::builder(order, vec![CapabilitySet::new(), caps]);
    // Faulty coroutine grants meseta & sets a flag, then faults by reading a foreign key.
    builder.register_script(
        "a_faulty",
        1,
        mod_a.clone(),
        true,
        Arc::new(kit_script::ScriptProgram {
            local_count: 0,
            code: vec![
                kit_script::Instr::Push(kit_script::ScriptVal::Bool(true)),
                kit_script::Instr::WriteFlag("mod.a:rolled_back".to_owned()),
                kit_script::Instr::HostCall {
                    op: super::super::PsivScriptOp::GrantMeseta { amount: 999 },
                    arity: 0,
                    step_cost: 2,
                },
                kit_script::Instr::Pop,
                kit_script::Instr::ReadFlag("foreign:nope".to_owned()),
                kit_script::Instr::Return,
            ],
            exprs: Vec::new(),
        }),
    );
    // Healthy sibling coroutine sets a flag and grants 50 meseta cleanly.
    builder.register_script(
        "b_healthy",
        1,
        mod_a,
        true,
        Arc::new(kit_script::ScriptProgram {
            local_count: 0,
            code: vec![
                kit_script::Instr::Push(kit_script::ScriptVal::Bool(true)),
                kit_script::Instr::WriteFlag("mod.a:committed".to_owned()),
                kit_script::Instr::HostCall {
                    op: super::super::PsivScriptOp::GrantMeseta { amount: 50 },
                    arity: 0,
                    step_cost: 2,
                },
                kit_script::Instr::Return,
            ],
            exprs: Vec::new(),
        }),
    );

    let mut rt = builder.build().unwrap();
    let mut game = GameState::new();
    let money_before = game.money();
    rt.reset_transient_state();
    rt.tick_field(0x10, 1, &mut game);

    assert!(
        !game.mod_state().flag("mod.a:rolled_back"),
        "faulted coroutine's flag write must roll back"
    );
    assert!(
        game.mod_state().flag("mod.a:committed"),
        "healthy sibling coroutine's flag write must commit"
    );
    assert_eq!(
        game.money(),
        money_before + 50,
        "only healthy sibling's meseta grant may commit"
    );
}

#[test]
fn live_state_mutations_refused_before_commit_when_exceeding_combined_state_limits() {
    let base = PackId::new("base").unwrap();
    let mod_a = PackId::new("mod.a").unwrap();
    let order = PackOrderGraph::from_layers(vec![base, mod_a.clone()], &[]).unwrap();
    let mut caps = CapabilitySet::new();
    caps.insert(CAP_SIM_STATE);

    let mut builder = PsivModRuntime::builder(order, vec![CapabilitySet::new(), caps]);
    builder.register_hook(
        HookId::new(HOOK_FIELD_TICK).unwrap(),
        HookMeta {
            layer: 1,
            pack: mod_a.clone(),
            handler_id: "write_many".into(),
            phase: HookPhase::After,
            priority: 0,
        },
        Arc::new(|_, ctx| {
            ctx.emit(PsivModCommand::SetFlag {
                key: "mod.a:overflow".into(),
                value: true,
            })
            .map_err(|e| e.to_string())
        }),
    );

    let mut rt = builder.build().unwrap();
    let mut game = GameState::new();
    // Fill flags to kit_state::StateLimits::default().max_flags (4096).
    let max_flags = kit_state::StateLimits::default().max_flags;
    for i in 0..max_flags {
        game.mod_state_mut()
            .set_flag(format!("mod.a:f{i}"), true)
            .unwrap();
    }
    rt.tick_field(0x10, 1, &mut game);
    assert!(
        !game.mod_state().flag("mod.a:overflow"),
        "SetFlag exceeding StateLimits::max_flags must be refused before mutating live state"
    );
    assert!(
        rt.diagnostics()
            .iter()
            .any(|d| d.contains("SetFlag `mod.a:overflow` refused")),
        "expected StateLimits refusal diagnostic, got: {:?}",
        rt.diagnostics()
    );

    // Module state exceeding combined StateLimits::max_file_bytes is also refused cleanly.
    let huge = "x".repeat(kit_state::StateLimits::default().max_file_bytes);
    let err = rt.set_module_state_with_live_state(
        game.mod_state(),
        mod_a.clone(),
        1,
        json!({ "blob": huge }),
    );
    assert!(err.is_err());
    assert!(!rt.modules().contains_key(&mod_a));
}

#[test]
fn autostart_overflow_beyond_scheduler_limit_records_bounded_diagnostic() {
    let base = PackId::new("base").unwrap();
    let mod_a = PackId::new("mod.a").unwrap();
    let order = PackOrderGraph::from_layers(vec![base, mod_a.clone()], &[]).unwrap();
    let mut caps = CapabilitySet::new();
    caps.insert(CAP_SIM_SCRIPT);
    let mut builder = PsivModRuntime::builder(order, vec![CapabilitySet::new(), caps]);
    let program = Arc::new(kit_script::ScriptProgram {
        local_count: 0,
        code: vec![
            kit_script::Instr::Yield(kit_script::YieldKind::WaitFrames(10)),
            kit_script::Instr::Push(kit_script::ScriptVal::Unit),
            kit_script::Instr::Return,
        ],
        exprs: Vec::new(),
    });
    for i in 0..65 {
        builder.register_script(
            format!("job_{i:02}"),
            1,
            mod_a.clone(),
            true,
            Arc::clone(&program),
        );
    }
    let mut rt = builder.build().unwrap();
    rt.reset_transient_state();
    assert_eq!(rt.active_coroutines(), 64);
    assert!(
        rt.diagnostics()
            .iter()
            .any(|d| d.contains("failed to spawn")),
        "expected autostart overflow diagnostic, got: {:?}",
        rt.diagnostics()
    );
}

#[test]
fn continue_installs_incoming_mod_state_before_map_init_and_matches_title_start_order() {
    let scratch = psiv_testkit::scratch_dir("psiv-phase12-init-order");
    let sandbox = psiv_testkit::sandbox_pack();
    let mods_dir = scratch.join("mods");
    let save_dir = scratch.join("saves");
    std::fs::create_dir_all(&mods_dir).unwrap();

    let mod_dir = mods_dir.join("initmod");
    init_mod_dir(
        &mod_dir,
        &json!({
            "schema_version": 1,
            "id": "initmod",
            "name": "Init Mod",
            "version": "1.0.0",
            "kind": "overlay",
            "capabilities": [CAP_SIM_STATE, CAP_SIM_SCRIPT]
        }),
    )
    .unwrap();
    let rules_path = mod_dir.join("patches/rules/init.json");
    std::fs::create_dir_all(rules_path.parent().unwrap()).unwrap();
    // Register runs BEFORE map_enter; autostart script reads the saved var on tick 1.
    std::fs::write(
        &rules_path,
        serde_json::to_string_pretty(&json!({
            "hooks": {
                "reg_step": {
                    "hook": "field.map_enter",
                    "phase": "register",
                    "commands": [
                        { "op": "add_var", "key": "initmod:trace", "delta": 10 }
                    ]
                },
                "enter_step": {
                    "hook": "field.map_enter",
                    "phase": "after",
                    "commands": [
                        { "op": "add_var", "key": "initmod:trace", "delta": 1 }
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
            id: PackId::new("initmod").unwrap(),
            enabled: true,
        }],
    };
    let plan = catalog.plan(&settings);
    let (overlay, validated) = catalog.load_validated(&plan).unwrap();
    let store = SaveStore::new(&save_dir);

    // Direct field New Game: Register (+10) then field.map_enter (+1) -> trace == 11.
    let direct = Session::start(validated.game_data.clone())
        .with_battles(validated.battle_files.clone().unwrap())
        .with_saves(store.clone())
        .with_mod_rules(overlay.compiled_rules().clone())
        .field()
        .unwrap();
    assert_eq!(direct.runtime().mod_state().var("initmod:trace"), 11);

    // Direct save with trace == 100 -> Continue runs Register (+10) & map_enter (+1)
    // on top of the ALREADY-INSTALLED incoming saved var -> trace == 111!
    let mut rt_save = Runtime::new(
        validated.game_data.clone(),
        direct.runtime().map_id().0,
        direct.runtime().state().cell(),
        direct.runtime().state().facing(),
        StepFrames::default(),
    )
    .unwrap();
    rt_save.install_mod_rules(overlay.compiled_rules()).unwrap();
    rt_save
        .mod_state_mut()
        .set_var("initmod:trace", 100)
        .unwrap();
    rt_save.save_slot(&save_dir, 0).unwrap();

    let continued = Session::start(validated.game_data.clone())
        .with_battles(validated.battle_files.clone().unwrap())
        .with_saves(store.clone())
        .with_mod_rules(overlay.compiled_rules().clone())
        .continue_slot(0)
        .unwrap();
    assert_eq!(
        continued.runtime().mod_state().var("initmod:trace"),
        111,
        "incoming saved var must be installed BEFORE Register & map init hooks run"
    );

    // Title START produces the exact same initialization sequence (trace == 11)
    // AFTER actually leaving the title screen into gameplay.
    let mut title = Session::start(validated.game_data)
        .with_battles(validated.battle_files.unwrap())
        .with_saves(store)
        .with_mod_rules(overlay.compiled_rules().clone())
        .with_title_autostart(true)
        .power_on()
        .unwrap();
    let first = title.frame(Pad::NEUTRAL);
    assert!(
        first.title.is_some(),
        "power_on must begin on the title screen"
    );
    let mut left_title = false;
    for _ in 0..300 {
        let frame = title.frame(Pad::NEUTRAL);
        if frame.title.is_none() {
            left_title = true;
            break;
        }
    }
    assert!(
        left_title,
        "title autostart must transition from title screen into gameplay"
    );
    assert_eq!(
        title.runtime().mod_state().var("initmod:trace"),
        11,
        "title START must run Register & map init in the exact same order as direct New Game"
    );

    let _ = std::fs::remove_dir_all(&scratch);
}

#[test]
fn map_enter_cancellation_vetoes_map_change_before_committing() {
    let (mut rt, _) = sandbox_runtime_with_battles();
    let pack = PackId::new("mapveto").unwrap();
    let order =
        PackOrderGraph::from_layers(vec![PackId::new("base").unwrap(), pack.clone()], &[]).unwrap();
    let mut builder = PsivModRuntime::builder(order, vec![CapabilitySet::new(); 2]);
    builder.register_hook(
        HookId::new(psiv_data::mods::HOOK_FIELD_MAP_ENTER).unwrap(),
        HookMeta {
            layer: 1,
            pack,
            handler_id: "block_map_change".into(),
            phase: HookPhase::Before,
            priority: 0,
        },
        Arc::new(|_, ctx| {
            // Initial boot disallows cancel (CancelNotAllowed); map transitions allow cancel.
            match ctx.cancel() {
                Ok(()) | Err(HookContextError::CancelNotAllowed) => Ok(()),
                Err(e) => Err(e.to_string()),
            }
        }),
    );
    rt.install_custom_mod_runtime(builder.build().unwrap());

    let orig_map = rt.map_id();
    let orig_cell = rt.state().cell();
    let orig_camera = *rt.camera();
    let other_map = rt
        .data()
        .maps()
        .map(|(m, _)| m)
        .find(|m| m.0 != orig_map.0)
        .expect("sandbox pack has at least two maps");
    let err = rt
        .change_map(
            psiv_core::MapId(other_map.0),
            psiv_core::Cell::new(1, 1),
            psiv_core::Direction::Down,
        )
        .unwrap_err();
    assert!(
        matches!(err, crate::BridgeError::MapEntryCancelled(id) if id == other_map.0),
        "expected MapEntryCancelled({}), got: {err:?}",
        other_map.0
    );
    assert_eq!(rt.map_id(), orig_map);
    assert_eq!(rt.state().cell(), orig_cell);
    assert_eq!(rt.camera(), &orig_camera);
}

#[test]
fn vehicle_field_tick_advances_scripts_and_post_hooks() {
    let (mut rt, _) = sandbox_runtime_with_battles();
    let pack = PackId::new("vehmod").unwrap();
    let order =
        PackOrderGraph::from_layers(vec![PackId::new("base").unwrap(), pack.clone()], &[]).unwrap();
    let mut caps = CapabilitySet::new();
    caps.insert(CAP_SIM_STATE);
    caps.insert(CAP_SIM_SCRIPT);
    let mut builder = PsivModRuntime::builder(order, vec![CapabilitySet::new(), caps]);
    builder.register_hook(
        HookId::new(HOOK_FIELD_TICK).unwrap(),
        HookMeta {
            layer: 1,
            pack: pack.clone(),
            handler_id: "after_veh_tick".into(),
            phase: HookPhase::After,
            priority: 0,
        },
        Arc::new(|_, ctx| {
            ctx.emit(PsivModCommand::SetFlag {
                key: "vehmod:post_ran".into(),
                value: true,
            })
            .map_err(|e| e.to_string())
        }),
    );
    builder.register_script(
        "veh_script",
        1,
        pack,
        true,
        Arc::new(kit_script::ScriptProgram {
            local_count: 0,
            code: vec![
                kit_script::Instr::Push(kit_script::ScriptVal::Bool(true)),
                kit_script::Instr::WriteFlag("vehmod:script_ran".to_owned()),
                kit_script::Instr::Push(kit_script::ScriptVal::Unit),
                kit_script::Instr::Return,
            ],
            exprs: Vec::new(),
        }),
    );
    rt.install_custom_mod_runtime(builder.build().unwrap());
    rt.set_vehicle_index(1).unwrap();

    let _ = rt.tick(Input::Neutral);
    assert!(
        rt.mod_state().flag("vehmod:script_ran"),
        "vehicle field tick must advance cooperative scripts"
    );
    assert!(
        rt.mod_state().flag("vehmod:post_ran"),
        "vehicle field tick must run field.tick After/Observe hooks"
    );
}

#[test]
fn scene_state_writes_enforce_combined_state_limits_atomically() {
    let (mut rt, _) = sandbox_runtime_with_battles();
    let max_flags = kit_state::StateLimits::default().max_flags;
    for i in 0..max_flags {
        rt.mod_state_mut()
            .set_flag(format!("scenemod:f{i}"), true)
            .unwrap();
    }
    let scene = psiv_data::parse_scene_script(
        "scene 0x0295\nname overflow_flag\nset_mod_flag scenemod:overflow true\nend\n",
    )
    .unwrap();
    rt.register_data_scene(&scene).unwrap();
    assert!(rt.start_event(0x0295));
    let mut events = Vec::new();
    for _ in 0..5 {
        events.extend(rt.tick(Input::Neutral));
        if !rt.scene_active() {
            break;
        }
    }
    assert!(
        events.iter().any(|e| matches!(
            e,
            RuntimeEvent::SceneFaulted {
                fault: psiv_core::SceneFault::BadWrite
            }
        )),
        "scene exceeding StateLimits must fault with BadWrite, got: {events:?}"
    );
    assert!(
        !rt.mod_state().flag("scenemod:overflow"),
        "rolled-back scene write must not exceed StateLimits"
    );
    assert_eq!(rt.mod_state().flags().len(), max_flags);
}

#[test]
fn mod_smoke_succeeds_with_register_counter_hook() {
    let scratch = psiv_testkit::scratch_dir("psiv-phase12-smoke-reg");
    let sandbox = psiv_testkit::sandbox_pack();
    let mods_dir = scratch.join("mods");
    std::fs::create_dir_all(&mods_dir).unwrap();

    let mod_dir = mods_dir.join("smokereg");
    init_mod_dir(
        &mod_dir,
        &json!({
            "schema_version": 1,
            "id": "smokereg",
            "name": "Smoke Register Counter",
            "version": "1.0.0",
            "kind": "overlay",
            "capabilities": [CAP_SIM_STATE]
        }),
    )
    .unwrap();
    let rules_path = mod_dir.join("patches/rules/reg.json");
    std::fs::create_dir_all(rules_path.parent().unwrap()).unwrap();
    std::fs::write(
        &rules_path,
        serde_json::to_string_pretty(&json!({
            "hooks": {
                "boot_count": {
                    "hook": "field.map_enter",
                    "phase": "register",
                    "commands": [
                        { "op": "add_var", "key": "smokereg:boots", "delta": 1 }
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
            id: PackId::new("smokereg").unwrap(),
            enabled: true,
        }],
    };
    let plan = catalog.plan(&settings);
    let (overlay, validated) = catalog.load_validated(&plan).unwrap();
    let report = crate::run_mod_smoke_test(&overlay, validated)
        .expect("mod smoke must pass with Register counter");
    assert_eq!(report.mods_checked, 1);

    let _ = std::fs::remove_dir_all(&scratch);
}

#[test]
fn canceled_field_tick_suppresses_scripts_and_field_movement() {
    let (mut rt, _) = sandbox_runtime_with_battles();
    let pack = PackId::new("tickveto").unwrap();
    let order =
        PackOrderGraph::from_layers(vec![PackId::new("base").unwrap(), pack.clone()], &[]).unwrap();
    let mut caps = CapabilitySet::new();
    caps.insert(CAP_SIM_STATE);
    caps.insert(CAP_SIM_SCRIPT);
    let mut builder = PsivModRuntime::builder(order, vec![CapabilitySet::new(), caps]);
    builder.register_hook(
        HookId::new(HOOK_FIELD_TICK).unwrap(),
        HookMeta {
            layer: 1,
            pack: pack.clone(),
            handler_id: "veto_tick".into(),
            phase: HookPhase::Before,
            priority: 0,
        },
        Arc::new(|_, ctx| ctx.cancel().map_err(|e| e.to_string())),
    );
    builder.register_script(
        "should_not_run",
        1,
        pack,
        true,
        Arc::new(kit_script::ScriptProgram {
            local_count: 0,
            code: vec![
                kit_script::Instr::Push(kit_script::ScriptVal::Bool(true)),
                kit_script::Instr::WriteFlag("tickveto:ran".to_owned()),
                kit_script::Instr::Push(kit_script::ScriptVal::Unit),
                kit_script::Instr::Return,
            ],
            exprs: Vec::new(),
        }),
    );
    rt.install_custom_mod_runtime(builder.build().unwrap());

    let cell_before = rt.state().cell();
    let events = rt.tick(Input::Direction(psiv_core::Direction::Right));
    assert!(events.is_empty());
    assert_eq!(rt.state().cell(), cell_before);
    assert!(
        !rt.mod_state().flag("tickveto:ran"),
        "cancelled field.tick must not advance scripts"
    );
}
