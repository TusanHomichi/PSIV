//! End-to-end runtime integration tests for Phase 3 (`kit-wasm`) providers:
//! valid override in real `Runtime::battle_round`, `"psiv"` host ABI
//! (`read_context_field`, own-pack `read_flag` & `read_var`, foreign namespace
//! denial), infinite-loop fuel exhaustion -> poisoning -> direct retail
//! fallback bypassing competing `kit-expr` formulas, and transient reset.

use std::sync::Arc;

use psiv_core::StepFrames;
use psiv_core::battle::{BattleEvent, Command, RoundOrders};
use psiv_data::mods::{CAP_SIM_BATTLE, CAP_WASM_BATTLE, ModCatalog, Selection, init_mod_dir};
use psiv_data::{BattleFiles, GameData, ModSettings};
use serde_json::json;

use crate::Runtime;

fn push_uleb(out: &mut Vec<u8>, mut val: usize) {
    loop {
        let mut byte = (val & 0x7F) as u8;
        val >>= 7;
        if val != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if val == 0 {
            break;
        }
    }
}

fn push_section(out: &mut Vec<u8>, id: u8, body: &[u8]) {
    out.push(id);
    push_uleb(out, body.len());
    out.extend_from_slice(body);
}

fn push_str(out: &mut Vec<u8>, s: &str) {
    push_uleb(out, s.len());
    out.extend_from_slice(s.as_bytes());
}

/// Pure WASM module returning `param3 + 25` (`default_damage + 25`).
fn wasm_plus_25() -> Vec<u8> {
    let mut out = vec![0x00, 0x61, 0x73, 0x6D, 0x01, 0x00, 0x00, 0x00];
    push_section(&mut out, 1, &[1, 0x60, 4, 0x7F, 0x7F, 0x7F, 0x7F, 1, 0x7F]);
    push_section(&mut out, 3, &[1, 0]);
    let mut exp = vec![1];
    push_str(&mut exp, "calc");
    exp.extend_from_slice(&[0x00, 0]);
    push_section(&mut out, 7, &exp);
    let body = [0u8, 0x20, 0x03, 0x41, 25, 0x6A, 0x0B];
    let mut code = vec![1];
    push_uleb(&mut code, body.len());
    code.extend_from_slice(&body);
    push_section(&mut out, 10, &code);
    out
}

/// Infinite-loop WASM module that always exhausts fuel.
fn wasm_infinite_loop() -> Vec<u8> {
    let mut out = vec![0x00, 0x61, 0x73, 0x6D, 0x01, 0x00, 0x00, 0x00];
    push_section(&mut out, 1, &[1, 0x60, 4, 0x7F, 0x7F, 0x7F, 0x7F, 1, 0x7F]);
    push_section(&mut out, 3, &[1, 0]);
    let mut exp = vec![1];
    push_str(&mut exp, "spin");
    exp.extend_from_slice(&[0x00, 0]);
    push_section(&mut out, 7, &exp);
    // 0 locals, loop (void), br 0, end, i32.const 0, end
    let body = [0u8, 0x03, 0x40, 0x0C, 0x00, 0x0B, 0x41, 0x00, 0x0B];
    let mut code = vec![1];
    push_uleb(&mut code, body.len());
    code.extend_from_slice(&body);
    push_section(&mut out, 10, &code);
    out
}

/// WASM module calling `psiv.read_context_field(5)` (`default_damage`),
/// `psiv.read_flag(0, flag_key.len()) * 10`, and `psiv.read_var(32, var_key.len())`,
/// returning their sum.
fn wasm_host_abi(flag_key: &str, var_key: &str) -> Vec<u8> {
    let mut out = vec![0x00, 0x61, 0x73, 0x6D, 0x01, 0x00, 0x00, 0x00];
    // Type 0: (i32) -> i32  [read_context_field]
    // Type 1: (i32, i32) -> i32  [read_flag, read_var]
    // Type 2: (i32, i32, i32, i32) -> i32  [calc]
    let mut types = vec![3];
    types.extend_from_slice(&[0x60, 1, 0x7F, 1, 0x7F]);
    types.extend_from_slice(&[0x60, 2, 0x7F, 0x7F, 1, 0x7F]);
    types.extend_from_slice(&[0x60, 4, 0x7F, 0x7F, 0x7F, 0x7F, 1, 0x7F]);
    push_section(&mut out, 1, &types);

    // Imports: fn 0 = read_context_field, fn 1 = read_flag, fn 2 = read_var
    let mut imp = vec![3];
    for (name, ty) in [
        ("read_context_field", 0u8),
        ("read_flag", 1u8),
        ("read_var", 1u8),
    ] {
        push_str(&mut imp, "psiv");
        push_str(&mut imp, name);
        imp.extend_from_slice(&[0x00, ty]);
    }
    push_section(&mut out, 2, &imp);

    // Function 3 (defined index 0) has type 2
    push_section(&mut out, 3, &[1, 2]);
    // Memory: 1 page min, 1 page max
    push_section(&mut out, 5, &[1, 0x01, 1, 1]);
    // Exports: "memory" (mem 0), "calc" (func 3)
    let mut exp = vec![2];
    push_str(&mut exp, "memory");
    exp.extend_from_slice(&[0x02, 0]);
    push_str(&mut exp, "calc");
    exp.extend_from_slice(&[0x00, 3]);
    push_section(&mut out, 7, &exp);

    // Code for fn 3:
    //   call 0 (i32.const 5)                  -> default_damage
    //   call 1 (i32.const 0, flag_key.len)    -> flag (0/1)
    //   i32.const 10; i32.mul; i32.add
    //   call 2 (i32.const 32, var_key.len)    -> var
    //   i32.add; end
    let mut body = vec![0u8];
    body.extend_from_slice(&[0x41, 5, 0x10, 0]);
    body.extend_from_slice(&[0x41, 0, 0x41, flag_key.len() as u8, 0x10, 1]);
    body.extend_from_slice(&[0x41, 10, 0x6C, 0x6A]);
    body.extend_from_slice(&[0x41, 32, 0x41, var_key.len() as u8, 0x10, 2]);
    body.extend_from_slice(&[0x6A, 0x0B]);
    let mut code = vec![1];
    push_uleb(&mut code, body.len());
    code.extend_from_slice(&body);
    push_section(&mut out, 10, &code);

    // Active data segments at offset 0 (flag_key) and offset 32 (var_key).
    let mut data = vec![2];
    // segment 0 at mem 0, offset 0
    data.extend_from_slice(&[0x00, 0x41, 0, 0x0B]);
    push_uleb(&mut data, flag_key.len());
    data.extend_from_slice(flag_key.as_bytes());
    // segment 1 at mem 0, offset 32
    data.extend_from_slice(&[0x00, 0x41, 32, 0x0B]);
    push_uleb(&mut data, var_key.len());
    data.extend_from_slice(var_key.as_bytes());
    push_section(&mut out, 11, &data);

    out
}

fn first_party_damage(events: &[BattleEvent]) -> u16 {
    events
        .iter()
        .find_map(|ev| match *ev {
            BattleEvent::Resolved {
                actor,
                damage: Some(amount),
                ..
            } if actor.get() < 5 => Some(amount),
            _ => None,
        })
        .expect("party should deal damage")
}

fn build_battle_runtime(data: GameData, battles: &BattleFiles) -> (Runtime, u16) {
    let data = Arc::new(data);
    let start = data.manifest().game_start.as_ref().unwrap();
    let mut rt = Runtime::new(
        Arc::clone(&data),
        start.map.id,
        psiv_core::Cell::new(start.x_cell as u16, start.y_cell as u16),
        psiv_core::Direction::Down,
        StepFrames::default(),
    )
    .unwrap();
    rt.enable_battles(battles).unwrap();
    let formation_id = battles.formations.formations[0].id.unwrap();
    (rt, formation_id)
}

fn run_single_attack_round(runtime: &mut Runtime, formation_id: u16) -> u16 {
    let party = runtime.battle_party();
    let party_len = party.len();
    runtime.start_battle(formation_id, party).unwrap();
    let mut cmds = vec![Command::Defend; party_len];
    cmds[0] = Command::Attack;
    let events = runtime.battle_round(&RoundOrders::Commands(cmds)).unwrap();
    first_party_damage(&events)
}

#[test]
fn wasm_provider_overrides_real_battle_damage_and_host_abi_enforces_namespace() {
    let scratch = psiv_testkit::scratch_dir("rt-wasm-battle");
    let sandbox = psiv_testkit::sandbox_pack();

    // Baseline retail damage on unmodified sandbox.
    let base_data = GameData::load(&sandbox).unwrap();
    let base_battles = BattleFiles::load(&sandbox).unwrap();
    let (mut vanilla, formation_id) = build_battle_runtime(base_data, &base_battles);
    let retail_dmg = run_single_attack_round(&mut vanilla, formation_id);

    // 1. Valid WASM host-ABI provider reading context_field + own flag + own var.
    let mod_dir = scratch.join("wasm-abi");
    init_mod_dir(
        &mod_dir,
        &json!({
            "schema_version": 1,
            "id": "wasm-abi",
            "name": "WASM ABI",
            "version": "1.0.0",
            "kind": "overlay",
            "capabilities": [CAP_SIM_BATTLE, CAP_WASM_BATTLE]
        }),
    )
    .unwrap();
    std::fs::create_dir_all(mod_dir.join("assets/wasm")).unwrap();
    std::fs::write(
        mod_dir.join("assets/wasm/abi.wasm"),
        wasm_host_abi("boost", "wasm-abi:bonus"),
    )
    .unwrap();
    std::fs::create_dir_all(mod_dir.join("patches/rules")).unwrap();
    std::fs::write(
        mod_dir.join("patches/rules/wasm.json"),
        serde_json::to_vec(&json!({
            "wasm_providers": {
                "battle.damage": {
                    "module": "wasm/abi.wasm",
                    "export": "calc",
                    "call_fuel": 50000
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let catalog = ModCatalog::scan(&sandbox, &Selection::Paths(vec![mod_dir])).unwrap();
    let plan = catalog.plan(&ModSettings::default());
    let (overlay, validated) = catalog.load_validated(&plan).unwrap();

    let (mut modded, modded_formation) = build_battle_runtime(
        validated.game_data,
        validated.battle_files.as_ref().unwrap(),
    );
    modded.install_mod_rules(overlay.compiled_rules()).unwrap();
    modded
        .mod_state_mut()
        .set_flag("wasm-abi:boost", true)
        .unwrap();
    modded.mod_state_mut().set_var("wasm-abi:bonus", 7).unwrap();
    let abi_dmg = run_single_attack_round(&mut modded, modded_formation);
    assert_eq!(
        abi_dmg,
        retail_dmg + 10 + 7,
        "WASM host ABI should add +10 (flag) +7 (var) to default damage"
    );
    assert!(modded.mod_runtime().diagnostics().is_empty());

    // 2. Foreign namespace read traps, poisons the provider, and falls back directly to retail.
    let evil_dir = scratch.join("wasm-foreign");
    init_mod_dir(
        &evil_dir,
        &json!({
            "schema_version": 1,
            "id": "wasm-foreign",
            "name": "WASM Foreign",
            "version": "1.0.0",
            "kind": "overlay",
            "capabilities": [CAP_SIM_BATTLE, CAP_WASM_BATTLE]
        }),
    )
    .unwrap();
    std::fs::create_dir_all(evil_dir.join("assets/wasm")).unwrap();
    std::fs::write(
        evil_dir.join("assets/wasm/foreign.wasm"),
        wasm_host_abi("boost", "other-pack:secret"),
    )
    .unwrap();
    std::fs::create_dir_all(evil_dir.join("patches/rules")).unwrap();
    std::fs::write(
        evil_dir.join("patches/rules/wasm.json"),
        serde_json::to_vec(&json!({
            "wasm_providers": {
                "battle.damage": {
                    "module": "wasm/foreign.wasm",
                    "export": "calc"
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let cat2 = ModCatalog::scan(&sandbox, &Selection::Paths(vec![evil_dir])).unwrap();
    let plan2 = cat2.plan(&ModSettings::default());
    let (ov2, val2) = cat2.load_validated(&plan2).unwrap();
    let (mut rt_foreign, foreign_formation) =
        build_battle_runtime(val2.game_data, val2.battle_files.as_ref().unwrap());
    rt_foreign.install_mod_rules(ov2.compiled_rules()).unwrap();
    let foreign_dmg = run_single_attack_round(&mut rt_foreign, foreign_formation);
    assert_eq!(foreign_dmg, retail_dmg);
    assert!(
        rt_foreign
            .mod_runtime()
            .is_wasm_provider_poisoned("wasm:wasm-foreign:battle.damage")
    );
    assert_eq!(rt_foreign.mod_runtime().diagnostics().len(), 1);
}

#[test]
fn wasm_fuel_exhaustion_poisons_and_falls_back_directly_to_retail_bypassing_expr_formula() {
    let scratch = psiv_testkit::scratch_dir("rt-wasm-fuel");
    let sandbox = psiv_testkit::sandbox_pack();

    let base_data = GameData::load(&sandbox).unwrap();
    let base_battles = BattleFiles::load(&sandbox).unwrap();
    let (mut vanilla, formation_id) = build_battle_runtime(base_data, &base_battles);
    let retail_dmg = run_single_attack_round(&mut vanilla, formation_id);

    // Competing kit-expr mod that adds +500 physical damage and +50 rule table bonus.
    let expr_mod = scratch.join("expr-rival");
    init_mod_dir(
        &expr_mod,
        &json!({
            "schema_version": 1,
            "id": "expr-rival",
            "name": "Expr Rival",
            "version": "1.0.0",
            "kind": "overlay",
            "capabilities": [CAP_SIM_BATTLE]
        }),
    )
    .unwrap();
    std::fs::create_dir_all(expr_mod.join("patches/rules")).unwrap();
    std::fs::write(
        expr_mod.join("patches/rules/expr.json"),
        serde_json::to_vec(&json!({
            "formulas": { "battle.physical_damage": "default_damage + 500" },
            "rule_tables": {
                "battle.damage_modifiers": [{ "value": "damage + 50" }]
            }
        }))
        .unwrap(),
    )
    .unwrap();

    // Infinite-loop WASM provider ordered after expr-rival.
    let spin_mod = scratch.join("wasm-spin");
    init_mod_dir(
        &spin_mod,
        &json!({
            "schema_version": 1,
            "id": "wasm-spin",
            "name": "WASM Spin",
            "version": "1.0.0",
            "kind": "overlay",
            "capabilities": [CAP_SIM_BATTLE, CAP_WASM_BATTLE],
            "load_after": ["expr-rival"]
        }),
    )
    .unwrap();
    std::fs::create_dir_all(spin_mod.join("assets/wasm")).unwrap();
    std::fs::write(spin_mod.join("assets/wasm/spin.wasm"), wasm_infinite_loop()).unwrap();
    std::fs::create_dir_all(spin_mod.join("patches/rules")).unwrap();
    std::fs::write(
        spin_mod.join("patches/rules/wasm.json"),
        serde_json::to_vec(&json!({
            "wasm_providers": {
                "battle.damage": {
                    "module": "wasm/spin.wasm",
                    "export": "spin",
                    "call_fuel": 500
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let catalog = ModCatalog::scan(&sandbox, &Selection::Paths(vec![expr_mod, spin_mod])).unwrap();
    let plan = catalog.plan(&ModSettings::default());
    let (overlay, validated) = catalog.load_validated(&plan).unwrap();

    let (mut rt_a, spin_formation) = build_battle_runtime(
        validated.game_data.clone(),
        validated.battle_files.as_ref().unwrap(),
    );
    rt_a.install_mod_rules(overlay.compiled_rules()).unwrap();

    // Second independent runtime built from the SAME compiled rules must NOT share poison state!
    let (mut rt_b, _) = build_battle_runtime(
        validated.game_data,
        validated.battle_files.as_ref().unwrap(),
    );
    rt_b.install_mod_rules(overlay.compiled_rules()).unwrap();

    let dmg = run_single_attack_round(&mut rt_a, spin_formation);
    assert_eq!(
        dmg, retail_dmg,
        "fuel-exhausted WASM provider must fall back directly to retail, bypassing expr-rival"
    );
    assert!(
        rt_a.mod_runtime()
            .is_wasm_provider_poisoned("wasm:wasm-spin:battle.damage")
    );
    assert!(
        !rt_b
            .mod_runtime()
            .is_wasm_provider_poisoned("wasm:wasm-spin:battle.damage"),
        "poison state must be per-runtime, not shared across instances"
    );
    // Diagnostic is deduplicated across multiple attacks in the round.
    assert_eq!(rt_a.mod_runtime().diagnostics().len(), 1);
    assert!(
        rt_a.mod_runtime().diagnostics()[0].contains("fuel")
            || rt_a.mod_runtime().diagnostics()[0].contains("faulted"),
        "{:?}",
        rt_a.mod_runtime().diagnostics()
    );

    // reset_transient_state clears poison & diagnostics cleanly.
    rt_a.mod_runtime.reset_transient_state();
    assert!(
        !rt_a
            .mod_runtime()
            .is_wasm_provider_poisoned("wasm:wasm-spin:battle.damage")
    );
    assert!(rt_a.mod_runtime().diagnostics().is_empty());

    // Sanity-check pure WASM module works end-to-end too.
    let plus_dir = scratch.join("wasm-plus");
    init_mod_dir(
        &plus_dir,
        &json!({
            "schema_version": 1,
            "id": "wasm-plus",
            "name": "WASM Plus",
            "version": "1.0.0",
            "kind": "overlay",
            "capabilities": [CAP_SIM_BATTLE, CAP_WASM_BATTLE]
        }),
    )
    .unwrap();
    std::fs::create_dir_all(plus_dir.join("assets/wasm")).unwrap();
    std::fs::write(plus_dir.join("assets/wasm/plus.wasm"), wasm_plus_25()).unwrap();
    std::fs::create_dir_all(plus_dir.join("patches/rules")).unwrap();
    std::fs::write(
        plus_dir.join("patches/rules/wasm.json"),
        serde_json::to_vec(&json!({
            "wasm_providers": {
                "battle.damage": { "module": "wasm/plus.wasm", "export": "calc" }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let cat_plus = ModCatalog::scan(&sandbox, &Selection::Paths(vec![plus_dir])).unwrap();
    let plan_plus = cat_plus.plan(&ModSettings::default());
    let (ov_plus, val_plus) = cat_plus.load_validated(&plan_plus).unwrap();
    let (mut rt_plus, plus_formation) =
        build_battle_runtime(val_plus.game_data, val_plus.battle_files.as_ref().unwrap());
    rt_plus.install_mod_rules(ov_plus.compiled_rules()).unwrap();
    assert_eq!(
        run_single_attack_round(&mut rt_plus, plus_formation),
        retail_dmg + 25
    );
}

#[test]
fn wasm_rewards_fault_falls_back_directly_to_retail_and_cached_module_survives_disk_overwrite() {
    use psiv_core::battle::BattleFormulaHooks as _;

    let scratch = psiv_testkit::scratch_dir("rt-wasm-rewards-and-cache");
    let sandbox = psiv_testkit::sandbox_pack();

    // 1. WASM battle.rewards fault isolation: infinite-loop WASM rewards provider
    //    ordered after a competing expr victory_meseta formula + reward_bonus table
    //    must fall back DIRECTLY to untouched retail meseta (not the expr formula!).
    let expr_rewards = scratch.join("expr-rewards");
    init_mod_dir(
        &expr_rewards,
        &json!({
            "schema_version": 1,
            "id": "expr-rewards",
            "name": "Expr Rewards",
            "version": "1.0.0",
            "kind": "overlay",
            "capabilities": [CAP_SIM_BATTLE]
        }),
    )
    .unwrap();
    std::fs::create_dir_all(expr_rewards.join("patches/rules")).unwrap();
    std::fs::write(
        expr_rewards.join("patches/rules/expr.json"),
        serde_json::to_vec(&json!({
            "formulas": { "battle.victory_meseta": "base_meseta + 900" },
            "rule_tables": {
                "battle.reward_bonus": [{ "value": "base_meseta + 123" }]
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let spin_rewards = scratch.join("wasm-spin-rewards");
    init_mod_dir(
        &spin_rewards,
        &json!({
            "schema_version": 1,
            "id": "wasm-spin-rewards",
            "name": "WASM Spin Rewards",
            "version": "1.0.0",
            "kind": "overlay",
            "capabilities": [CAP_SIM_BATTLE, CAP_WASM_BATTLE],
            "load_after": ["expr-rewards"]
        }),
    )
    .unwrap();
    std::fs::create_dir_all(spin_rewards.join("assets/wasm")).unwrap();
    std::fs::write(
        spin_rewards.join("assets/wasm/spin.wasm"),
        wasm_infinite_loop(),
    )
    .unwrap();
    std::fs::create_dir_all(spin_rewards.join("patches/rules")).unwrap();
    std::fs::write(
        spin_rewards.join("patches/rules/wasm.json"),
        serde_json::to_vec(&json!({
            "wasm_providers": {
                "battle.rewards": {
                    "module": "wasm/spin.wasm",
                    "export": "spin",
                    "call_fuel": 500
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let cat = ModCatalog::scan(
        &sandbox,
        &Selection::Paths(vec![expr_rewards, spin_rewards]),
    )
    .unwrap();
    let plan = cat.plan(&ModSettings::default());
    let (overlay, validated) = cat.load_validated(&plan).unwrap();
    let (mut rt, _) = build_battle_runtime(
        validated.game_data,
        validated.battle_files.as_ref().unwrap(),
    );
    rt.install_mod_rules(overlay.compiled_rules()).unwrap();

    let meseta = rt
        .mod_runtime
        .battle_adapter()
        .victory_meseta(250, 100, 4, false);
    assert_eq!(
        meseta, 250,
        "faulted WASM battle.rewards must bypass competing expr formula & reward_bonus table"
    );
    assert!(
        rt.mod_runtime()
            .is_wasm_provider_poisoned("wasm:wasm-spin-rewards:battle.rewards")
    );
    assert_eq!(rt.mod_runtime().diagnostics().len(), 1);

    // 2. Post-mount `.wasm` file replacement on disk does NOT affect already-mounted
    //    `Arc<CompiledModule>` execution (zero disk reopen at runtime).
    let base_data = GameData::load(&sandbox).unwrap();
    let base_battles = BattleFiles::load(&sandbox).unwrap();
    let (mut vanilla, formation_id) = build_battle_runtime(base_data, &base_battles);
    let retail_dmg = run_single_attack_round(&mut vanilla, formation_id);

    let cache_dir = scratch.join("wasm-cache-check");
    init_mod_dir(
        &cache_dir,
        &json!({
            "schema_version": 1,
            "id": "wasm-cache-check",
            "name": "WASM Cache Check",
            "version": "1.0.0",
            "kind": "overlay",
            "capabilities": [CAP_SIM_BATTLE, CAP_WASM_BATTLE]
        }),
    )
    .unwrap();
    let wasm_path = cache_dir.join("assets/wasm/plus.wasm");
    std::fs::create_dir_all(wasm_path.parent().unwrap()).unwrap();
    std::fs::write(&wasm_path, wasm_plus_25()).unwrap();
    std::fs::create_dir_all(cache_dir.join("patches/rules")).unwrap();
    std::fs::write(
        cache_dir.join("patches/rules/wasm.json"),
        serde_json::to_vec(&json!({
            "wasm_providers": {
                "battle.damage": { "module": "wasm/plus.wasm", "export": "calc" }
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let cat_cache = ModCatalog::scan(&sandbox, &Selection::Paths(vec![cache_dir])).unwrap();
    let plan_cache = cat_cache.plan(&ModSettings::default());
    let (ov_cache, val_cache) = cat_cache.load_validated(&plan_cache).unwrap();

    // Corrupt/replace the on-disk `.wasm` AFTER staging/mount!
    std::fs::write(&wasm_path, b"not valid wasm bytes anymore").unwrap();

    let (mut rt_cache, cache_formation) = build_battle_runtime(
        val_cache.game_data,
        val_cache.battle_files.as_ref().unwrap(),
    );
    rt_cache
        .install_mod_rules(ov_cache.compiled_rules())
        .unwrap();
    assert_eq!(
        run_single_attack_round(&mut rt_cache, cache_formation),
        retail_dmg + 25,
        "runtime must execute staged Arc<CompiledModule> without reopening disk bytes"
    );
}
