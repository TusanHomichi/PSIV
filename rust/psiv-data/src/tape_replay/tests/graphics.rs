use super::*;
use crate::capture::{BEVY_BACKEND_NAME, BEVY_LIVE_PLANES_PATH, CaptureEntryReceipt};

fn rendered_pair() -> (TapeReplayReport, ReplayReportExpectation) {
    let (mut report, mut expect) = passing_report();
    let mut graphics = CaptureReceipt {
        backend: BEVY_BACKEND_NAME.into(),
        path: BEVY_LIVE_PLANES_PATH.into(),
        adapter: BevyAdapterReceipt {
            name: "sandbox".into(),
            backend: "Vulkan".into(),
            device_type: "Cpu".into(),
            driver: String::new(),
            driver_info: String::new(),
        },
        source_save: None,
        captures: vec![],
        readbacks: 1,
    };
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let rows = report.observations.as_mut().unwrap();
    // Two captured labels with a state-only observation between them.
    for label in ["first", "second"] {
        let shot = root
            .join("observations")
            .join(format!("{label}.png"))
            .display()
            .to_string();
        let mut row = rows[0].clone();
        row.label = label.into();
        row.capture = Some(shot.clone());
        row.capture_file_sha256 = Some(sha('5'));
        rows.push(row);
        expect.observations.push(ObservationRequest {
            frame: 12,
            label: label.into(),
            capture: Some(true),
        });
        graphics.captures.push(CaptureEntryReceipt {
            tick: 132,
            shot,
            state: Some(root.join("native.json").display().to_string()),
            rgb_sha256: sha('c'),
        });
    }
    rows.swap(0, 1);
    expect.observations.swap(0, 1);
    report.graphics = Some(graphics);
    (report, expect)
}

#[test]
fn readback_matches_only_rendered_rows_on_the_completed_shell_tick() {
    let (report, expect) = rendered_pair();
    report.validate_pass(&expect).unwrap();
    let wire = serde_json::to_string(&report).unwrap();
    assert_eq!(report, serde_json::from_str(&wire).unwrap());
    for (field, replacement) in [
        ("/graphics", Value::Null),
        ("/graphics/adapter/device_type", json!("DiscreteGpu")),
        ("/graphics/adapter/backend", json!("Gl")),
        ("/graphics/adapter/name", json!("\t")),
        ("/graphics/path", json!("strict_compose")),
        ("/graphics/backend", json!("godot")),
        ("/graphics/readbacks", json!(2)),
        ("/graphics/captures/0/tick", json!(133)),
        ("/graphics/captures/0/state", Value::Null),
        ("/graphics/captures/1/rgb_sha256", json!(sha('a'))),
        ("/observations/2/capture_file_sha256", json!(sha('b'))),
    ] {
        let mut invalid = serde_json::to_value(&report).unwrap();
        *invalid.pointer_mut(field).unwrap() = replacement;
        let parsed: TapeReplayReport = serde_json::from_value(invalid).unwrap();
        assert!(parsed.validate_pass(&expect).is_err(), "accepted {field}");
    }
    let mut reversed = report.clone();
    reversed.graphics.as_mut().unwrap().captures.reverse();
    assert!(reversed.validate_pass(&expect).is_err());
    let mut extra = report.clone();
    extra.graphics.as_mut().unwrap().captures.pop();
    assert!(extra.validate_pass(&expect).is_err());
    let (mut plain, expect) = passing_report();
    plain.graphics = report.graphics;
    assert!(plain.validate_pass(&expect).is_err());
}

#[test]
fn replay_cannot_claim_a_separate_scheduled_save() {
    let (report, expect) = rendered_pair();
    let mut wire = serde_json::to_value(report).unwrap();
    wire["graphics"]["source_save"] = json!({"slot": 1, "sha256": sha('4')});
    let replay: TapeReplayReport = serde_json::from_value(wire).unwrap();
    let error = replay.validate_pass(&expect).unwrap_err();
    assert!(error.contains("source save"), "{error}");
}

#[test]
fn graphics_source_save_requires_named_fields() {
    let (report, _) = rendered_pair();
    let mut wire = serde_json::to_value(report).unwrap();
    wire["graphics"]["source_save"] = json!([1, sha('4')]);
    assert!(serde_json::from_value::<TapeReplayReport>(wire).is_err());
}

#[test]
fn graphics_disallows_positional_records_at_every_level() {
    let (report, _) = rendered_pair();
    for field in ["/graphics", "/graphics/adapter", "/graphics/captures/0"] {
        let mut value = serde_json::to_value(&report).unwrap();
        let dest = value.pointer_mut(field).unwrap();
        *dest = match field {
            "/graphics" => json!([
                dest["backend"],
                dest["path"],
                dest["adapter"],
                {"slot": 1, "sha256": sha('4')},
                dest["captures"],
                dest["readbacks"]
            ]),
            "/graphics/adapter" => json!(["sandbox", "Vulkan", "Cpu", "", ""]),
            _ => json!([
                dest["tick"],
                dest["shot"],
                dest["state"],
                dest["rgb_sha256"]
            ]),
        };
        assert!(
            serde_json::from_value::<TapeReplayReport>(value).is_err(),
            "{field}"
        );
    }
}

#[test]
fn png_names_fit_a_portable_filename_and_remain_distinct_when_case_is_ignored() {
    fn check(a: &str, b: &str) -> Result<(), String> {
        let (mut report, mut expected) = rendered_pair();
        for (i, label) in [(0, a), (1, b)] {
            let at = i * 2;
            expected.observations[at].label = label.into();
            let row = &mut report.observations.as_mut().unwrap()[at];
            let file = std::path::Path::new(row.capture.as_deref().unwrap())
                .with_file_name(format!("{label}.png"))
                .display()
                .to_string();
            row.label = label.into();
            row.capture = Some(file.clone());
            report.graphics.as_mut().unwrap().captures[i].shot = file;
        }
        report.validate_pass(&expected)
    }

    check("Shot", &"a".repeat(251)).unwrap();
    assert!(check("Shot", "shot").is_err(), "accepted aliased PNGs");
    assert!(
        check("Shot", &"a".repeat(252)).is_err(),
        "accepted a 256 byte name"
    );
}

#[test]
fn the_png_suffix_counts_only_for_captured_labels() {
    let mut list = vec![
        ObservationRequest {
            label: "s".repeat(252),
            frame: 1,
            capture: Some(false),
        },
        ObservationRequest {
            label: "S".repeat(251),
            frame: 1,
            capture: None,
        },
        ObservationRequest {
            label: "s".repeat(251),
            frame: 1,
            capture: Some(true),
        },
    ];
    validate_observation_requests(&list).unwrap();
    list[0].capture = Some(true);
    assert!(validate_observation_requests(&list).is_err());
}

#[test]
fn screenshots_reject_reserved_windows_device_names() {
    let request = |label: &str| ObservationRequest {
        frame: 1,
        label: label.to_owned(),
        capture: Some(true),
    };
    for label in ["CON", "nul", "com1", "LPT9"] {
        assert!(
            validate_observation_requests(&[request(label)]).is_err(),
            "accepted reserved name {label}"
        );
    }
    for label in [
        "console",
        "auxiliary",
        "COM0",
        "lpt10",
        "com_1",
        "first",
        "second_shot",
    ] {
        validate_observation_requests(&[request(label)]).unwrap();
    }
}
