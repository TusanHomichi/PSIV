//! Zero-dependency pure-Rust battle formula hook seam.
//!
//! When no mod overrides battle formulas, hooks, or providers, callers pass
//! `None` so every battle calculation runs the exact untouched retail 68000
//! code path with zero overhead and bit-identical RNG behavior.
//!
//! When a mod runtime (`psiv-runtime`) supplies compiled `kit-expr` formula
//! overrides, rule tables, `kit-runtime` hooks, or replaceable providers, it
//! passes an adapter implementing [`BattleFormulaHooks`] into
//! [`super::Battle::round_with_hooks`].

use super::chances::Verdict;

/// Outcome of a physical damage hook/formula evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DamageDecision {
    /// Apply raw signed damage word (subsequently passed through `clamp_damage`).
    Apply(i16),
    /// A `Before` hook cancelled the damage application.
    Cancelled,
}

/// Victory-hook settlement state recorded on [`super::Battle`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VictoryHookState {
    /// Overridden victory meseta payout (preserving `Battle::pools().meseta`).
    pub meseta_override: Option<u16>,
    /// True once `allow_victory_rewards` ran during victory settlement.
    pub checked: bool,
    /// True if `allow_victory_rewards` cancelled victory rewards/presentation.
    pub cancelled: bool,
}

impl VictoryHookState {
    /// Applies optional victory hooks (`allow_victory_rewards`, `victory_exp`,
    /// `victory_meseta`) and returns whether `BattleEvent::Rewarded` should be
    /// emitted.
    pub(crate) fn apply<H: BattleFormulaHooks + ?Sized>(
        &mut self,
        split: &mut super::rewards::Split,
        vehicle: bool,
        hooks: Option<&mut H>,
    ) -> bool {
        let Some(h) = hooks else {
            return true;
        };
        let living = u16::try_from(split.recipients.len()).unwrap_or(u16::MAX);
        self.checked = true;
        if !h.allow_victory_rewards(split.total, living, split.meseta, vehicle) {
            self.cancelled = true;
            return false;
        }
        split.each = h.victory_exp(split.total, living, vehicle, split.each);
        let meseta = h.victory_meseta(split.meseta, split.total, living, vehicle);
        if meseta != split.meseta {
            split.meseta = meseta;
            self.meseta_override = Some(meseta);
        }
        true
    }
}

/// Optional mod override callbacks for PSIV's battle math and rewards.
///
/// Every method receives the exact retail inputs and retail default result
/// (after retail RNG draws have already been consumed), defaulting to the
/// untouched retail value.
pub trait BattleFormulaHooks {
    /// Evaluates physical damage (`battle.physical_damage` / `battle.damage`).
    fn physical_damage(
        &mut self,
        _attack: u16,
        _defence: u16,
        _element_factor: u16,
        _bonus: u16,
        _roll_sum: u16,
        default_damage: i16,
    ) -> DamageDecision {
        DamageDecision::Apply(default_damage)
    }

    /// Evaluates technique damage (`battle.tech_damage`).
    fn tech_damage(
        &mut self,
        _attack: u16,
        _defence: u16,
        _element_factor: u16,
        _bonus: u16,
        _roll_sum: u16,
        default_damage: i16,
    ) -> DamageDecision {
        DamageDecision::Apply(default_damage)
    }

    /// Evaluates enemy target selection (`battle.ai` provider).
    /// Returns a 0-based index into the living party slice.
    fn enemy_target(
        &mut self,
        _enemy_slot: u8,
        _living_count: u8,
        _round: u16,
        default_index: u8,
    ) -> u8 {
        default_index
    }

    /// Evaluates healing amount (`battle.healing`).
    fn healing(
        &mut self,
        _power_stat: u16,
        _power_byte: u16,
        _roll_sum: u16,
        default_heal: u16,
    ) -> u16 {
        default_heal
    }

    /// Evaluates physical hit/crit chance (`battle.hit_chance`).
    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors retail Battle_CalculateChances parameters plus rolled draw and default verdict"
    )]
    fn hit_chance(
        &mut self,
        _actor: i16,
        _target: i16,
        _scale: i16,
        _miss_le: i16,
        _crit_gt: i16,
        _roll: u16,
        default_verdict: Verdict,
    ) -> Verdict {
        default_verdict
    }

    /// Evaluates battle escape roll (`battle.escape_chance`).
    fn escape_chance(
        &mut self,
        _party_agility: i16,
        _run_chance: i16,
        _roll: u16,
        default_escaped: bool,
    ) -> bool {
        default_escaped
    }

    /// Preflight hook called when a battle ends in [`super::Outcome::Victory`],
    /// BEFORE victory reward formulas/providers or `BattleEvent::Rewarded`
    /// are emitted. Returning `false` cancels victory rewards and suppresses
    /// `BattleEvent::Rewarded`.
    fn allow_victory_rewards(
        &mut self,
        _total_exp: u16,
        _living_count: u16,
        _base_meseta: u16,
        _is_vehicle: bool,
    ) -> bool {
        true
    }

    /// Evaluates per-member victory experience share (`battle.victory_exp`).
    fn victory_exp(
        &mut self,
        _total_exp: u16,
        _living_count: u16,
        _is_vehicle: bool,
        default_each: u16,
    ) -> u16 {
        default_each
    }

    /// Evaluates victory meseta payout (`battle.victory_meseta`).
    fn victory_meseta(
        &mut self,
        base_meseta: u16,
        _total_exp: u16,
        _living_count: u16,
        _is_vehicle: bool,
    ) -> u16 {
        base_meseta
    }
}
