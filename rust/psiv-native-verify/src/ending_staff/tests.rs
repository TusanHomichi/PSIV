use serde_json::json;

use super::*;
use crate::ending_shared::pinned;
use crate::ending_shared::test_contract::{
    assert_comparisons_contract, assert_negative_control_contract, assert_observations_contract,
    assert_plan_and_retired_bridge_contract,
};
use crate::scan::Scan;
use crate::sha256;

fn captures() -> Value {
    json!([
        {"label":"before","tick":1.0,"word47":3822.0,"visible":true,"viewport":[320,224]},
        {"label":"fall","tick":2.0,"word47":2184.0,"visible":true,"viewport":[320,224]},
        {"label":"dark","tick":3.0,"word47":546.0,"visible":true,"viewport":[320,224]},
        {"label":"rise","tick":4.0,"word47":2730.0,"visible":true,"viewport":[320,224]},
        {"label":"after","tick":5.0,"word47":3822.0,"visible":true,"viewport":[320,224]},
        {"label":"cleared","tick":6.0,"word47":3822.0,"visible":false,"viewport":[320,224]}
    ])
}

fn negative() -> Value {
    json!({"rmse":"29.006627","comparison":"Rust negative-control report"})
}

#[test]
fn all_six_phases_require_ordered_ticks_palette_visibility_and_viewport() {
    assert_observations_contract(
        &STAFF,
        captures,
        &["label", "tick", "word47", "visible", "viewport"],
        (0, 1),
        2,
        &[
            ("tick", json!(0)),
            ("tick", json!(1.5)),
            ("tick", json!(-1)),
            ("word47", json!(0)),
            ("visible", json!(false)),
            ("viewport", json!([1280, 800])),
            ("viewport", json!([320, 224, 1])),
        ],
    );
    let mut bad = captures();
    bad[5]["visible"] = json!(true);
    assert!(
        STAFF.check_viewport(&bad, [320, 224]).is_err(),
        "clear must remove text"
    );
}

#[test]
fn missing_reordered_or_nonzero_comparisons_never_pass() {
    assert_comparisons_contract(&STAFF, &negative(), 1);
}

#[test]
fn negative_control_must_fail_with_a_finite_positive_metric() {
    assert_negative_control_contract(&STAFF);
}

#[test]
fn oracle_identity_rejects_changed_or_missing_bytes() {
    let directory = psiv_testkit::scratch_dir("staff-pin");
    let path = directory.join("frame.png");
    std::fs::write(&path, b"synthetic frame").unwrap();
    let digest = sha256(b"synthetic frame");
    assert!(pinned(&path, &digest, Scan::Complete).is_ok());
    let cancelled = std::sync::atomic::AtomicBool::new(true);
    let stopped = Scan::UntilStop(Some(&cancelled));
    assert_eq!(pinned(&path, &digest, stopped), stopped.check());
    std::fs::write(&path, b"changed frame").unwrap();
    assert!(pinned(&path, &digest, Scan::Complete).is_err());
    std::fs::remove_file(&path).unwrap();
    assert!(pinned(&path, &digest, Scan::Complete).is_err());
}

#[test]
fn staff_plan_matches_contract_and_bridge_refuses_retired_operations() {
    assert_plan_and_retired_bridge_contract(
        &STAFF,
        "ending-staff",
        6,
        json!([24, 64, 256, 88]),
        "oracle/tapes/47_ending_staff.tape",
    );
    assert!(crate::exchange(&json!({"operation": "receipt"})).is_err());
}
