use psiv_native_verify::exchange;
use psiv_native_verify::memory_verdict::{
    BracketCheck, BracketDecision, BracketDiagnostic, BracketFinalization, BracketInput,
    BracketStaticValues, CounterCapability, DeclaredAvailability, GodotStaticInput, MapStaticInput,
    PrepareInput, ProbeCounterInput, SampleCounterInput, StaticDriftInput, VerdictInput,
    finalize_bracket, finalize_verdict, prepare,
};
use psiv_native_verify::native_rss::bracket_verdict;
use serde_json::{Value, json};

fn sample(available: bool) -> Option<SampleCounterInput> {
    Some(SampleCounterInput {
        static_available: DeclaredAvailability::Known(available),
        static_kb: Some(if available { 100 } else { 0 }),
        orphan_nodes: Some(0),
        cache_bytes: 4096.0,
    })
}

fn prepare_input(available: bool) -> PrepareInput {
    let probe = || ProbeCounterInput {
        samples: vec![sample(available)],
        orphan_monitor_available: DeclaredAvailability::Known(available),
        orphan_monitor_alive: available,
    };
    PrepareInput {
        samples: Some(vec![sample(available)]),
        start_probe: Some(probe()),
        end_probe: Some(probe()),
    }
}

#[test]
fn release_preserves_raw_rss_and_static_but_charges_no_unavailable_static_bytes() {
    for available in [false, true] {
        let input = prepare_input(available);
        let prepared = prepare(&input).unwrap();
        let expected_charge = if available { 4.0 } else { 0.0 };
        assert_eq!(prepared.capability.static_available(), available);
        assert_eq!(
            input.samples.as_ref().unwrap()[0].unwrap().static_kb,
            Some(if available { 100 } else { 0 })
        );
        assert_eq!(prepared.sample_static_cache_kb, Some(vec![expected_charge]));
        assert_eq!(
            prepared.start_probe_static_cache_kb,
            Some(vec![expected_charge])
        );
        assert_eq!(
            prepared.end_probe_static_cache_kb,
            Some(vec![expected_charge])
        );
        assert_eq!(prepared.capability.static_cache_kb(4096.0), expected_charge);
    }
}

#[test]
fn legacy_debug_receipts_keep_their_capability() {
    let mut input = prepare_input(true);
    input.samples.as_mut().unwrap()[0]
        .as_mut()
        .unwrap()
        .static_available = DeclaredAvailability::Omitted;
    assert_eq!(
        prepare(&input).unwrap().capability,
        CounterCapability::DEBUG
    );
}

#[test]
fn contradictory_counter_capabilities_fail_closed() {
    for path in [
        "sample_mode",
        "nonzero_static",
        "orphan_mode",
        "nonzero_orphan",
        "dead_monitor",
        "probe_mode",
        "invalid_sample_mode",
        "invalid_orphan_mode",
    ] {
        let mut input = prepare_input(false);
        match path {
            "sample_mode" => {
                input.samples.as_mut().unwrap()[0]
                    .as_mut()
                    .unwrap()
                    .static_available = DeclaredAvailability::Known(true);
            }
            "nonzero_static" => {
                input.samples.as_mut().unwrap()[0]
                    .as_mut()
                    .unwrap()
                    .static_kb = Some(1);
            }
            "orphan_mode" => {
                input.end_probe.as_mut().unwrap().orphan_monitor_available =
                    DeclaredAvailability::Known(true);
            }
            "nonzero_orphan" => {
                input.end_probe.as_mut().unwrap().samples[0]
                    .as_mut()
                    .unwrap()
                    .orphan_nodes = Some(1);
            }
            "dead_monitor" => {
                input = prepare_input(true);
                input.end_probe.as_mut().unwrap().orphan_monitor_alive = false;
            }
            "probe_mode" => {
                let end = input.end_probe.as_mut().unwrap();
                end.samples[0].as_mut().unwrap().static_available =
                    DeclaredAvailability::Known(true);
                end.orphan_monitor_available = DeclaredAvailability::Known(true);
                end.orphan_monitor_alive = true;
            }
            "invalid_sample_mode" => {
                input.samples.as_mut().unwrap()[0]
                    .as_mut()
                    .unwrap()
                    .static_available = DeclaredAvailability::Invalid;
            }
            "invalid_orphan_mode" => {
                input.end_probe.as_mut().unwrap().orphan_monitor_available =
                    DeclaredAvailability::Invalid;
            }
            _ => unreachable!(),
        }
        assert!(prepare(&input).is_err(), "{path}");
    }
}

fn passing_bracket(capability: CounterCapability) -> BracketDecision {
    finalize_bracket(
        capability,
        BracketInput::Measured {
            check: BracketCheck {
                static_growth_kb: 0.0,
                rust_growth_kb: 0.0,
                bound_mb: 8.0,
                object_bound: 64,
                object_growth: 0,
                orphan_nodes: 0,
                caches_pass: true,
            },
            values: BracketStaticValues {
                start_floor_static_mb: 100.0,
                end_floor_static_mb: 100.0,
                static_growth_mb: 0.0,
                total_static_growth_mb: 0.0,
                orphan_nodes: 0,
            },
        },
    )
    .unwrap()
}

fn final_input(capability: CounterCapability) -> VerdictInput {
    VerdictInput {
        rust_heap_pass: Some(true),
        objects_pass: Some(true),
        bracket: Some(passing_bracket(capability)),
        godot_static: GodotStaticInput {
            pass: Some(false),
            growth_mb: Some(100.0),
        },
        static_drift: StaticDriftInput {
            drift_mb: Some(100.0),
            within_bound: false,
        },
        maps: vec![MapStaticInput {
            first_floor_static_mb: 100.0,
            static_growth_mb: 100.0,
        }],
    }
}

#[test]
fn release_selects_counted_checks_and_labels_unavailable_ones() {
    let output = finalize_verdict(
        CounterCapability::RELEASE,
        final_input(CounterCapability::RELEASE),
    )
    .unwrap();
    assert!(output.pass);
    assert!(!output.static_available);
    assert!(!output.godot_static.judged);
    assert_eq!(output.godot_static.pass, None);
    assert_eq!(output.godot_static.growth_mb, None);
    assert_eq!(output.maps[0].first_floor_static_mb, None);
    assert_eq!(output.maps[0].static_growth_mb, None);
    assert_eq!(output.static_drift.drift_mb, None);
    assert_eq!(output.static_drift.within_bound, None);

    let debug_output = finalize_verdict(
        CounterCapability::DEBUG,
        final_input(CounterCapability::DEBUG),
    )
    .unwrap();
    assert!(!debug_output.pass);
    assert!(debug_output.godot_static.judged);
    assert_eq!(debug_output.godot_static.pass, Some(false));
    assert_eq!(debug_output.godot_static.growth_mb, Some(100.0));

    for part in ["rust_heap", "objects", "bracket"] {
        let mut input = final_input(CounterCapability::RELEASE);
        match part {
            "rust_heap" => input.rust_heap_pass = Some(false),
            "objects" => input.objects_pass = Some(false),
            "bracket" => {
                input.bracket = Some(BracketDecision::Failed {
                    reason: "unsettled".into(),
                });
            }
            _ => unreachable!(),
        }
        assert!(
            !finalize_verdict(CounterCapability::RELEASE, input)
                .unwrap()
                .pass,
            "{part}"
        );
    }
}

fn bracket_check() -> BracketCheck {
    BracketCheck {
        static_growth_kb: 9.0 * 1024.0,
        rust_growth_kb: 0.0,
        bound_mb: 8.0,
        object_bound: 64,
        object_growth: 0,
        orphan_nodes: 0,
        caches_pass: true,
    }
}

fn bracket_values() -> BracketStaticValues {
    BracketStaticValues {
        start_floor_static_mb: 100.0,
        end_floor_static_mb: 109.0,
        static_growth_mb: 9.0,
        total_static_growth_mb: 9.0,
        orphan_nodes: 0,
    }
}

#[test]
fn release_bracket_checks_rust_objects_and_cache_ceilings_without_static_counter() {
    let release = finalize_bracket(
        CounterCapability::RELEASE,
        BracketInput::Measured {
            check: bracket_check(),
            values: bracket_values(),
        },
    )
    .unwrap();
    assert!(release.passes());
    assert_eq!(
        release,
        BracketDecision::Measured(BracketFinalization {
            pass: true,
            static_available: false,
            orphan_monitor_available: false,
            start_floor_static_mb: None,
            end_floor_static_mb: None,
            static_growth_mb: None,
            total_static_growth_mb: None,
            orphan_nodes: None,
        })
    );

    let debug = finalize_bracket(
        CounterCapability::DEBUG,
        BracketInput::Measured {
            check: bracket_check(),
            values: bracket_values(),
        },
    )
    .unwrap();
    assert!(!debug.passes());

    for defect in ["rust", "object", "cache", "fraction"] {
        let mut check = bracket_check();
        match defect {
            "rust" => check.rust_growth_kb = 9.0 * 1024.0,
            "fraction" => check.rust_growth_kb = 8.01 * 1024.0,
            "object" => check.object_growth = 65,
            "cache" => check.caches_pass = false,
            _ => unreachable!(),
        }
        let decision = finalize_bracket(
            CounterCapability::RELEASE,
            BracketInput::Measured {
                check,
                values: bracket_values(),
            },
        )
        .unwrap();
        assert!(!decision.passes(), "{defect}");
    }

    // Orphans are enforced in debug mode and redacted in release mode.
    let mut orphan_check = bracket_check();
    orphan_check.static_growth_kb = 0.0;
    orphan_check.orphan_nodes = 1;
    let mut orphan_values = bracket_values();
    orphan_values.orphan_nodes = 1;
    assert!(
        !finalize_bracket(
            CounterCapability::DEBUG,
            BracketInput::Measured {
                check: orphan_check,
                values: orphan_values,
            },
        )
        .unwrap()
        .passes()
    );
    assert!(
        finalize_bracket(
            CounterCapability::RELEASE,
            BracketInput::Measured {
                check: orphan_check,
                values: orphan_values,
            },
        )
        .unwrap()
        .passes()
    );
}

#[test]
fn malformed_protocol_is_an_explicit_error_and_missing_checks_never_pass() {
    for request in [
        Value::Null,
        json!({}),
        json!({"operation": "prepare"}),
        json!({"operation": "finalize"}),
        json!({"operation": "other"}),
        json!({"operation": "rss-verdict"}),
    ] {
        assert!(exchange(&request).is_err(), "{request}");
    }

    for missing in ["objects", "rust_heap", "bracket"] {
        let mut input = final_input(CounterCapability::RELEASE);
        match missing {
            "objects" => input.objects_pass = None,
            "rust_heap" => input.rust_heap_pass = None,
            "bracket" => input.bracket = None,
            _ => unreachable!(),
        }
        assert!(
            !finalize_verdict(CounterCapability::RELEASE, input)
                .unwrap()
                .pass,
            "{missing}"
        );
    }

    let mut debug_missing = final_input(CounterCapability::DEBUG);
    debug_missing.godot_static.pass = None;
    assert!(
        !finalize_verdict(CounterCapability::DEBUG, debug_missing)
            .unwrap()
            .pass
    );

    // Mismatched capability between bracket and full verdict fails closed.
    let mut mismatched = final_input(CounterCapability::RELEASE);
    mismatched.bracket = Some(passing_bracket(CounterCapability::DEBUG));
    assert!(finalize_verdict(CounterCapability::RELEASE, mismatched).is_err());
}

#[test]
fn preparation_failures_keep_a_reason_only_bracket_diagnostic() {
    for available in [true, false] {
        let mut input = prepare_input(available);
        if available {
            input.start_probe.as_mut().unwrap().orphan_monitor_alive = false;
        } else {
            input.end_probe.as_mut().unwrap().samples[0]
                .as_mut()
                .unwrap()
                .static_available = DeclaredAvailability::Known(true);
        }
        let error = prepare(&input).unwrap_err();
        assert!(!error.message.is_empty());
        assert!(error.probe_defect);
        assert_eq!(
            error.bracket_diagnostic(),
            Some(BracketDiagnostic {
                reason: error.message.clone(),
            })
        );
    }
}

#[test]
fn release_finalization_does_not_turn_failed_probe_diagnostics_into_numeric_brackets() {
    for reason in ["missing", "unsettled", "unreadable", "malformed"] {
        let diagnostic = BracketDecision::Failed {
            reason: reason.to_owned(),
        };
        let mut input = final_input(CounterCapability::RELEASE);
        input.bracket = Some(diagnostic.clone());
        let output = finalize_verdict(CounterCapability::RELEASE, input).unwrap();
        assert!(!output.pass);
        assert_eq!(output.bracket, Some(diagnostic));
    }
}

#[test]
fn sample_local_preparation_failures_do_not_invent_a_bracket_failure() {
    let mut input = prepare_input(false);
    input.samples.as_mut().unwrap()[0]
        .as_mut()
        .unwrap()
        .static_kb = Some(1);
    let error = prepare(&input).unwrap_err();
    assert!(!error.message.is_empty());
    assert!(!error.probe_defect);
    assert_eq!(error.bracket_diagnostic(), None);
}

/// A failure diagnostic carries a non-empty text reason and never passes;
/// empty reasons or non-finite numeric terms fail closed with an explicit error.
#[test]
fn a_bracket_reason_returns_early_only_as_a_failure() {
    for capability in [CounterCapability::RELEASE, CounterCapability::DEBUG] {
        let failure = finalize_bracket(
            capability,
            BracketInput::Failed {
                reason: "end probe has no samples".into(),
            },
        )
        .unwrap();
        assert_eq!(
            failure,
            BracketDecision::Failed {
                reason: "end probe has no samples".into(),
            }
        );
        assert!(!failure.passes());
    }

    assert!(
        finalize_bracket(
            CounterCapability::RELEASE,
            BracketInput::Failed {
                reason: String::new(),
            },
        )
        .is_err()
    );

    let mut empty_in_verdict = final_input(CounterCapability::RELEASE);
    empty_in_verdict.bracket = Some(BracketDecision::Failed {
        reason: String::new(),
    });
    assert!(finalize_verdict(CounterCapability::RELEASE, empty_in_verdict).is_err());

    for bad in [f64::NAN, f64::INFINITY] {
        let mut check = bracket_check();
        check.bound_mb = bad;
        assert!(
            finalize_bracket(
                CounterCapability::RELEASE,
                BracketInput::Measured {
                    check,
                    values: bracket_values(),
                },
            )
            .is_err()
        );
    }

    // Through the JSON bracket entrypoint, non-string probe reasons still
    // produce a failing verdict with a text reason.
    for reason in [json!(7), Value::Null] {
        let output = bracket_verdict(
            &json!({
                "start": {"settled": false, "reason": reason},
                "end": {"settled": false, "reason": "timed out"},
            }),
            8.0,
            64,
        );
        assert_eq!(output["pass"], false);
        assert!(output["reason"].is_string());
        assert!(output.get("static_growth_mb").is_none());
    }
}

/// A probe with no samples says nothing about the static counter: its
/// orphan monitor's declared availability is its capability, not a debug
/// engine invented by default.
#[test]
fn an_empty_probe_takes_its_capability_from_its_orphan_monitor() {
    let mut input = prepare_input(false);
    input.start_probe.as_mut().unwrap().samples.clear();
    input.end_probe.as_mut().unwrap().samples.clear();
    let output = prepare(&input).unwrap();
    assert_eq!(output.capability, CounterCapability::RELEASE);

    let mut input = prepare_input(false);
    input.samples = Some(Vec::new());
    let output = prepare(&input).unwrap();
    assert_eq!(output.capability, CounterCapability::RELEASE);

    // No evidence anywhere keeps the historical capability.
    assert_eq!(
        prepare(&PrepareInput::default()).unwrap().capability,
        CounterCapability::DEBUG
    );
}
