use serde_json::json;

use super::*;
use crate::ending_shared::test_contract::{
    assert_bridge_contract, assert_comparisons_contract, assert_negative_control_contract,
    assert_observations_contract,
};

fn captures() -> Value {
    json!(
        PAIRS
            .iter()
            .enumerate()
            .map(|(index, pair)| json!({
                "label": pair.phase.label,
                "tick": (index as f64) + 1.0,
                "stage": pair.phase.state.stage as f64,
                "text_counter": pair.phase.state.text_counter as f64,
                "fg_y": pair.phase.state.fg_y as f64,
                "bg_y": pair.phase.state.bg_y as f64,
                "column_scroll": pair.phase.state.column_scroll,
                "word0": pair.phase.state.word0 as f64,
                "word18": pair.phase.state.word18 as f64,
                "word30": pair.phase.state.word30 as f64,
                "word47": pair.phase.state.word47 as f64,
                "word50": pair.phase.state.word50 as f64,
                "viewport": [1280, 800]
            }))
            .collect::<Vec<_>>()
    )
}

fn negative() -> Value {
    json!({"rmse": "99.123456", "comparison": "Rust negative-control report"})
}

#[test]
fn all_eight_phases_require_ordered_ticks_state_cram_and_viewport() {
    assert_observations_contract(
        &CREDITS,
        captures,
        &[
            "label",
            "tick",
            "stage",
            "text_counter",
            "fg_y",
            "bg_y",
            "column_scroll",
            "word0",
            "word18",
            "word30",
            "word47",
            "word50",
            "viewport",
        ],
        (2, 3),
        2,
        &[
            ("tick", json!(0)),
            ("stage", json!(1)),
            ("column_scroll", json!(false)),
            ("fg_y", json!(0)),
            ("word50", json!(0)),
            ("viewport", json!([320, 224])),
        ],
    );
}

#[test]
fn missing_reordered_or_nonzero_comparisons_and_leaks_never_pass() {
    assert_comparisons_contract(&CREDITS, &negative(), 4);
    assert_negative_control_contract(&CREDITS);
}

#[test]
fn the_bridge_exposes_the_credits_plan_and_rejects_bad_observations() {
    assert_bridge_contract(
        "ending-credits",
        8,
        json!([0, 0, 320, 224]),
        "oracle/tapes/48_ending_credits.tape",
        "credits-rows",
        &captures(),
        &["[]"],
    );
}
