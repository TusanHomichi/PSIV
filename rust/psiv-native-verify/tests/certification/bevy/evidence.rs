//! Exercise the evidence boundary independently of the graphics driver.

use super::*;
use psiv_native_verify::certification::LaunchGroup;

struct Evidence {
    temp: psiv_testkit::TempDir,
    group: LaunchGroup,
    report: Value,
    shot: PathBuf,
    state: PathBuf,
    receipt: PathBuf,
}

impl Evidence {
    fn new(name: &str) -> Self {
        let temp = psiv_testkit::scratch_dir("certify-bevy-evidence");
        let plan = CertificationPlan::for_selection(&[name]).unwrap();
        let group = plan.groups.into_iter().next().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let entry = group.schedule_entries(&root).pop().unwrap();
        let (image, hash) = solid_retail_png([40, 80, 120]);
        fs::write(&entry.shot, image).unwrap();
        let state = if name == "title" {
            Value::Null
        } else {
            fs::write(&entry.state, game_state(entry.tick)).unwrap();
            json!(entry.state)
        };
        let report = json!({
            "backend": "bevy", "path": "live_planes", "adapter": valid_adapter_json(),
            "captures": [{"tick": entry.tick, "shot": entry.shot, "state": state, "rgb_sha256": hash}],
            "readbacks": 1,
        });
        Self {
            temp,
            group,
            report,
            shot: entry.shot,
            state: entry.state,
            receipt: root.join("host.json"),
        }
    }

    fn validate(&self) -> Result<(), String> {
        fs::write(&self.receipt, serde_json::to_vec(&self.report).unwrap()).unwrap();
        let dir = self.temp.path().canonicalize().unwrap();
        validate_bevy_host_receipt(&dir, &self.receipt, &self.group).map(|_| ())
    }
}

#[test]
fn title_omits_state_only_when_the_scheduled_session_stays_on_title() {
    let mut title = Evidence::new("title");
    title.validate().unwrap();
    fs::write(&title.state, game_state(480)).unwrap();
    assert!(title.validate().is_err());
    title.report["captures"][0]["state"] = json!(title.state);
    assert!(title.validate().is_err());
    fs::remove_file(&title.state).unwrap();
    title.report["captures"][0]
        .as_object_mut()
        .unwrap()
        .remove("state");
    assert!(title.validate().is_err());
    let mut opening = Evidence::new("opening-p1");
    opening.validate().unwrap();
    fs::remove_file(&opening.state).unwrap();
    opening.report["captures"][0]["state"] = Value::Null;
    assert!(opening.validate().is_err());
}

#[test]
fn a_state_must_identify_the_exact_scheduled_tick() {
    let evidence = Evidence::new("camp-root");
    evidence.validate().unwrap();
    for state in [
        "{}",
        "null",
        r#"{"tick":59}"#,
        r#"{"tick":61}"#,
        r#"{"tick":"60"}"#,
        r#"{"tick":60,"tick":60}"#,
    ] {
        fs::write(&evidence.state, state).unwrap();
        assert!(evidence.validate().is_err(), "accepted {state}");
    }
}

#[test]
fn rejects_partial_reports_even_when_the_tick_matches() {
    let evidence = Evidence::new("camp-root");
    evidence.validate().unwrap();
    let tick = evidence.group.items[0].tick;
    let state: Value = serde_json::from_str(&game_state(tick)).unwrap();
    for invalid in [json!({"tick":tick}), json!({"tick":tick,"battle":null})] {
        fs::write(&evidence.state, invalid.to_string()).unwrap();
        assert!(evidence.validate().is_err(), "accepted {invalid}");
    }
    for key in ["battle", "characters", "town_flags", "scene_active"] {
        let mut partial = state.clone();
        partial.as_object_mut().unwrap().remove(key).unwrap();
        fs::write(&evidence.state, partial.to_string()).unwrap();
        assert!(evidence.validate().is_err(), "accepted missing {key}");
    }
    for (key, wrong) in [
        ("event_flags", json!(vec![0; 63])),
        ("inventory", json!(vec![0; 41])),
        ("main_frame_count", json!(65536)),
        ("characters", json!([{}])),
        ("cram", json!({})),
        ("battle", json!([{}])),
    ] {
        let mut invalid = state.clone();
        invalid[key] = wrong;
        fs::write(&evidence.state, invalid.to_string()).unwrap();
        assert!(evidence.validate().is_err(), "accepted malformed {key}");
    }
    fs::write(&evidence.state, game_state(tick + 1)).unwrap();
    let error = evidence.validate().unwrap_err().to_string();
    assert!(error.contains("capture state tick"), "{error}");
    fs::write(&evidence.state, game_state(tick)).unwrap();
    evidence.validate().unwrap();
}

#[test]
fn rejects_aliases_even_for_byte_identical_data() {
    let evidence = Evidence::new("camp-root");
    evidence.validate().unwrap();
    for file in [&evidence.shot, &evidence.state, &evidence.receipt] {
        let alias = evidence.temp.path().join("unrelated");
        fs::hard_link(file, &alias).unwrap();
        let result = evidence.validate();
        fs::remove_file(&alias).unwrap();
        assert!(
            result.is_err(),
            "accepted additional link to {}",
            file.display()
        );
        evidence.validate().unwrap();
    }
}

#[test]
fn palette_expansion_cannot_substitute_for_a_native_rgb24_capture() {
    let evidence = Evidence::new("camp-root");
    evidence.validate().unwrap();
    let indexed = psiv_pack::png::encode_indexed(
        320,
        224,
        &vec![0; RETAIL_W * RETAIL_H],
        &[[40, 80, 120]],
        &[],
    )
    .unwrap();
    let hash = sha256(&psiv_compare::read_rgb(&indexed).unwrap().pixels);
    assert_eq!(json!(hash), evidence.report["captures"][0]["rgb_sha256"]);
    fs::write(&evidence.shot, indexed).unwrap();
    assert!(evidence.validate().is_err());
}

#[test]
fn driver_overrides_do_not_leak_into_isolated_sessions() {
    let hostile = env_of(&[
        ("WGPU_BACKEND", "gl"),
        ("WGPU_ADAPTER_NAME", "other"),
        ("WGPU_POWER_PREF", "high"),
        ("VK_DRIVER_FILES", "/isolated/test-icd"),
    ]);
    let actual = build_bevy_launch_env(
        &hostile,
        &BTreeMap::new(),
        Path::new("/saves"),
        Path::new("/schedule"),
        Path::new("/pack"),
    )
    .unwrap();
    assert_eq!(actual["VK_DRIVER_FILES"], "/isolated/test-icd");
    assert!(!actual.keys().any(|key| key.starts_with("WGPU_")));
}

#[test]
fn pack_and_symlink_ancestors_are_refused_before_any_directory_is_created() {
    let (scratch, _root, pack) = setup_minimal_bevy_root("bevy-no-preflight-writes");
    let host = scratch.path().join("host");
    write_executable(&host, "#!/bin/sh\nexit 0\n");
    let plan = CertificationPlan::for_selection(&["title"]).unwrap();
    let target = scratch.path().join("target");
    fs::create_dir(&target).unwrap();
    let link = scratch.path().join("link");
    symlink(&target, &link).unwrap();
    let nested = scratch.path().join("nested");
    for parent in [
        &pack,
        &link,
        &nested.join("..").join(pack.file_name().unwrap()),
    ] {
        let receipt = parent.join("must-stay-absent");
        let result = capture_bevy_launch_group(&BevyLaunchRequest {
            group: &plan.groups[0],
            bevy_host: &host,
            runtime_pack: &pack,
            receipt: &receipt,
            inherited_env: &BTreeMap::new(),
            timeout: LaunchTimeout::Fixed(Duration::from_secs(2)),
        });
        assert!(!receipt.exists(), "created {}", receipt.display());
        assert!(result.is_err());
    }
    assert!(target.read_dir().unwrap().next().is_none());
    assert!(!nested.exists());
}

#[test]
fn refuses_nonempty_output_names_even_if_they_are_regular_files() {
    let (scratch, _root, pack) = setup_minimal_bevy_root("bevy-exclusive-output");
    let host = scratch.path().join("host");
    write_executable(&host, "#!/bin/sh\nexit 0\n");
    let plan = CertificationPlan::for_selection(&["title"]).unwrap();
    let group = &plan.groups[0];
    for suffix in ["schedule.json", "run.log"] {
        let receipt = scratch.path().join(suffix);
        fs::create_dir(&receipt).unwrap();
        let prior = receipt.join(format!("{}-{suffix}", group.name));
        fs::write(&prior, "protected").unwrap();
        let result = capture_bevy_launch_group(&BevyLaunchRequest {
            group,
            bevy_host: &host,
            runtime_pack: &pack,
            receipt: &receipt,
            inherited_env: &BTreeMap::new(),
            timeout: LaunchTimeout::Fixed(Duration::from_secs(2)),
        });
        assert_eq!(fs::read_to_string(prior).unwrap(), "protected");
        assert!(result.is_err());
        assert_eq!(receipt.read_dir().unwrap().count(), 1);
    }
}

#[test]
fn different_software_adapters_cannot_pass_as_a_single_run() {
    use psiv_native_verify::certification::{
        BevyAdapterReceipt, BevyGroupLaunchOutput, BevyPairCapture, run_bevy_capture_groups_with,
    };
    let plan = CertificationPlan::for_selection(&["title", "camp-root"]).unwrap();
    assert_eq!(plan.groups.len(), 2);
    for changed in [false, true] {
        let result = run_bevy_capture_groups_with(&plan.groups, 2, None, |group| {
            let mut adapter: BevyAdapterReceipt =
                serde_json::from_value(valid_adapter_json()).unwrap();
            if changed && group.name == plan.groups[1].name {
                adapter.driver_info.push_str(" (different driver)");
            }
            let capture = BevyPairCapture {
                shot: "shot.png".into(),
                shot_file_sha256: Some("a".repeat(64)),
                rgb_sha256: Some("b".repeat(64)),
                host_exit: 0,
                timed_out: false,
                seconds: 0.,
                group: group.name.clone(),
                run_log: "run.log".into(),
                host_receipt: "host.json".into(),
                host_error: None,
            };
            Ok(BevyGroupLaunchOutput {
                group: group.name.clone(),
                captures: BTreeMap::from([(group.items[0].pair.clone(), capture)]),
                host_exit: 0,
                timed_out: false,
                seconds: 0.,
                run_log: "run.log".into(),
                host_receipt: "host.json".into(),
                adapter: Some(adapter),
                readbacks: Some(1),
                evidence_sha256: Some("0".repeat(64)),
                host_error: None,
            })
        })
        .unwrap();
        assert_eq!(result.captures.len(), 2);
        assert_eq!(result.group_provenance.len(), 2);
        for capture in result.captures.values() {
            assert_eq!(capture.host_error.is_some(), changed);
        }
    }
}

#[test]
fn malformed_driver_metadata_and_reordered_schedules_are_refused() {
    let mut evidence = Evidence::new("camp-root");
    let adapter = valid_adapter_json();

    // Adapter name is always required and must be non-blank without control chars.
    for invalid in [
        json!(""),
        json!(" "),
        json!("nul\u{0}driver"),
        json!("a\nb"),
    ] {
        evidence.report["adapter"] = adapter.clone();
        evidence.report["adapter"]["name"] = invalid;
        assert!(evidence.validate().is_err());
    }
    evidence.report["adapter"] = adapter.clone();
    evidence.report["adapter"]
        .as_object_mut()
        .unwrap()
        .remove("name");
    assert!(evidence.validate().is_err());

    // Kit adapters allow driver and driver_info to be empty or omitted,
    // while still refusing control characters and non-string values.
    for key in ["driver", "driver_info"] {
        for invalid in [
            json!("nul\u{0}driver"),
            json!("bad\nline"),
            json!("esc\u{1b}"),
            Value::Null,
            json!(7),
        ] {
            evidence.report["adapter"] = adapter.clone();
            evidence.report["adapter"][key] = invalid;
            assert!(evidence.validate().is_err());
        }
        evidence.report["adapter"] = adapter.clone();
        evidence.report["adapter"][key] = json!("");
        evidence.validate().unwrap();

        evidence.report["adapter"] = adapter.clone();
        evidence.report["adapter"]
            .as_object_mut()
            .unwrap()
            .remove(key);
        evidence.validate().unwrap();
    }

    evidence.report["adapter"] = adapter.clone();
    let adapter_obj = evidence.report["adapter"].as_object_mut().unwrap();
    adapter_obj.remove("driver");
    adapter_obj.remove("driver_info");
    fs::write(
        &evidence.receipt,
        serde_json::to_vec(&evidence.report).unwrap(),
    )
    .unwrap();
    let dir = evidence.temp.path().canonicalize().unwrap();
    let validated = validate_bevy_host_receipt(&dir, &evidence.receipt, &evidence.group).unwrap();
    assert!(validated.adapter.driver.is_empty());
    assert!(validated.adapter.driver_info.is_empty());

    evidence.report["adapter"] = adapter;
    evidence.validate().unwrap();
    let mut next = evidence.group.items[0].clone();
    next.pair = "second".into();
    next.tick -= 1;
    evidence.group.items.push(next);
    let root = evidence.temp.path().canonicalize().unwrap();
    let entries = evidence.group.schedule_entries(&root);
    let tick = entries[1].tick;
    fs::copy(&evidence.shot, &entries[1].shot).unwrap();
    fs::write(&entries[1].state, game_state(tick)).unwrap();
    let new = json!({"tick": tick, "shot": entries[1].shot, "state": entries[1].state, "rgb_sha256": evidence.report["captures"][0]["rgb_sha256"]});
    evidence.report["captures"]
        .as_array_mut()
        .unwrap()
        .push(new);
    evidence.report["readbacks"] = json!(2);
    assert!(evidence.validate().is_err());
    evidence.group.items.reverse();
    evidence.report["captures"]
        .as_array_mut()
        .unwrap()
        .reverse();
    evidence.validate().unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn generated_receipts_resolve_the_shared_build_link_without_writing_into_the_pack() {
    let (scratch, root, pack) = setup_minimal_bevy_root("certify-bevy-default-dir");
    let output = scratch.path().join("shared");
    fs::create_dir(&output).unwrap();
    let host = scratch.path().join("bin/host");
    write_executable(&host, "#!/bin/sh\nexit 0\n");
    let run = || {
        Command::new(BIN)
            .env_clear()
            .env("PATH", "")
            .env("PSIV_HEAVY_LOCK", scratch.path().join("heavy.lock"))
            .args(["certify", "--backend", "bevy", "--bevy-host"])
            .arg(&host)
            .args(["--no-oracle-regen", "--only", "title", "--root"])
            .arg(&root)
            .output()
            .unwrap()
    };
    let build = root.join("build");
    symlink(&output, &build).unwrap();
    let result = run();
    // The test checkout has no oracle. A normal failed verdict must be published.
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    let checks: Vec<_> = fs::read_dir(output.join("certify")).unwrap().collect();
    assert_eq!(checks.len(), 1);
    assert!(
        checks[0]
            .as_ref()
            .unwrap()
            .path()
            .join("certify.json")
            .is_file()
    );
    fs::remove_file(&build).unwrap();
    symlink(&pack, &build).unwrap();
    let result = run();
    assert_eq!(result.status.code(), Some(2), "{result:?}");
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("overlap"),
        "{result:?}"
    );
    assert!(!pack.join("certify").exists());
}

#[test]
fn unchanged_schedule_bytes_through_a_link_are_not_original_evidence() {
    require_replaced_schedule_error("ln -s '{path}.saved' '{path}'", "symlink");
}

#[cfg(target_os = "linux")]
#[test]
fn replacing_a_schedule_with_a_fifo_does_not_wait_for_a_writer() {
    // Bound a regression even if the host exits and nobody opens the FIFO.
    let marker = "BEVY_SCHEDULE_FIFO_CHECK";
    if std::env::var_os(marker).is_some() {
        require_replaced_schedule_error("mkfifo '{path}'", "not a regular file");
        return;
    }
    let child = Command::new(std::env::current_exe().unwrap())
        .env(marker, "1")
        .args([
            "--exact",
            "bevy::evidence::replacing_a_schedule_with_a_fifo_does_not_wait_for_a_writer",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let output = crate::signal_helpers::wait_child_output(child);
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("1 passed"),
        "{output:?}"
    );
}

fn require_replaced_schedule_error(replace: &str, reason: &str) {
    let (scratch, _root, pack) = setup_minimal_bevy_root("bevy-replaced-schedule");
    let dir = scratch.path().canonicalize().unwrap();
    let host = dir.join("host");
    let receipt = dir.join("out");
    let plan = CertificationPlan::for_selection(&["title"]).unwrap();
    let group = &plan.groups[0];
    let path = group.paths(&receipt).schedule;
    let script = format!(
        "#!/bin/sh\nset -eu\nmv '{path}' '{path}.saved'\n{command}\n",
        path = path.display(),
        command = replace.replace("{path}", path.to_str().unwrap())
    );
    write_executable(&host, &script);
    let output = capture_bevy_launch_group(&BevyLaunchRequest {
        group,
        bevy_host: &host,
        runtime_pack: &pack,
        receipt: &receipt,
        inherited_env: &env_of(&[("PATH", &std::env::var("PATH").unwrap())]),
        timeout: LaunchTimeout::Fixed(Duration::from_secs(3)),
    })
    .unwrap();
    use std::os::unix::fs::FileTypeExt;
    let replaced = path.symlink_metadata().unwrap().file_type();
    assert!(if reason == "symlink" {
        replaced.is_symlink()
    } else {
        replaced.is_fifo()
    });
    assert_eq!(output.host_exit, 0);
    assert!(
        output
            .host_error
            .as_deref()
            .is_some_and(|e| e.contains("capture schedule") && e.contains(reason)),
        "{output:?}"
    );
}
