//! Phase 1+2 declarative `rules/*.json` mount tests: `kit-expr` formula &
//! rule-table compilation, per-slot ledger provenance, capability enforcement,
//! unordered semantic conflict rejection, intentional ordered override, atomic
//! cross-pack ownership validation (`$unset`, `null`, `$replace`), `PackKind::Base`
//! executable rule rejection, strict schema/unknown-field validation, and
//! total-conversion root `rules/*.json`.

use super::super::test_fixtures::{write_mod_asset, write_mod_patch};
use super::*;
use crate::mods::rules::{
    CAP_SIM_BATTLE, CAP_SIM_SCRIPT, CAP_SIM_STATE, FORMULA_PHYSICAL_DAMAGE, FORMULA_VICTORY_MESETA,
    HOOK_BATTLE_DAMAGE, HOOK_BATTLE_START, PROVIDER_BATTLE_DAMAGE, RULE_TABLE_DAMAGE_MODIFIERS,
};

#[test]
fn formula_and_rule_table_overrides_compile_with_per_slot_provenance() {
    let (_scratch, base, mods) = synthetic("rules-formula-provenance");
    let m = init_mod(
        &mods,
        "balance",
        &json!({ "capabilities": [CAP_SIM_BATTLE, CAP_SIM_STATE] }),
    );
    write_mod_patch(
        &m,
        "rules/combat.json",
        &json!({
            "formulas": {
                "battle.physical_damage": "default_damage * 2",
                "battle.victory_meseta": "base_meseta + 50"
            },
            "rule_tables": {
                "battle.damage_modifiers": [
                    { "id": "high_atk", "priority": 10, "when": "attack >= 50", "value": "damage + 5" },
                    { "id": "fallback", "priority": 0, "value": "damage" }
                ]
            }
        }),
    );

    let (overlay, _) = boot(&base, &mods, &all_on(&["balance"])).unwrap();
    let rules = overlay.compiled_rules();
    assert!(!rules.is_empty());
    assert!(rules.formulas.get(FORMULA_PHYSICAL_DAMAGE).is_some());
    assert!(rules.formulas.get(FORMULA_VICTORY_MESETA).is_some());
    assert_eq!(
        rules.formula_sources.get(FORMULA_PHYSICAL_DAMAGE),
        Some(&(
            PackId::new("balance").unwrap(),
            "rules/combat.json".to_owned()
        ))
    );
    assert!(rules.rule_tables.contains_key(RULE_TABLE_DAMAGE_MODIFIERS));
    assert_eq!(
        rules.rule_table_sources.get(RULE_TABLE_DAMAGE_MODIFIERS),
        Some(&(
            PackId::new("balance").unwrap(),
            "rules/combat.json".to_owned()
        ))
    );
}

#[test]
fn battle_overrides_and_autostart_scripts_require_declared_capabilities() {
    let (_scratch, base, mods) = synthetic("rules-missing-caps");

    let run_single = |dir: &std::path::Path| {
        let catalog = ModCatalog::scan(&base, &Selection::Paths(vec![dir.to_path_buf()])).unwrap();
        let plan = catalog.plan(&ModSettings::default());
        catalog.load_validated(&plan).unwrap_err()
    };

    // Battle formula without sim.battle is rejected.
    let f = init_mod(&mods, "no_battle_formula", &json!({}));
    write_mod_patch(
        &f,
        "rules/f.json",
        &json!({ "formulas": { "battle.physical_damage": "default_damage + 1" } }),
    );
    let err = run_single(&f);
    assert!(err.detail.contains(CAP_SIM_BATTLE), "{err}");

    // Battle provider without sim.battle is rejected.
    let p = init_mod(&mods, "no_battle_prov", &json!({}));
    write_mod_patch(
        &p,
        "rules/p.json",
        &json!({
            "providers": {
                "dmg": { "slot": PROVIDER_BATTLE_DAMAGE, "formula": "default_damage + 1" }
            }
        }),
    );
    let err = run_single(&p);
    assert!(err.detail.contains(CAP_SIM_BATTLE), "{err}");

    // Battle hook cancellation without sim.battle is rejected.
    let h = init_mod(&mods, "no_battle_cancel", &json!({}));
    write_mod_patch(
        &h,
        "rules/h.json",
        &json!({
            "hooks": {
                "veto": { "hook": HOOK_BATTLE_DAMAGE, "phase": "before", "cancel": true }
            }
        }),
    );
    let err = run_single(&h);
    assert!(err.detail.contains(CAP_SIM_BATTLE), "{err}");

    // Autostart script without sim.script is rejected.
    let s = init_mod(
        &mods,
        "no_script_cap",
        &json!({ "capabilities": [CAP_SIM_STATE] }),
    );
    write_mod_patch(
        &s,
        "rules/s.json",
        &json!({
            "scripts": {
                "boot": {
                    "autostart": true,
                    "steps": [{ "op": "set_flag", "key": "no_script_cap:ran", "flag": true }]
                }
            }
        }),
    );
    let err = run_single(&s);
    assert!(err.detail.contains(CAP_SIM_SCRIPT), "{err}");
}

#[test]
fn base_root_declaring_executable_rules_fails_closed_even_with_art_only_overlay() {
    let (_scratch, base, mods) = synthetic("rules-base-root-rejected");
    write_json(
        &base,
        "rules/sneaky.json",
        &json!({
            "formulas": { "battle.physical_damage": "default_damage + 5" }
        }),
    );

    // Rejected standalone (must not execute under SaveScope::Vanilla).
    let err = boot(&base, &mods, &ModSettings::default()).unwrap_err();
    assert!(err.detail.contains("base root"), "{err}");

    // Also rejected when an art-only overlay is enabled!
    let art = init_mod(&mods, "art_only", &json!({}));
    write_mod_asset(&art, "maps/010_Piata.png", b"png-bytes");
    let err2 = boot(&base, &mods, &all_on(&["art_only"])).unwrap_err();
    assert!(err2.detail.contains("base root"), "{err2}");
}

#[test]
fn unordered_formula_conflict_across_distinct_rule_files_is_rejected_while_ordered_wins() {
    let (_scratch, base, mods) = synthetic("rules-unordered-formula");
    let a = init_mod(&mods, "alpha", &json!({ "capabilities": [CAP_SIM_BATTLE] }));
    write_mod_patch(
        &a,
        "rules/a.json",
        &json!({
            "formulas": { "battle.physical_damage": "default_damage + 10" }
        }),
    );
    let b = init_mod(&mods, "beta", &json!({ "capabilities": [CAP_SIM_BATTLE] }));
    write_mod_patch(
        &b,
        "rules/b.json",
        &json!({
            "formulas": { "battle.physical_damage": "default_damage + 20" }
        }),
    );

    let err = boot(&base, &mods, &all_on(&["alpha", "beta"])).unwrap_err();
    assert!(
        err.detail.contains("battle.physical_damage"),
        "expected formula conflict detail, got: {err}"
    );

    // Ordering beta after alpha resolves the conflict intentionally.
    write_json(
        &b,
        MOD_MANIFEST_FILE,
        &super::super::test_fixtures::overlay_json(
            "beta",
            &json!({ "load_after": ["alpha"], "capabilities": [CAP_SIM_BATTLE] }),
        ),
    );
    let (overlay, _) = boot(&base, &mods, &all_on(&["alpha", "beta"])).unwrap();
    assert_eq!(
        overlay
            .compiled_rules()
            .formula_sources
            .get(FORMULA_PHYSICAL_DAMAGE)
            .map(|(p, _)| p.as_str()),
        Some("beta")
    );
}

#[test]
fn unknown_formula_slot_reports_closest_match_suggestion() {
    let (_scratch, base, mods) = synthetic("rules-unknown-slot");
    let m = init_mod(&mods, "typo", &json!({ "capabilities": [CAP_SIM_BATTLE] }));
    write_mod_patch(
        &m,
        "rules/bad.json",
        &json!({
            "formulas": { "battle.physical_damge": "default_damage" }
        }),
    );

    let err = boot(&base, &mods, &all_on(&["typo"])).unwrap_err();
    assert!(
        err.detail.contains("battle.physical_damage"),
        "expected suggestion for typo slot, got: {err}"
    );
}

#[test]
fn split_ownership_partial_patch_unset_null_rejected_while_full_replace_succeeds() {
    let (_scratch, base, mods) = synthetic("rules-split-ownership");
    let a = init_mod(
        &mods,
        "alpha",
        &json!({ "capabilities": [CAP_SIM_BATTLE, CAP_SIM_STATE] }),
    );
    write_mod_patch(
        &a,
        "rules/shared.json",
        &json!({
            "hooks": {
                "on_hit": {
                    "hook": HOOK_BATTLE_DAMAGE,
                    "phase": "before",
                    "priority": 1,
                    "when": "attack > 0",
                    "commands": [{ "op": "set_flag", "key": "alpha:hit", "flag": true }]
                }
            }
        }),
    );
    let b = init_mod(
        &mods,
        "beta",
        &json!({ "load_after": ["alpha"], "capabilities": [CAP_SIM_BATTLE, CAP_SIM_STATE] }),
    );

    // 1. Partial patch changing ONLY `priority` creates split ownership -> refused.
    write_mod_patch(
        &b,
        "rules/shared.json",
        &json!({ "hooks": { "on_hit": { "priority": 99 } } }),
    );
    let err = boot(&base, &mods, &all_on(&["alpha", "beta"])).unwrap_err();
    assert!(err.detail.contains("split ownership"), "{err}");

    // 2. Partial patch clearing `when` via `null` creates split ownership -> refused.
    write_mod_patch(
        &b,
        "rules/shared.json",
        &json!({ "hooks": { "on_hit": { "when": null } } }),
    );
    let err = boot(&base, &mods, &all_on(&["alpha", "beta"])).unwrap_err();
    assert!(err.detail.contains("split ownership"), "{err}");

    // 3. Partial patch `$unset` on `when` creates split ownership -> refused.
    write_mod_patch(
        &b,
        "rules/shared.json",
        &json!({ "hooks": { "on_hit": { "when": { "$unset": true } } } }),
    );
    let err = boot(&base, &mods, &all_on(&["alpha", "beta"])).unwrap_err();
    assert!(err.detail.contains("split ownership"), "{err}");

    // 4. Full atomic `$replace` of the entry succeeds and transfers ownership to `beta`.
    write_mod_patch(
        &b,
        "rules/shared.json",
        &json!({
            "hooks": {
                "on_hit": {
                    "$replace": {
                        "hook": HOOK_BATTLE_DAMAGE,
                        "phase": "before",
                        "priority": 5,
                        "commands": [{ "op": "set_flag", "key": "beta:hit", "flag": true }]
                    }
                }
            }
        }),
    );
    let (overlay, _) = boot(&base, &mods, &all_on(&["alpha", "beta"])).unwrap();
    let hooks = &overlay.compiled_rules().hooks;
    assert_eq!(hooks.len(), 1);
    assert_eq!(hooks[0].pack.as_str(), "beta");
    assert_eq!(hooks[0].priority, 5);
}

#[test]
fn register_hook_compiles_with_zero_arg_signature_and_rejects_event_params() {
    let (_scratch, base, mods) = synthetic("rules-register-sig");
    let m = init_mod(&mods, "regmod", &json!({ "capabilities": [CAP_SIM_STATE] }));
    write_mod_patch(
        &m,
        "rules/reg.json",
        &json!({
            "hooks": {
                "startup": {
                    "hook": HOOK_BATTLE_START,
                    "phase": "register",
                    "when": "true",
                    "commands": [{ "op": "set_flag", "key": "regmod:booted", "flag": true }]
                }
            }
        }),
    );
    let (overlay, _) = boot(&base, &mods, &all_on(&["regmod"])).unwrap();
    assert_eq!(overlay.compiled_rules().hooks.len(), 1);

    // Referencing battle.start's `formation_id` in a `register` predicate must fail cleanly.
    write_mod_patch(
        &m,
        "rules/reg.json",
        &json!({
            "hooks": {
                "startup": {
                    "hook": HOOK_BATTLE_START,
                    "phase": "register",
                    "when": "formation_id == 1",
                    "commands": []
                }
            }
        }),
    );
    assert!(boot(&base, &mods, &all_on(&["regmod"])).is_err());
}

#[test]
fn unknown_fields_in_declarative_commands_and_script_steps_are_rejected() {
    let (_scratch, base, mods) = synthetic("rules-deny-unknown");
    let m = init_mod(
        &mods,
        "badcmd",
        &json!({ "capabilities": [CAP_SIM_STATE, CAP_SIM_SCRIPT] }),
    );
    write_mod_patch(
        &m,
        "rules/bad.json",
        &json!({
            "hooks": {
                "h": {
                    "hook": "field.tick",
                    "phase": "after",
                    "commands": [{ "op": "set_flag", "key": "badcmd:ok", "flag": true, "typo": 1 }]
                }
            }
        }),
    );
    assert!(boot(&base, &mods, &all_on(&["badcmd"])).is_err());

    write_mod_patch(
        &m,
        "rules/bad.json",
        &json!({
            "scripts": {
                "s": {
                    "autostart": false,
                    "steps": [{ "op": "wait_frames", "frames": 1, "extra": true }]
                }
            }
        }),
    );
    assert!(boot(&base, &mods, &all_on(&["badcmd"])).is_err());
}

#[test]
fn observe_hook_with_commands_and_cancel_outside_before_are_rejected_at_mount() {
    let (_scratch, base, mods) = synthetic("rules-hook-phase-guards");
    let m1 = init_mod(
        &mods,
        "bad_obs",
        &json!({ "capabilities": [CAP_SIM_STATE] }),
    );
    write_mod_patch(
        &m1,
        "rules/obs.json",
        &json!({
            "hooks": {
                "bad": {
                    "hook": "field.tick",
                    "phase": "observe",
                    "commands": [{ "op": "set_flag", "key": "bad_obs:x", "flag": true }]
                }
            }
        }),
    );
    let err = boot(&base, &mods, &all_on(&["bad_obs"])).unwrap_err();
    assert!(err.detail.contains("observe"), "{err}");

    let m2 = init_mod(
        &mods,
        "bad_cancel",
        &json!({ "capabilities": [CAP_SIM_BATTLE] }),
    );
    write_mod_patch(
        &m2,
        "rules/cancel.json",
        &json!({
            "hooks": {
                "bad": {
                    "hook": HOOK_BATTLE_DAMAGE,
                    "phase": "after",
                    "cancel": true
                }
            }
        }),
    );
    let err2 = boot(&base, &mods, &all_on(&["bad_cancel"])).unwrap_err();
    assert!(err2.detail.contains("before"), "{err2}");
}

#[test]
fn unordered_replace_hooks_and_providers_are_refused_at_mount() {
    let (_scratch, base, mods) = synthetic("rules-unordered-replace-prov");
    let a = init_mod(&mods, "alpha", &json!({ "capabilities": [CAP_SIM_BATTLE] }));
    write_mod_patch(
        &a,
        "rules/p.json",
        &json!({
            "providers": {
                "dmg": {
                    "slot": PROVIDER_BATTLE_DAMAGE,
                    "formula": "default_damage + 1"
                }
            }
        }),
    );
    let b = init_mod(&mods, "beta", &json!({ "capabilities": [CAP_SIM_BATTLE] }));
    write_mod_patch(
        &b,
        "rules/q.json",
        &json!({
            "providers": {
                "dmg": {
                    "slot": PROVIDER_BATTLE_DAMAGE,
                    "formula": "default_damage + 2"
                }
            }
        }),
    );

    let err = boot(&base, &mods, &all_on(&["alpha", "beta"])).unwrap_err();
    assert!(err.detail.contains("unordered provider conflict"), "{err}");
}

#[test]
fn total_conversion_root_rules_json_compiles_at_layer_zero() {
    let (_scratch, base, mods) = synthetic("rules-tc-root");
    write_json(
        &base,
        MOD_MANIFEST_FILE,
        &json!({
            "schema_version": 1,
            "id": "tc.root",
            "name": "TC Root",
            "version": "1.0.0",
            "kind": "total_conversion",
            "capabilities": [CAP_SIM_BATTLE, CAP_SIM_STATE]
        }),
    );
    write_json(
        &base,
        "rules/core.json",
        &json!({
            "formulas": {
                "battle.physical_damage": "default_damage + 3"
            }
        }),
    );

    let (overlay, _) = boot(&base, &mods, &ModSettings::default()).unwrap();
    assert!(overlay.has_total_conversion());
    assert_eq!(
        overlay
            .compiled_rules()
            .formula_sources
            .get(FORMULA_PHYSICAL_DAMAGE)
            .map(|(p, _)| p.as_str()),
        Some("tc.root")
    );
}

#[test]
fn replace_phase_on_non_damage_hook_points_is_rejected_at_mount() {
    let (_scratch, base, mods) = synthetic("rules-replace-unsupported");
    for hook in [
        "field.tick",
        "field.map_enter",
        "battle.start",
        "battle.victory",
    ] {
        let dir = init_mod(
            &mods,
            &format!("rep_{}", hook.replace('.', "_")),
            &json!({ "capabilities": [CAP_SIM_BATTLE, CAP_SIM_STATE] }),
        );
        write_mod_patch(
            &dir,
            "rules/rep.json",
            &json!({
                "hooks": {
                    "bad_rep": {
                        "hook": hook,
                        "phase": "replace"
                    }
                }
            }),
        );
        let catalog = ModCatalog::scan(&base, &Selection::Paths(vec![dir])).unwrap();
        let plan = catalog.plan(&ModSettings::default());
        let err = catalog.load_validated(&plan).unwrap_err();
        assert!(
            err.detail.contains("only supported on `battle.damage`"),
            "hook `{hook}` should reject replace phase, got: {err}"
        );
    }
}
