//! [`BattleFormulaHooks`] adapter bridging `psiv-core`'s zero-dependency battle
//! engine to `kit-expr` formula/rule-table overrides and `kit-runtime` hooks
//! and replaceable subsystem providers.

use kit_expr::{EvalBudget, NoHost, Val, eval};
use kit_runtime::ProviderSlotId;
use psiv_core::battle::{BattleFormulaHooks, DamageDecision, Verdict};
use psiv_data::mods::{
    FORMULA_ESCAPE_CHANCE, FORMULA_HEALING, FORMULA_HIT_CHANCE, FORMULA_PHYSICAL_DAMAGE,
    FORMULA_TECH_DAMAGE, FORMULA_VICTORY_EXP, FORMULA_VICTORY_MESETA, PROVIDER_BATTLE_AI,
    PROVIDER_BATTLE_DAMAGE, PROVIDER_BATTLE_REWARDS, RULE_TABLE_DAMAGE_MODIFIERS,
    RULE_TABLE_REWARD_BONUS,
};

use super::commands::push_diagnostic;
use super::hooks::HookPayload;
use super::wasm::{ProviderEvalOutcome, invoke_wasm_provider};
use super::{PsivModRuntime, PsivProvider};
use psiv_core::ModState;

/// Short-lived adapter implementing [`BattleFormulaHooks`] over a mutable
/// borrow of [`PsivModRuntime`].
pub struct PsivBattleAdapter<'a> {
    runtime: &'a mut PsivModRuntime,
    mod_state: Option<ModState>,
}

impl<'a> PsivBattleAdapter<'a> {
    pub(super) fn new(runtime: &'a mut PsivModRuntime, mod_state: Option<ModState>) -> Self {
        Self { runtime, mod_state }
    }

    fn eval_wasm_provider(
        &mut self,
        slot_name: &str,
        args: (i32, i32, i32, i32),
        context_fields: &[i32],
    ) -> ProviderEvalOutcome {
        let Ok(slot) = ProviderSlotId::new(slot_name) else {
            return ProviderEvalOutcome::Absent;
        };
        let Some(reg) = self.runtime.providers.get(&slot) else {
            return ProviderEvalOutcome::Absent;
        };
        let PsivProvider::Wasm(provider) = &reg.provider else {
            return ProviderEvalOutcome::Absent;
        };
        let provider = provider.clone();
        let granted = self
            .runtime
            .layer_caps
            .get(provider.layer)
            .cloned()
            .unwrap_or_default();
        let empty = ModState::default();
        let state_ref = self.mod_state.as_ref().unwrap_or(&empty);
        invoke_wasm_provider(
            &provider,
            &granted,
            args,
            context_fields,
            state_ref,
            &mut self.runtime.poisoned_wasm_providers,
            &mut self.runtime.diagnostics,
        )
    }

    fn eval_int_formula(&mut self, slot: &str, args: &[Val]) -> Option<i64> {
        let prog = self.runtime.rules.formulas.get(slot)?.clone();
        match eval(&prog, args, EvalBudget::default()) {
            Ok(Val::Int(n)) => Some(n),
            Ok(other) => {
                push_diagnostic(
                    &mut self.runtime.diagnostics,
                    format!("formula `{slot}` returned non-int `{other:?}`; using retail default"),
                );
                None
            }
            Err(err) => {
                push_diagnostic(
                    &mut self.runtime.diagnostics,
                    format!("formula `{slot}` eval failed ({err}); using retail default"),
                );
                None
            }
        }
    }

    fn eval_bool_formula(&mut self, slot: &str, args: &[Val]) -> Option<bool> {
        let prog = self.runtime.rules.formulas.get(slot)?.clone();
        match eval(&prog, args, EvalBudget::default()) {
            Ok(Val::Bool(b)) => Some(b),
            Ok(other) => {
                push_diagnostic(
                    &mut self.runtime.diagnostics,
                    format!("formula `{slot}` returned non-bool `{other:?}`; using retail default"),
                );
                None
            }
            Err(err) => {
                push_diagnostic(
                    &mut self.runtime.diagnostics,
                    format!("formula `{slot}` eval failed ({err}); using retail default"),
                );
                None
            }
        }
    }

    fn eval_int_rule_table(&mut self, slot: &str, args: &[Val]) -> Option<i64> {
        let table = self.runtime.rules.rule_tables.get(slot)?.clone();
        let mut host = NoHost;
        match table.eval_first(args, &mut host, EvalBudget::default()) {
            Ok(Some((_, Val::Int(n)))) => Some(n),
            Ok(None) => None,
            Ok(Some((_, other))) => {
                push_diagnostic(
                    &mut self.runtime.diagnostics,
                    format!("rule table `{slot}` returned non-int `{other:?}`; skipping modifier"),
                );
                None
            }
            Err(err) => {
                push_diagnostic(
                    &mut self.runtime.diagnostics,
                    format!("rule table `{slot}` eval failed ({err}); skipping modifier"),
                );
                None
            }
        }
    }

    fn eval_declarative_provider(&mut self, slot_name: &str, args: &[Val]) -> Option<i64> {
        let slot = ProviderSlotId::new(slot_name).ok()?;
        let reg = self.runtime.providers.get(&slot)?;
        let prov = match &reg.provider {
            PsivProvider::Declarative(p) => (**p).clone(),
            _ => return None,
        };
        if let Some(table) = &prov.rule_table {
            let mut host = NoHost;
            match table.eval_first(args, &mut host, EvalBudget::default()) {
                Ok(Some((_, Val::Int(n)))) => return Some(n),
                Ok(None) => {}
                Ok(Some((_, other))) => {
                    push_diagnostic(
                        &mut self.runtime.diagnostics,
                        format!(
                            "provider `{slot_name}` (`{}`) rule table returned non-int `{other:?}`",
                            prov.provider_id
                        ),
                    );
                }
                Err(err) => {
                    push_diagnostic(
                        &mut self.runtime.diagnostics,
                        format!(
                            "provider `{slot_name}` (`{}`) rule table failed: {err}",
                            prov.provider_id
                        ),
                    );
                }
            }
        }
        if let Some(formula) = &prov.formula {
            match eval(formula, args, EvalBudget::default()) {
                Ok(Val::Int(n)) => return Some(n),
                Ok(other) => {
                    push_diagnostic(
                        &mut self.runtime.diagnostics,
                        format!(
                            "provider `{slot_name}` (`{}`) formula returned non-int `{other:?}`",
                            prov.provider_id
                        ),
                    );
                }
                Err(err) => {
                    push_diagnostic(
                        &mut self.runtime.diagnostics,
                        format!(
                            "provider `{slot_name}` (`{}`) formula failed: {err}",
                            prov.provider_id
                        ),
                    );
                }
            }
        }
        None
    }
}

fn clamp_i16(val: i64) -> i16 {
    val.clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i16
}

fn clamp_u16(val: i64) -> u16 {
    val.clamp(0, i64::from(u16::MAX)) as u16
}

impl BattleFormulaHooks for PsivBattleAdapter<'_> {
    fn physical_damage(
        &mut self,
        attack: u16,
        defence: u16,
        element_factor: u16,
        bonus: u16,
        roll_sum: u16,
        default_damage: i16,
    ) -> DamageDecision {
        let pre_payload = HookPayload::BattleDamage {
            attack,
            defence,
            element_factor,
            bonus,
            roll_sum,
            default_damage,
        };
        let pre = self.runtime.dispatch_pre(&pre_payload);
        if pre.cancelled {
            self.runtime
                .dispatch_post(&pre_payload, true, pre.remaining_budget);
            return DamageDecision::Cancelled;
        }

        let base_args = [
            Val::Int(i64::from(attack)),
            Val::Int(i64::from(defence)),
            Val::Int(i64::from(element_factor)),
            Val::Int(i64::from(bonus)),
            Val::Int(i64::from(roll_sum)),
            Val::Int(i64::from(default_damage)),
        ];

        // If a winning `Replace` handler or WASM provider faulted, fall back
        // directly to untouched retail damage rather than falling through to
        // another mod's formula or rule table.
        let mut provider_faulted = false;
        let mut damage: i64 = if pre.replace_faulted {
            i64::from(default_damage)
        } else if pre.replaced {
            pre.override_value.unwrap_or(i64::from(default_damage))
        } else if let Some(slot) = ProviderSlotId::new(PROVIDER_BATTLE_DAMAGE).ok()
            && let Some(reg) = self.runtime.providers.get(&slot)
        {
            match &reg.provider {
                PsivProvider::DamageCallback(cb) => {
                    let cb = cb.clone();
                    i64::from(cb(
                        attack,
                        defence,
                        element_factor,
                        bonus,
                        roll_sum,
                        default_damage,
                    ))
                }
                PsivProvider::Declarative(_) => self
                    .eval_declarative_provider(PROVIDER_BATTLE_DAMAGE, &base_args)
                    .unwrap_or(i64::from(default_damage)),
                PsivProvider::Wasm(_) => {
                    let wasm_args = (
                        i32::from(attack),
                        i32::from(defence),
                        i32::from(element_factor),
                        i32::from(default_damage),
                    );
                    let fields = [
                        i32::from(attack),
                        i32::from(defence),
                        i32::from(element_factor),
                        i32::from(bonus),
                        i32::from(roll_sum),
                        i32::from(default_damage),
                    ];
                    match self.eval_wasm_provider(PROVIDER_BATTLE_DAMAGE, wasm_args, &fields) {
                        ProviderEvalOutcome::Value(val) => val,
                        ProviderEvalOutcome::Faulted => {
                            provider_faulted = true;
                            i64::from(default_damage)
                        }
                        ProviderEvalOutcome::Absent => i64::from(default_damage),
                    }
                }
                _ => i64::from(default_damage),
            }
        } else if let Some(val) = pre.override_value {
            val
        } else if let Some(val) = self.eval_int_formula(FORMULA_PHYSICAL_DAMAGE, &base_args) {
            val
        } else {
            i64::from(default_damage)
        };

        if !pre.replace_faulted && !provider_faulted {
            let mod_args = [
                Val::Int(i64::from(attack)),
                Val::Int(i64::from(defence)),
                Val::Int(i64::from(element_factor)),
                Val::Int(i64::from(bonus)),
                Val::Int(i64::from(roll_sum)),
                Val::Int(damage),
            ];
            if let Some(modified) = self.eval_int_rule_table(RULE_TABLE_DAMAGE_MODIFIERS, &mod_args)
            {
                damage = modified;
            }
        }

        let resolved = clamp_i16(damage);
        let post_payload = HookPayload::BattleDamage {
            attack,
            defence,
            element_factor,
            bonus,
            roll_sum,
            default_damage: resolved,
        };
        self.runtime
            .dispatch_post(&post_payload, false, pre.remaining_budget);
        DamageDecision::Apply(resolved)
    }

    fn tech_damage(
        &mut self,
        attack: u16,
        defence: u16,
        element_factor: u16,
        bonus: u16,
        roll_sum: u16,
        default_damage: i16,
    ) -> DamageDecision {
        let args = [
            Val::Int(i64::from(attack)),
            Val::Int(i64::from(defence)),
            Val::Int(i64::from(element_factor)),
            Val::Int(i64::from(bonus)),
            Val::Int(i64::from(roll_sum)),
            Val::Int(i64::from(default_damage)),
        ];
        let mut damage = self
            .eval_int_formula(FORMULA_TECH_DAMAGE, &args)
            .unwrap_or(i64::from(default_damage));
        let mod_args = [
            Val::Int(i64::from(attack)),
            Val::Int(i64::from(defence)),
            Val::Int(i64::from(element_factor)),
            Val::Int(i64::from(bonus)),
            Val::Int(i64::from(roll_sum)),
            Val::Int(damage),
        ];
        if let Some(modified) = self.eval_int_rule_table(RULE_TABLE_DAMAGE_MODIFIERS, &mod_args) {
            damage = modified;
        }
        DamageDecision::Apply(clamp_i16(damage))
    }

    fn healing(
        &mut self,
        power_stat: u16,
        power_byte: u16,
        roll_sum: u16,
        default_heal: u16,
    ) -> u16 {
        let args = [
            Val::Int(i64::from(power_stat)),
            Val::Int(i64::from(power_byte)),
            Val::Int(i64::from(roll_sum)),
            Val::Int(i64::from(default_heal)),
        ];
        self.eval_int_formula(FORMULA_HEALING, &args)
            .map_or(default_heal, clamp_u16)
    }

    fn hit_chance(
        &mut self,
        actor: i16,
        target: i16,
        scale: i16,
        miss_le: i16,
        crit_gt: i16,
        roll: u16,
        default_verdict: Verdict,
    ) -> Verdict {
        let default_code = match default_verdict {
            Verdict::Miss => 0,
            Verdict::Normal => 1,
            Verdict::Critical => 2,
        };
        let args = [
            Val::Int(i64::from(actor)),
            Val::Int(i64::from(target)),
            Val::Int(i64::from(scale)),
            Val::Int(i64::from(miss_le)),
            Val::Int(i64::from(crit_gt)),
            Val::Int(i64::from(roll)),
            Val::Int(default_code),
        ];
        match self.eval_int_formula(FORMULA_HIT_CHANCE, &args) {
            Some(0) => Verdict::Miss,
            Some(1) => Verdict::Normal,
            Some(2) => Verdict::Critical,
            Some(other) => {
                push_diagnostic(
                    &mut self.runtime.diagnostics,
                    format!(
                        "formula `{FORMULA_HIT_CHANCE}` returned out-of-range verdict `{other}`; using retail default"
                    ),
                );
                default_verdict
            }
            None => default_verdict,
        }
    }

    fn escape_chance(
        &mut self,
        party_agility: i16,
        run_chance: i16,
        roll: u16,
        default_escaped: bool,
    ) -> bool {
        let args = [
            Val::Int(i64::from(party_agility)),
            Val::Int(i64::from(run_chance)),
            Val::Int(i64::from(roll)),
            Val::Bool(default_escaped),
        ];
        self.eval_bool_formula(FORMULA_ESCAPE_CHANCE, &args)
            .unwrap_or(default_escaped)
    }

    fn allow_victory_rewards(
        &mut self,
        total_exp: u16,
        living_count: u16,
        base_meseta: u16,
        is_vehicle: bool,
    ) -> bool {
        !self.runtime.on_battle_victory_pre_buffered(
            total_exp,
            living_count,
            base_meseta,
            is_vehicle,
        )
    }

    fn victory_exp(
        &mut self,
        total_exp: u16,
        living_count: u16,
        is_vehicle: bool,
        default_each: u16,
    ) -> u16 {
        let args = [
            Val::Int(i64::from(total_exp)),
            Val::Int(i64::from(living_count)),
            Val::Bool(is_vehicle),
            Val::Int(i64::from(default_each)),
        ];
        self.eval_int_formula(FORMULA_VICTORY_EXP, &args)
            .map_or(default_each, clamp_u16)
    }

    fn victory_meseta(
        &mut self,
        base_meseta: u16,
        total_exp: u16,
        living_count: u16,
        is_vehicle: bool,
    ) -> u16 {
        let args = [
            Val::Int(i64::from(base_meseta)),
            Val::Int(i64::from(living_count)),
            Val::Bool(is_vehicle),
        ];
        let mut provider_faulted = false;
        let mut meseta: i64 = if let Some(slot) = ProviderSlotId::new(PROVIDER_BATTLE_REWARDS).ok()
            && let Some(reg) = self.runtime.providers.get(&slot)
        {
            match &reg.provider {
                PsivProvider::RewardsCallback(cb) => {
                    let cb = cb.clone();
                    i64::from(cb(base_meseta, living_count, is_vehicle))
                }
                PsivProvider::Declarative(_) => self
                    .eval_declarative_provider(PROVIDER_BATTLE_REWARDS, &args)
                    .unwrap_or(i64::from(base_meseta)),
                PsivProvider::Wasm(_) => {
                    let wasm_args = (
                        i32::from(base_meseta),
                        i32::from(total_exp),
                        i32::from(living_count),
                        i32::from(is_vehicle),
                    );
                    let fields = [
                        i32::from(base_meseta),
                        i32::from(total_exp),
                        i32::from(living_count),
                        i32::from(is_vehicle),
                    ];
                    match self.eval_wasm_provider(PROVIDER_BATTLE_REWARDS, wasm_args, &fields) {
                        ProviderEvalOutcome::Value(val) => val,
                        ProviderEvalOutcome::Faulted => {
                            provider_faulted = true;
                            i64::from(base_meseta)
                        }
                        ProviderEvalOutcome::Absent => i64::from(base_meseta),
                    }
                }
                _ => i64::from(base_meseta),
            }
        } else if let Some(val) = self.eval_int_formula(FORMULA_VICTORY_MESETA, &args) {
            val
        } else {
            i64::from(base_meseta)
        };

        if !provider_faulted {
            let bonus_args = [
                Val::Int(i64::from(total_exp)),
                Val::Int(i64::from(living_count)),
                Val::Int(i64::from(base_meseta)),
                Val::Bool(is_vehicle),
            ];
            if let Some(bonus) = self.eval_int_rule_table(RULE_TABLE_REWARD_BONUS, &bonus_args) {
                meseta = meseta.saturating_add(bonus);
            }
        }
        clamp_u16(meseta)
    }

    fn enemy_target(
        &mut self,
        enemy_slot: u8,
        living_count: u8,
        round: u16,
        default_index: u8,
    ) -> u8 {
        if living_count == 0 {
            return default_index;
        }
        let Ok(slot) = ProviderSlotId::new(PROVIDER_BATTLE_AI) else {
            return default_index;
        };
        let Some(reg) = self.runtime.providers.get(&slot) else {
            return default_index;
        };
        let chosen = match &reg.provider {
            PsivProvider::AiCallback(cb) => {
                let cb = cb.clone();
                i64::from(cb(enemy_slot, living_count, round, default_index))
            }
            PsivProvider::Declarative(_) => {
                let args = [
                    Val::Int(i64::from(enemy_slot)),
                    Val::Int(i64::from(living_count)),
                    Val::Int(i64::from(round)),
                    Val::Int(i64::from(default_index)),
                ];
                match self.eval_declarative_provider(PROVIDER_BATTLE_AI, &args) {
                    Some(n) => n,
                    None => return default_index,
                }
            }
            _ => return default_index,
        };
        if chosen >= 0 && chosen < i64::from(living_count) {
            chosen as u8
        } else {
            push_diagnostic(
                &mut self.runtime.diagnostics,
                format!(
                    "provider `{PROVIDER_BATTLE_AI}` returned out-of-range target index `{chosen}` (living={living_count}); using retail default"
                ),
            );
            default_index
        }
    }
}
