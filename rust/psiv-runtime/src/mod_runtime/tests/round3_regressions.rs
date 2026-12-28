use super::*;

#[test]
fn scene_map_load_veto_aborts_scene_preserves_load_flags_and_skips_post_load_ops() {
    let (mut rt, _) = sandbox_runtime_with_battles();
    let orig_map = rt.map_id();
    let other_map = rt
        .data()
        .maps()
        .map(|(m, _)| m)
        .find(|m| m.0 != orig_map.0)
        .expect("sandbox pack has at least two maps");

    let pack = PackId::new("mapveto").unwrap();
    let order =
        PackOrderGraph::from_layers(vec![PackId::new("base").unwrap(), pack.clone()], &[]).unwrap();
    let mut builder = PsivModRuntime::builder(order, vec![CapabilitySet::new(); 2]);
    builder.register_hook(
        HookId::new(psiv_data::mods::HOOK_FIELD_MAP_ENTER).unwrap(),
        HookMeta {
            layer: 1,
            pack,
            handler_id: "block_scene_load".into(),
            phase: HookPhase::Before,
            priority: 0,
        },
        Arc::new(|_, ctx| match ctx.cancel() {
            Ok(()) | Err(HookContextError::CancelNotAllowed) => Ok(()),
            Err(e) => Err(e.to_string()),
        }),
    );
    rt.install_custom_mod_runtime(builder.build().unwrap());

    // Set a non-zero map_load_flags bit that the scene's `load_map` attempts to clear.
    rt.map_load_flags = 0x08;
    let script = format!(
        "scene 0x02A0\nname scene_load_veto\nload_map 0x{:04X} 0x{:04X} 4 4 down 0 8\nset_mod_flag mapveto:post_load_ran true\nend\n",
        other_map.0, orig_map.0
    );
    let program = psiv_data::parse_scene_script(&script).unwrap();
    rt.register_data_scene(&program).unwrap();
    assert!(rt.start_event(0x02A0));

    let mut events = Vec::new();
    for _ in 0..10 {
        events.extend(rt.tick(Input::Neutral));
    }

    assert_eq!(
        rt.map_id(),
        orig_map,
        "vetoed scene load must stay on old map"
    );
    assert!(
        !rt.scene_active(),
        "vetoed scene map load must abort blocked scene"
    );
    assert_eq!(
        rt.map_load_flags, 0x08,
        "vetoed map load must not consume map_load_flags before preflight"
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, RuntimeEvent::UnpackedTarget { .. })),
        "vetoed map load must not emit fake UnpackedTarget: {events:?}"
    );
    assert!(
        !rt.mod_state().flag("mapveto:post_load_ran"),
        "post-load scene ops must NEVER run on the old map after veto"
    );
}

#[test]
fn empty_camera_pan_follow_up_mod_state_op_enforces_state_limits_atomically() {
    let (mut rt, _) = sandbox_runtime_with_battles();
    let max_flags = kit_state::StateLimits::default().max_flags;
    for i in 0..max_flags {
        rt.mod_state_mut()
            .set_flag(format!("panmod:f{i}"), true)
            .unwrap();
    }

    // Zero-distance pan to the current camera origin keeps `camera_glide == None`
    // and triggers `release_empty_pan` in the SAME tick, executing `set_mod_flag`
    // past `max_flags` inside that second interpreter pass.
    let (raw_x, raw_y) = rt.camera().raw();
    let pan_x = ((raw_x >> 16) & 0xFFF) + psiv_core::HOME_X;
    let pan_y = ((raw_y >> 16) & 0xFFF) + psiv_core::HOME_Y;
    let script = format!(
        "scene 0x02A1\nname pan_overflow\npan_camera at {pan_x} {pan_y} 2\nset_mod_flag panmod:overflow true\nend\n"
    );
    let program = psiv_data::parse_scene_script(&script).unwrap();
    rt.register_data_scene(&program).unwrap();
    assert!(rt.start_event(0x02A1));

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
        "empty-pan follow-up exceeding StateLimits must fault with BadWrite, got: {events:?}"
    );
    assert!(!rt.mod_state().flag("panmod:overflow"));
    assert_eq!(rt.mod_state().flags().len(), max_flags);
}

#[test]
fn cancelled_victory_in_session_auto_advances_without_button_presses() {
    let scratch = psiv_testkit::scratch_dir("psiv-r3-cancel-victory-auto");
    let sandbox = psiv_testkit::sandbox_pack();
    let mods_dir = scratch.join("mods");
    std::fs::create_dir_all(&mods_dir).unwrap();

    let mod_dir = mods_dir.join("vicveto");
    init_mod_dir(
        &mod_dir,
        &json!({
            "schema_version": 1,
            "id": "vicveto",
            "name": "Victory Veto",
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
            "formulas": {
                "battle.physical_damage": "999",
                "battle.hit_chance": "1"
            },
            "hooks": {
                "veto_victory": {
                    "hook": "battle.victory",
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
            id: PackId::new("vicveto").unwrap(),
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
    let money_before = session.runtime().game().money();
    let start_frame = session.debug_battle(formation_id);
    assert!(start_frame.view.is_some());

    // Press Speak/Confirm only while the command menu is open to issue Attack;
    // once the killing round starts, feed ONLY Pad::NEUTRAL to prove the
    // cancelled victory auto-closes with ZERO confirmation presses!
    let mut commands_sent = false;
    let mut closed_with_neutral = false;
    for _ in 0..600 {
        let pad = if !commands_sent {
            // Alternate Speak pulses to select Attack on the opening menu.
            if session.runtime().frames.is_multiple_of(2) {
                Pad::NEUTRAL.with(crate::Button::Speak)
            } else {
                Pad::NEUTRAL
            }
        } else {
            Pad::NEUTRAL
        };
        let frame = session.frame(pad);
        if frame.battle.is_none() {
            closed_with_neutral = commands_sent;
            break;
        }
        if let Some(bf) = &frame.battle
            && let Some(view) = &bf.view
            && view.menu.is_some()
        {
            continue;
        }
        if session
            .runtime()
            .battle()
            .is_some_and(|b| b.round_number() >= 1)
        {
            commands_sent = true;
        }
    }
    assert!(
        closed_with_neutral,
        "cancelled victory must auto-advance and close cleanly under Pad::NEUTRAL"
    );
    assert_eq!(session.runtime().game().money(), money_before);

    let _ = std::fs::remove_dir_all(&scratch);
}

#[test]
fn cancelled_boss_entry_restores_field_palette_cleanly() {
    let (mut rt, _) = sandbox_runtime_with_battles();
    let pack = PackId::new("palveto").unwrap();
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
            handler_id: "veto_boss".into(),
            phase: HookPhase::Before,
            priority: 0,
        },
        Arc::new(|_, ctx| ctx.cancel().map_err(|e| e.to_string())),
    );
    rt.install_custom_mod_runtime(builder.build().unwrap());

    // Seed a non-white field palette in `cram` so brightening changes live words.
    let saved_before = *rt.effects.cram.saved();
    let boss_scene =
        psiv_data::parse_scene_script("scene 0x02A2\nname boss_pal_veto\nstart_battle 1\nend\n")
            .unwrap();
    rt.register_data_scene(&boss_scene).unwrap();
    assert!(rt.start_event(0x02A2));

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
    assert!(saw_failed);
    assert_eq!(
        rt.effects.cram.view().words,
        saved_before,
        "cancelled boss entry must restore clean saved field palette"
    );
    assert!(rt.effects.cram.view().display);
}

#[test]
fn vetoed_paid_teleport_refunds_tp_and_restores_consumed_item() {
    let (mut rt, _) = sandbox_runtime_with_battles();
    let orig_map = rt.map_id();
    let other_map = rt
        .data()
        .maps()
        .map(|(m, _)| m)
        .find(|m| m.0 != orig_map.0)
        .expect("sandbox pack has at least two maps");

    let pack = PackId::new("tpveto").unwrap();
    let order =
        PackOrderGraph::from_layers(vec![PackId::new("base").unwrap(), pack.clone()], &[]).unwrap();
    let mut builder = PsivModRuntime::builder(order, vec![CapabilitySet::new(); 2]);
    builder.register_hook(
        HookId::new(psiv_data::mods::HOOK_FIELD_MAP_ENTER).unwrap(),
        HookMeta {
            layer: 1,
            pack,
            handler_id: "block_tp".into(),
            phase: HookPhase::Before,
            priority: 0,
        },
        Arc::new(|_, ctx| match ctx.cancel() {
            Ok(()) | Err(HookContextError::CancelNotAllowed) => Ok(()),
            Err(e) => Err(e.to_string()),
        }),
    );
    rt.install_custom_mod_runtime(builder.build().unwrap());

    // 1. Technique (TP) refund on vetoed teleport.
    let leader = rt.game().party_members()[0];
    let tp_before = {
        let stats = rt.game.roster_mut().get_mut(leader).unwrap();
        stats.max_tp = 20;
        stats.curr_tp = 12;
        stats.curr_tp
    };
    rt.test_prepare_travel_technique(leader, 8, other_map.0)
        .unwrap();
    assert_eq!(rt.game().roster().get(leader).unwrap().curr_tp, 4);
    let err = rt.complete_camp_travel().unwrap_err();
    assert!(matches!(err, crate::BridgeError::MapEntryCancelled(_)));
    assert_eq!(
        rt.game().roster().get(leader).unwrap().curr_tp,
        tp_before,
        "TP spent on a vetoed teleport must be refunded"
    );

    // 2. Item (TELEPIPE/ESCAPIPE) refund on vetoed teleport.
    rt.game.inventory_mut().add(crate::TELEPIPE).unwrap();
    let inv_before = *rt.game().inventory().slots();
    rt.test_prepare_travel_item(0, other_map.0).unwrap();
    assert_ne!(*rt.game().inventory().slots(), inv_before);
    let err = rt.complete_camp_travel().unwrap_err();
    assert!(matches!(err, crate::BridgeError::MapEntryCancelled(_)));
    assert_eq!(
        *rt.game().inventory().slots(),
        inv_before,
        "consumed teleport item must be restored on map-entry veto"
    );
}

#[test]
fn declarative_battle_victory_after_hook_reads_resolved_meseta() {
    let scratch = psiv_testkit::scratch_dir("psiv-r3-resolved-meseta");
    let sandbox = psiv_testkit::sandbox_pack();
    let mods_dir = scratch.join("mods");
    std::fs::create_dir_all(&mods_dir).unwrap();

    let mod_dir = mods_dir.join("resmod");
    init_mod_dir(
        &mod_dir,
        &json!({
            "schema_version": 1,
            "id": "resmod",
            "name": "Resolved Meseta Mod",
            "version": "1.0.0",
            "kind": "overlay",
            "capabilities": [CAP_SIM_BATTLE, CAP_SIM_STATE]
        }),
    )
    .unwrap();
    let rules_path = mod_dir.join("patches/rules/res.json");
    std::fs::create_dir_all(rules_path.parent().unwrap()).unwrap();
    std::fs::write(
        &rules_path,
        serde_json::to_string_pretty(&json!({
            "formulas": {
                "battle.victory_meseta": "base_meseta * 2"
            },
            "hooks": {
                "check_resolved": {
                    "hook": "battle.victory",
                    "phase": "after",
                    "when": "resolved_meseta == base_meseta * 2",
                    "commands": [
                        { "op": "set_flag", "key": "resmod:matched_resolved", "flag": true }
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
            id: PackId::new("resmod").unwrap(),
            enabled: true,
        }],
    };
    let plan = catalog.plan(&settings);
    let (overlay, _) = catalog.load_validated(&plan).unwrap();

    let (mut rt, formation_id) = sandbox_runtime_with_battles();
    rt.install_mod_rules(overlay.compiled_rules()).unwrap();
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
    rt.finish_battle_for_outcome(Outcome::Victory, 0);
    assert!(
        rt.mod_state().flag("resmod:matched_resolved"),
        "declarative battle.victory After hook must see resolved_meseta == base_meseta * 2"
    );

    let _ = std::fs::remove_dir_all(&scratch);
}

#[test]
fn quota_exceeding_custom_trigger_does_not_fire_or_start_scene() {
    let scratch = psiv_testkit::scratch_dir("psiv-r3-trigger-quota");
    let sandbox = psiv_testkit::sandbox_pack();
    let mods_dir = scratch.join("mods");
    std::fs::create_dir_all(&mods_dir).unwrap();

    let sandbox_data = GameData::load(&sandbox).unwrap();
    let start_pos = sandbox_data.manifest().game_start.as_ref().unwrap().clone();
    let start_map_file = sandbox_data
        .manifest()
        .maps
        .iter()
        .find(|m| m.id == psiv_data::MapId(start_pos.map.id))
        .unwrap()
        .json
        .clone();

    let mod_dir = mods_dir.join("trigmod");
    init_mod_dir(
        &mod_dir,
        &json!({
            "schema_version": 1,
            "id": "trigmod",
            "name": "Trigger Quota Mod",
            "version": "1.0.0",
            "kind": "overlay",
            "capabilities": [CAP_SIM_STATE]
        }),
    )
    .unwrap();
    let map_patch_path = mod_dir.join("patches").join(&start_map_file);
    std::fs::create_dir_all(map_patch_path.parent().unwrap()).unwrap();
    std::fs::write(
        &map_patch_path,
        serde_json::to_string_pretty(&json!({
            "custom_triggers": {
                "$replace": [
                    {
                        "id": 1,
                        "rect": {
                            "x": start_pos.x_cell,
                            "y": start_pos.y_cell,
                            "width": 1,
                            "height": 1
                        },
                        "event_index": 0x02A9,
                        "once": true,
                        "set_mod_flag": "trigmod:overflow_flag"
                    }
                ]
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let scene_path = mod_dir.join("scenes/trig.script");
    std::fs::create_dir_all(scene_path.parent().unwrap()).unwrap();
    std::fs::write(&scene_path, "scene 0x02A9\nname trig_scene\nwait 1\nend\n").unwrap();

    let catalog = ModCatalog::scan(&sandbox, &Selection::Folder(mods_dir)).unwrap();
    let settings = ModSettings {
        root: None,
        entries: vec![kit_pack::ModEntry {
            id: PackId::new("trigmod").unwrap(),
            enabled: true,
        }],
    };
    let plan = catalog.plan(&settings);
    let (overlay, validated) = catalog.load_validated(&plan).unwrap();

    let mut rt = Runtime::new(
        validated.game_data,
        start_pos.map.id,
        psiv_core::Cell::new(start_pos.x_cell as u16, start_pos.y_cell as u16),
        psiv_core::Direction::Down,
        StepFrames::default(),
    )
    .unwrap();
    for program in overlay.mod_scenes().values() {
        rt.register_data_scene(program).unwrap();
    }
    let max_flags = kit_state::StateLimits::default().max_flags;
    for i in 0..max_flags {
        rt.mod_state_mut()
            .set_flag(format!("trigmod:f{i}"), true)
            .unwrap();
    }

    let events = rt.tick(Input::Neutral);
    assert!(
        !rt.scene_active(),
        "quota-exceeding trigger must NOT start its scene"
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, RuntimeEvent::SceneStartedFromInteraction { .. })),
        "quota-exceeding trigger must NOT emit SceneStartedFromInteraction"
    );
    assert!(!rt.mod_state().flag("trigmod:overflow_flag"));
    assert!(
        rt.fired_custom_triggers.is_empty(),
        "quota-exceeding one-shot trigger must remain unfired"
    );

    let _ = std::fs::remove_dir_all(&scratch);
}

#[test]
fn mod_smoke_retains_exact_equality_for_observe_only_init_hook() {
    let scratch = psiv_testkit::scratch_dir("psiv-r3-smoke-observe");
    let sandbox = psiv_testkit::sandbox_pack();
    let mods_dir = scratch.join("mods");
    std::fs::create_dir_all(&mods_dir).unwrap();

    let mod_dir = mods_dir.join("obsmod");
    init_mod_dir(
        &mod_dir,
        &json!({
            "schema_version": 1,
            "id": "obsmod",
            "name": "Observe Only",
            "version": "1.0.0",
            "kind": "overlay"
        }),
    )
    .unwrap();
    let rules_path = mod_dir.join("patches/rules/obs.json");
    std::fs::create_dir_all(rules_path.parent().unwrap()).unwrap();
    std::fs::write(
        &rules_path,
        serde_json::to_string_pretty(&json!({
            "hooks": {
                "obs_enter": {
                    "hook": "field.map_enter",
                    "phase": "observe",
                    "when": "map_id >= 0"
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
            id: PackId::new("obsmod").unwrap(),
            enabled: true,
        }],
    };
    let plan = catalog.plan(&settings);
    let (overlay, validated) = catalog.load_validated(&plan).unwrap();
    let report = crate::run_mod_smoke_test(&overlay, validated)
        .expect("mod smoke must pass and keep exact equality for observe-only hook");
    assert_eq!(report.mods_checked, 1);

    let _ = std::fs::remove_dir_all(&scratch);
}
