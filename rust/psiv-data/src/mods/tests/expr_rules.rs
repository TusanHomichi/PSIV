//! Phase 1+2 declarative `rules/*.json` mount tests: `kit-expr` formula &
//! rule-table compilation, per-slot ledger provenance, unordered semantic
//! conflict rejection, intentional ordered override, atomic cross-pack
//! ownership validation, and total-conversion root `rules/*.json`.

use super::super::test_fixtures::write_mod_patch;
use super::*;
use crate::mods::rules::{
    CAP_SIM_STATE, FORMULA_PHYSICAL_DAMAGE, FORMULA_VICTORY_MESETA, HOOK_BATTLE_DAMAGE,
    PROVIDER_BATTLE_DAMAGE, RULE_TABLE_DAMAGE_MODIFIERS,
};

#[test]
fn formula_and_rule_table_overrides_compile_with_per_slot_provenance() {
    let (_scratch, base, mods) = synthetic("rules-formula-provenance");
    let m = init_mod(
        &mods,
        "balance",
        &json!({ "capabilities": [CAP_SIM_STATE] }),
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
fn unordered_formula_conflict_across_distinct_rule_files_is_rejected_while_ordered_wins() {
    let (_scratch, base, mods) = synthetic("rules-unordered-formula");
    let a = init_mod(&mods, "alpha", &json!({}));
    write_mod_patch(
        &a,
        "rules/a.json",
        &json!({
            "formulas": { "battle.physical_damage": "default_damage + 10" }
        }),
    );
    let b = init_mod(&mods, "beta", &json!({}));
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
        &super::super::test_fixtures::overlay_json("beta", &json!({ "load_after": ["alpha"] })),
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
    let m = init_mod(&mods, "typo", &json!({}));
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
fn split_ownership_partial_patch_on_declarative_hook_and_script_is_rejected() {
    let (_scratch, base, mods) = synthetic("rules-split-ownership");
    let a = init_mod(&mods, "alpha", &json!({ "capabilities": [CAP_SIM_STATE] }));
    write_mod_patch(
        &a,
        "rules/shared.json",
        &json!({
            "hooks": {
                "on_hit": {
                    "hook": HOOK_BATTLE_DAMAGE,
                    "phase": "before",
                    "priority": 1,
                    "commands": [{ "op": "set_flag", "key": "alpha:hit", "flag": true }]
                }
            }
        }),
    );
    let b = init_mod(
        &mods,
        "beta",
        &json!({ "load_after": ["alpha"], "capabilities": [CAP_SIM_STATE] }),
    );
    // Partial patch changing ONLY `priority` inside alpha's hook row creates
    // split ownership and must be refused.
    write_mod_patch(
        &b,
        "rules/shared.json",
        &json!({
            "hooks": {
                "on_hit": { "priority": 99 }
            }
        }),
    );

    let err = boot(&base, &mods, &all_on(&["alpha", "beta"])).unwrap_err();
    assert!(
        err.detail.contains("split ownership"),
        "expected split ownership rejection, got: {err}"
    );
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

    let m2 = init_mod(&mods, "bad_cancel", &json!({}));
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
    let a = init_mod(&mods, "alpha", &json!({}));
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
    let b = init_mod(&mods, "beta", &json!({}));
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
            "capabilities": [CAP_SIM_STATE]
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
