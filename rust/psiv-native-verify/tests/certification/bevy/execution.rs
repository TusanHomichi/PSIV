//! Scheduled captures, launch boundaries, region comparisons and cancellation.

use super::*;

#[test]
fn bevy_end_to_end_cli_and_plan_preserve_regions_env_isolation_and_receipt() {
    let state_514 = crate::bevy::game_state(514);
    let (scratch, root, canonical_pack) = setup_minimal_bevy_root("certify-bevy-e2e");

    // Two pairs sharing tick 514 with distinct crop regions:
    // - region_a: (10, 10, 20, 20)
    // - region_b: (100, 50, 20, 20)
    // Capture has an extra pixel outside BOTH regions (at (0, 0)), proving
    // exact regions are preserved on Bevy.
    let oracle_pixels = retail_pixels([40, 80, 120]);
    let (oracle_png, _) = retail_png_from_pixels(&oracle_pixels);
    let oracle_sha = sha256(&oracle_png);
    let oracle_rel = "frame_7800.png";
    let oracle_path = root.join(oracle_rel);
    fs::create_dir_all(oracle_path.parent().unwrap()).unwrap();
    fs::write(&oracle_path, &oracle_png).unwrap();

    let mut good_cap_pixels = oracle_pixels.clone();
    set_pixel(&mut good_cap_pixels, 0, 0, [255, 0, 0]); // outside both regions
    let (good_cap_png, good_cap_rgb_sha) = retail_png_from_pixels(&good_cap_pixels);
    let fixture_png = scratch.path().join("fixture-514.png");
    fs::write(&fixture_png, &good_cap_png).unwrap();

    let argv_log = scratch.path().join("host-argv.log");
    let env_log = scratch.path().join("host-env.log");
    let fake_host = scratch.path().join("bin/fake-bevy-host");
    write_executable(
        &fake_host,
        &format!(
            "#!/bin/sh\n\
             set -eu\n\
             printf '%s\\n' \"$#\" > '{argv}'\n\
             for a in \"$@\"; do printf '%s\\n' \"$a\" >> '{argv}'; done\n\
             if [ \"$#\" -ne 2 ] || [ \"$1\" != '--receipt' ]; then\n\
               echo \"unexpected args: $*\" >&2\n\
               exit 2\n\
             fi\n\
             receipt_out=\"$2\"\n\
             save_count=\"$(find \"$PSIV_SAVE_DIR\" -mindepth 1 -maxdepth 1 | wc -l | tr -d ' ')\"\n\
             {{\n\
               printf 'SAVE_COUNT=%s\\n' \"$save_count\"\n\
               printf 'PSIV_SAVE_DIR=%s\\n' \"${{PSIV_SAVE_DIR:-}}\"\n\
               printf 'PSIV_DEBUG_SHOT_SCHEDULE=%s\\n' \"${{PSIV_DEBUG_SHOT_SCHEDULE:-}}\"\n\
               printf 'PSIV_RUNTIME_PACK=%s\\n' \"${{PSIV_RUNTIME_PACK:-}}\"\n\
               printf 'PSIV_DEBUG_EVENT=%s\\n' \"${{PSIV_DEBUG_EVENT:-}}\"\n\
               printf 'LANG=%s\\n' \"${{LANG:-}}\"\n\
               printf 'HAS_SETTINGS=%s\\n' \"${{PSIV_SETTINGS+yes}}\"\n\
               printf 'HAS_DEBUG_SHOT=%s\\n' \"${{PSIV_DEBUG_SHOT+yes}}\"\n\
               printf 'HAS_DEBUG_CAMP=%s\\n' \"${{PSIV_DEBUG_CAMP+yes}}\"\n\
               printf 'HAS_CAPTURE_SOURCE_SAVE=%s\\n' \"${{PSIV_CAPTURE_SOURCE_SAVE+yes}}\"\n\
               printf 'HAS_DISPLAY=%s\\n' \"${{DISPLAY+yes}}\"\n\
               printf 'HAS_XAUTH=%s\\n' \"${{XAUTHORITY+yes}}\"\n\
             }} > '{env}'\n\
             shot_a=\"$(dirname \"$receipt_out\")/win-a-t514.png\"\n\
             state_a=\"$(dirname \"$receipt_out\")/win-a-state.json\"\n\
             shot_b=\"$(dirname \"$receipt_out\")/win-b-t514.png\"\n\
             state_b=\"$(dirname \"$receipt_out\")/win-b-state.json\"\n\
             cp '{src_png}' \"$shot_a\"\n\
             cp '{src_png}' \"$shot_b\"\n\
             printf '%s\\n' '{state_514}' > \"$state_a\"\n\
             printf '%s\\n' '{state_514}' > \"$state_b\"\n\
             cat > \"$receipt_out\" <<EOF\n\
             {{\n\
               \"backend\": \"bevy\",\n\
               \"path\": \"live_planes\",\n\
               \"adapter\": {{\n\
                 \"name\": \"llvmpipe (LLVM 19.1.7, 256 bits)\",\n\
                 \"backend\": \"Vulkan\",\n\
                 \"device_type\": \"Cpu\",\n\
                 \"driver\": \"llvmpipe\",\n\
                 \"driver_info\": \"Mesa 25.0.0\"\n\
               }},\n\
               \"captures\": [\n\
                 {{\"tick\": 514, \"shot\": \"$shot_a\", \"state\": \"$state_a\", \"rgb_sha256\": \"{rgb_sha}\"}},\n\
                 {{\"tick\": 514, \"shot\": \"$shot_b\", \"state\": \"$state_b\", \"rgb_sha256\": \"{rgb_sha}\"}}\n\
               ],\n\
               \"readbacks\": 1\n\
             }}\n\
             EOF\n\
             exit \"${{FAKE_HOST_EXIT:-0}}\"\n",
            argv = argv_log.display(),
            env = env_log.display(),
            src_png = fixture_png.display(),
            rgb_sha = good_cap_rgb_sha,
        ),
    );

    let recipe_a = Recipe {
        name: "R_A",
        tape: "oracle/tapes/45_retained_window_battle.tape",
        patches: &[],
        frames: &[7800],
        region: Some(Region::new(10, 10, 20, 20)),
    };
    let recipe_b = Recipe {
        name: "R_B",
        tape: "oracle/tapes/45_retained_window_battle.tape",
        patches: &[],
        frames: &[7800],
        region: Some(Region::new(100, 50, 20, 20)),
    };
    let env_entries = [("PSIV_DEBUG_EVENT", "0x7D")];
    let pairs = vec![
        Pair {
            name: "win-a",
            env: &env_entries,
            tick: 514,
            oracle_frame: oracle_rel,
            oracle_sha256: &oracle_sha,
            recipe: Some(&recipe_a),
        },
        Pair {
            name: "win-b",
            env: &env_entries,
            tick: 514,
            oracle_frame: oracle_rel,
            oracle_sha256: &oracle_sha,
            recipe: Some(&recipe_b),
        },
    ];
    let plan =
        CertificationPlan::from_pairs(pairs.clone(), CertifyFlags::bundled().unwrap()).unwrap();

    let receipt_dir = scratch.path().join("receipt-good");
    let caller_env = env_of(&[
        ("PATH", &std::env::var("PATH").unwrap_or_default()),
        ("LANG", "C"),
        ("PSIV_SETTINGS", "/caller/settings.json"),
        ("PSIV_DEBUG_SHOT", "/caller/single.png"),
        ("PSIV_DEBUG_CAMP", "1"),
        ("PSIV_RUNTIME_PACK", "/caller/wrong-pack"),
        ("PSIV_CAPTURE_SOURCE_SAVE", "/caller/source-save.sav"),
        ("DISPLAY", ":0"),
        ("XAUTHORITY", "/caller/Xauthority"),
    ]);
    let cfg = BevyExecutionConfig::new(&root, &receipt_dir, &fake_host, &canonical_pack, 2)
        .with_inherited_env(caller_env.clone());
    let result = execute_bevy_plan(&plan, &cfg).unwrap();
    assert!(result.outcome.all_passed(), "{:?}", result.outcome.verdicts);
    assert_eq!(result.outcome.planned_launches, 1);
    assert_eq!(result.outcome.executed_launches, 1);
    assert_eq!(result.outcome.workers, 1);
    assert_eq!(result.group_provenance["win-a"].readbacks, 1);
    assert_eq!(result.shared_adapter().unwrap().backend, "Vulkan");

    // Check exact CLI contract: ONLY `--receipt <abs-fresh-file>`.
    let canonical_receipt = fs::canonicalize(&receipt_dir).unwrap();
    let expected_host_receipt = canonical_receipt.join("win-a-bevy-receipt.json");
    let argv_lines: Vec<String> = fs::read_to_string(&argv_log)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(
        argv_lines,
        vec![
            "2".to_owned(),
            "--receipt".to_owned(),
            expected_host_receipt.to_string_lossy().into_owned(),
        ]
    );

    // Check env sanitization and private empty PSIV_SAVE_DIR.
    let probe: BTreeMap<String, String> = fs::read_to_string(&env_log)
        .unwrap()
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
    assert_eq!(probe["SAVE_COUNT"], "0");
    assert_eq!(
        fs::metadata(canonical_receipt.join("win-a-saves"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert_eq!(
        probe["PSIV_SAVE_DIR"],
        canonical_receipt.join("win-a-saves").to_string_lossy()
    );
    assert_eq!(
        probe["PSIV_DEBUG_SHOT_SCHEDULE"],
        canonical_receipt
            .join("win-a-schedule.json")
            .to_string_lossy()
    );
    assert_eq!(probe["PSIV_RUNTIME_PACK"], canonical_pack.to_string_lossy());
    assert_eq!(probe["PSIV_DEBUG_EVENT"], "0x7D");
    assert_eq!(probe["LANG"], "C");
    for absent in [
        "HAS_SETTINGS",
        "HAS_DEBUG_SHOT",
        "HAS_DEBUG_CAMP",
        "HAS_CAPTURE_SOURCE_SAVE",
        "HAS_DISPLAY",
        "HAS_XAUTH",
    ] {
        assert_eq!(probe[absent], "", "{absent} leaked");
    }

    // Write certify.json and verify backend provenance is recorded accurately.
    let bevy_prov = psiv_native_verify::certification::BevyReceiptProvenance {
        host: fake_host.clone(),
        host_sha256: psiv_native_verify::run_root::sha256_file(&fake_host).unwrap(),
        pack_manifest_sha256: sha256(&fs::read(canonical_pack.join("manifest.json")).unwrap()),
        runtime_pack: canonical_pack.clone(),
        path: "live_planes".to_owned(),
        adapter: result.shared_adapter(),
        groups: result.group_provenance.clone(),
    };
    let receipt_record = CertifyReceipt {
        backend: CaptureBackendKind::Bevy,
        git: collect_git_provenance(&root),
        jobs: result.outcome.workers,
        launches: result.outcome.planned_launches,
        oracle_s: result.outcome.oracle_s,
        capture_s: result.outcome.capture_s,
        interrupted: result.outcome.interrupted.clone(),
        run_root: None,
        bevy: Some(bevy_prov),
        pairs: result.outcome.verdicts.clone(),
    };
    let receipt_file = write_receipt(&canonical_receipt, &receipt_record).unwrap();
    let json: Value = serde_json::from_str(&fs::read_to_string(receipt_file).unwrap()).unwrap();
    assert_eq!(json["backend"], "bevy");
    assert!(json.get("run_root").is_none());
    assert_eq!(json["bevy"]["path"], "live_planes");
    assert_eq!(json["bevy"]["adapter"]["backend"], "Vulkan");
    assert_eq!(json["bevy"]["adapter"]["device_type"], "Cpu");
    assert_eq!(json["bevy"]["groups"]["win-a"]["readbacks"], 1);
    assert_eq!(json["pairs"][0]["pass"], true);
    assert_eq!(json["pairs"][0]["host_exit"], 0);
    assert_eq!(json["pairs"][0]["rgb_sha256"], good_cap_rgb_sha);
    assert!(json["pairs"][0].get("godot_exit").is_none());

    assert_eq!(
        json["bevy"]["groups"]["win-a"]["evidence_sha256"]
            .as_str()
            .unwrap()
            .len(),
        64
    );
    // Replace both states with identical, parseable JSON after capture.
    // They still agree at this tick, but neither matches the original bytes.
    let tampered = scratch.path().join("receipt-replaced-state");
    let compare = scratch.path().join("bin/alter-state");
    let state = tampered.join("win-a-state.json");
    write_executable(
        &compare,
        &format!(
            "#!/bin/sh\nset -eu\nprintf ' ' >> '{}'\nprintf ' ' >> '{}'\nprintf 'rmse=0.000000\\n'\n",
            state.display(),
            tampered.join("win-b-state.json").display()
        ),
    );
    let replaced = execute_bevy_plan(
        &plan,
        &BevyExecutionConfig::new(&root, &tampered, &fake_host, &canonical_pack, 1)
            .with_inherited_env(caller_env.clone())
            .with_compare(psiv_native_verify::certification::CompareBackend::Command(
                compare,
            )),
    )
    .unwrap();
    let replaced_state = fs::read(state).unwrap();
    assert!(replaced_state.ends_with(b" "));
    assert_eq!(
        replaced_state,
        fs::read(tampered.join("win-b-state.json")).unwrap()
    );
    for verdict in &replaced.outcome.verdicts {
        assert_eq!(verdict.rmse.as_deref(), Some("0.000000"), "{verdict:?}");
        assert!(!verdict.pass, "{verdict:?}");
        assert!(
            verdict
                .error
                .as_deref()
                .unwrap()
                .contains("evidence changed"),
            "{verdict:?}"
        );
    }

    // A later process can change the schedule while retaining all pixels.
    let dir = scratch.path().join("schedule-changed-after-compare");
    let schedule = dir.join("win-a-schedule.json");
    let command = scratch.path().join("append-to-schedule");
    write_executable(
        &command,
        &format!(
            "#!/bin/sh\nset -eu\nprintf ' ' >> '{}'\nprintf 'rmse=0.000000\\n'\n",
            schedule.display()
        ),
    );
    let changed = execute_bevy_plan(
        &plan,
        &BevyExecutionConfig::new(&root, &dir, &fake_host, &canonical_pack, 1)
            .with_inherited_env(caller_env.clone())
            .with_compare(psiv_native_verify::certification::CompareBackend::Command(
                command,
            )),
    )
    .unwrap();
    assert!(fs::read(&schedule).unwrap().ends_with(b" "));
    assert!(
        changed
            .outcome
            .verdicts
            .iter()
            .all(|v| !v.pass && v.error.as_deref().is_some_and(|s| s.contains("schedule"))),
        "{changed:?}"
    );

    // Negative sentinel 1: 1-bit pixel flip inside region_a (even with valid receipt & updated RGB hash)
    // fails win-a while win-b (different region) still passes.
    let mut flipped_pixels = good_cap_pixels.clone();
    set_pixel(&mut flipped_pixels, 15, 15, [41, 80, 120]); // 1-bit flip inside region_a
    let (flipped_png, flipped_rgb_sha) = retail_png_from_pixels(&flipped_pixels);
    let flipped_fixture = scratch.path().join("fixture-flipped.png");
    fs::write(&flipped_fixture, &flipped_png).unwrap();
    let flipped_host = scratch.path().join("bin/fake-bevy-host-flipped");
    write_executable(
        &flipped_host,
        &format!(
            "#!/bin/sh\nset -eu\n\
             receipt_out=\"$2\"\n\
             dir=\"$(dirname \"$receipt_out\")\"\n\
             cp '{src}' \"$dir/win-a-t514.png\"\n\
             cp '{src}' \"$dir/win-b-t514.png\"\n\
             printf '%s\\n' '{state_514}' > \"$dir/win-a-state.json\"\n\
             printf '%s\\n' '{state_514}' > \"$dir/win-b-state.json\"\n\
             cat > \"$receipt_out\" <<EOF\n\
             {{\"backend\":\"bevy\",\"path\":\"live_planes\",\"adapter\":{{\"name\":\"llvmpipe\",\"backend\":\"Vulkan\",\"device_type\":\"Cpu\",\"driver\":\"llvmpipe\",\"driver_info\":\"Mesa\"}},\"captures\":[{{\"tick\":514,\"shot\":\"$dir/win-a-t514.png\",\"state\":\"$dir/win-a-state.json\",\"rgb_sha256\":\"{sha}\"}},{{\"tick\":514,\"shot\":\"$dir/win-b-t514.png\",\"state\":\"$dir/win-b-state.json\",\"rgb_sha256\":\"{sha}\"}}],\"readbacks\":1}}\n\
             EOF\n",
            src = flipped_fixture.display(),
            sha = flipped_rgb_sha,
        ),
    );
    let receipt_flip = scratch.path().join("receipt-flip");
    let flip_res = execute_bevy_plan(
        &plan,
        &BevyExecutionConfig::new(&root, &receipt_flip, &flipped_host, &canonical_pack, 1)
            .with_inherited_env(caller_env.clone()),
    )
    .unwrap();
    assert!(!flip_res.outcome.all_passed());
    assert!(
        !flip_res.outcome.verdicts[0].pass,
        "win-a must fail on 1-bit flip"
    );
    assert_ne!(
        flip_res.outcome.verdicts[0].rmse.as_deref(),
        Some("0.000000")
    );
    assert!(
        flip_res.outcome.verdicts[1].pass,
        "win-b region was unaffected"
    );

    // Negative sentinel 2: non-zero exit fails every pair even if valid receipt and matching PNGs were written.
    let mut fail_env = caller_env;
    fail_env.insert("FAKE_HOST_EXIT".to_owned(), "7".to_owned());
    let receipt_fail = scratch.path().join("receipt-nonzero");
    let fail_res = execute_bevy_plan(
        &plan,
        &BevyExecutionConfig::new(&root, &receipt_fail, &fake_host, &canonical_pack, 1)
            .with_inherited_env(fail_env),
    )
    .unwrap();
    assert!(!fail_res.outcome.all_passed());
    for verdict in &fail_res.outcome.verdicts {
        assert!(!verdict.pass);
        assert_eq!(verdict.host_exit, Some(7));
        assert!(
            verdict
                .error
                .as_deref()
                .is_some_and(|e| e.contains("exited 7")),
            "{verdict:?}"
        );
    }
}

#[test]
fn bevy_plain_certification_refuses_a_receipt_augmented_with_source_save() {
    let (scratch, root, canonical_pack) =
        setup_minimal_bevy_root("certify-bevy-source-save-receipt");
    let scratch_dir = fs::canonicalize(scratch.path()).unwrap();
    let (oracle_png, oracle_rgb) = solid_retail_png([20, 60, 100]);
    let oracle_sha = sha256(&oracle_png);
    let oracle_rel = "frame_200.png";
    let oracle_path = root.join(oracle_rel);
    fs::create_dir_all(oracle_path.parent().unwrap()).unwrap();
    fs::write(&oracle_path, &oracle_png).unwrap();

    let src_png = scratch_dir.join("fixture.png");
    fs::write(&src_png, &oracle_png).unwrap();
    let fake_host = scratch_dir.join("bin/source-save-bevy-host");
    let source_save_sha = "0123456789abcdef".repeat(4);
    write_executable(
        &fake_host,
        &format!(
            "#!/bin/sh\nset -eu\n\
             receipt_out=\"$2\"\n\
             dir=\"$(dirname \"$receipt_out\")\"\n\
             cp '{src}' \"$dir/win-t200.png\"\n\
             printf '%s\\n' '{state}' > \"$dir/win-state.json\"\n\
             if [ \"${{FAKE_SOURCE_SAVE:-}}\" = '1' ]; then\n\
               cat > \"$receipt_out\" <<EOF\n\
             {{\"backend\":\"bevy\",\"path\":\"live_planes\",\"adapter\":{{\"name\":\"llvmpipe\",\"backend\":\"Vulkan\",\"device_type\":\"Cpu\",\"driver\":\"llvmpipe\",\"driver_info\":\"Mesa\"}},\"captures\":[{{\"tick\":200,\"shot\":\"$dir/win-t200.png\",\"state\":\"$dir/win-state.json\",\"rgb_sha256\":\"{rgb}\"}}],\"readbacks\":1,\"source_save\":{{\"slot\":1,\"sha256\":\"{source_save}\"}}}}\n\
             EOF\n\
             else\n\
               cat > \"$receipt_out\" <<EOF\n\
             {{\"backend\":\"bevy\",\"path\":\"live_planes\",\"adapter\":{{\"name\":\"llvmpipe\",\"backend\":\"Vulkan\",\"device_type\":\"Cpu\",\"driver\":\"llvmpipe\",\"driver_info\":\"Mesa\"}},\"captures\":[{{\"tick\":200,\"shot\":\"$dir/win-t200.png\",\"state\":\"$dir/win-state.json\",\"rgb_sha256\":\"{rgb}\"}}],\"readbacks\":1}}\n\
             EOF\n\
             fi\n",
            src = src_png.display(),
            state = game_state(200),
            rgb = oracle_rgb,
            source_save = source_save_sha,
        ),
    );

    let pair_env = [("PSIV_DEBUG_EVENT", "0x7D")];
    let pairs = vec![Pair {
        name: "win",
        env: &pair_env,
        tick: 200,
        oracle_frame: oracle_rel,
        oracle_sha256: &oracle_sha,
        recipe: None,
    }];
    let plan = CertificationPlan::from_pairs(pairs, CertifyFlags::bundled().unwrap()).unwrap();

    let baseline_env = env_of(&[("PATH", &std::env::var("PATH").unwrap_or_default())]);
    let baseline_receipt = scratch_dir.join("receipt-source-save-baseline");
    let baseline = execute_bevy_plan(
        &plan,
        &BevyExecutionConfig::new(&root, &baseline_receipt, &fake_host, &canonical_pack, 1)
            .with_inherited_env(baseline_env),
    )
    .unwrap();
    assert!(
        baseline.outcome.all_passed(),
        "{:?}",
        baseline.outcome.verdicts
    );
    assert_eq!(baseline.group_provenance.len(), 1);

    let source_save_env = env_of(&[
        ("PATH", &std::env::var("PATH").unwrap_or_default()),
        ("FAKE_SOURCE_SAVE", "1"),
    ]);
    let refused_receipt = scratch_dir.join("receipt-source-save-refused");
    let refused = execute_bevy_plan(
        &plan,
        &BevyExecutionConfig::new(&root, &refused_receipt, &fake_host, &canonical_pack, 1)
            .with_inherited_env(source_save_env),
    )
    .unwrap();
    assert!(!refused.outcome.all_passed());
    assert!(refused.group_provenance.is_empty());
    assert_eq!(refused.outcome.verdicts.len(), 1);
    let verdict = &refused.outcome.verdicts[0];
    assert!(!verdict.pass, "{verdict:?}");
    assert_eq!(verdict.host_exit, Some(0));
    assert!(
        verdict
            .error
            .as_deref()
            .is_some_and(|error| error.contains("source save")),
        "{verdict:?}"
    );
}

#[test]
fn bevy_cli_writes_title_verdict_without_godot_xvfb_or_extension() {
    let (scratch, root, canonical_pack) = setup_minimal_bevy_root("certify-bevy-cli-bin");
    let scratch_dir = fs::canonicalize(scratch.path()).unwrap();
    let receipt = scratch_dir.join("receipt-cli");
    let fake_host = scratch_dir.join("bin/fake-bevy-cli");
    write_executable(&fake_host, "#!/bin/sh\nexit 0\n");

    // Keep PATH empty to prove the admitted capture needs no engine install.
    let lock_file = scratch_dir.join("heavy.lock");
    let mut cmd = Command::new(BIN);
    cmd.args([
        "certify",
        "--backend",
        "bevy",
        "--bevy-host",
        fake_host.to_str().unwrap(),
        "--no-build",
        "--no-oracle-regen",
        "--only",
        "title",
        "--root",
        root.to_str().unwrap(),
        "--receipt-dir",
        receipt.to_str().unwrap(),
    ])
    .env_clear()
    .env("PATH", "")
    .stdin(Stdio::null());
    #[cfg(target_os = "linux")]
    cmd.env("PSIV_HEAVY_LOCK", &lock_file);
    #[cfg(not(target_os = "linux"))]
    {
        let gate =
            crate::cli::setup_fake_gate(&scratch_dir, 1, &scratch_dir.join("gate.log"), &lock_file);
        cmd.arg("--gate-bin").arg(gate);
    }
    let out = cmd
        .output()
        .expect("run psiv-native-verify certify --backend bevy");

    // Oracle frame for `title` is absent in the synthetic root -> exit 1 (not 2 refused),
    // and certify.json is atomically published with backend="bevy".
    assert_eq!(
        out.status.code(),
        Some(1),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    #[cfg(target_os = "linux")]
    {
        assert!(lock_file.exists(), "in-process gate must use isolated lock");
        crate::signal_helpers::assert_lock_released(&lock_file);
    }
    let receipt_json: Value =
        serde_json::from_str(&fs::read_to_string(receipt.join("certify.json")).unwrap()).unwrap();
    assert_eq!(receipt_json["backend"], "bevy");
    assert!(receipt_json.get("run_root").is_none());
    assert_eq!(receipt_json["bevy"]["path"], "live_planes");
    assert_eq!(
        receipt_json["bevy"]["host"],
        fake_host.to_string_lossy().as_ref()
    );
    assert!(
        receipt_json["bevy"]["host_sha256"]
            .as_str()
            .is_some_and(|s| s.len() == 64)
    );
    assert_eq!(receipt_json["pairs"][0]["pair"], "title");
    assert_eq!(receipt_json["pairs"][0]["pass"], false);
    let hash = sha256(&fs::read(canonical_pack.join("manifest.json")).unwrap());
    assert_eq!(receipt_json["bevy"]["pack_manifest_sha256"], hash);

    // A second invocation must leave even a failed run's evidence intact.
    let path = receipt.join("certify.json");
    let previous = fs::read(&path).unwrap();
    let repeated = cmd.output().expect("repeat with occupied receipt path");
    assert_eq!(repeated.status.code(), Some(2), "{repeated:?}");
    assert_eq!(fs::read(path).unwrap(), previous);
}

#[test]
fn bevy_launch_refuses_preexisting_artifacts_symlink_receipt_dir_and_enforces_timeout_and_cancel() {
    let (scratch, root, canonical_pack) = setup_minimal_bevy_root("certify-bevy-supervision");
    let groups = group_tasks(&[CaptureTask {
        name: "slow-a".into(),
        env: env_of(&[("PSIV_DEBUG_EVENT", "0x30")]),
        tick: 60,
    }])
    .unwrap();
    let group = &groups[0];

    let slow_host = scratch.path().join("bin/slow-bevy-host");
    let started_marker = scratch.path().join("slow-started");
    write_executable(
        &slow_host,
        &format!(
            "#!/bin/sh\nprintf 'started\\n' > '{m}.tmp' && mv '{m}.tmp' '{m}'\nsleep 30\n",
            m = started_marker.display()
        ),
    );

    // 1. Symlinked receipt dir is refused before launching host.
    let real_receipt = scratch.path().join("real-receipt");
    fs::create_dir_all(&real_receipt).unwrap();
    let symlink_receipt = scratch.path().join("link-receipt");
    symlink(&real_receipt, &symlink_receipt).unwrap();
    let err = capture_bevy_launch_group(&BevyLaunchRequest {
        group,
        bevy_host: &slow_host,
        runtime_pack: &canonical_pack,
        receipt: &symlink_receipt,
        inherited_env: &BTreeMap::new(),
        timeout: LaunchTimeout::Fixed(Duration::from_secs(1)),
    })
    .unwrap_err();
    assert!(matches!(err, ExecutionError::Io { .. }), "{err}");
    assert!(!started_marker.exists());

    // 2. Pre-existing --receipt file is refused before launching host.
    let stale_receipt_dir = scratch.path().join("stale-receipt-dir");
    fs::create_dir_all(&stale_receipt_dir).unwrap();
    fs::write(stale_receipt_dir.join("slow-a-bevy-receipt.json"), b"{}").unwrap();
    let err = capture_bevy_launch_group(&BevyLaunchRequest {
        group,
        bevy_host: &slow_host,
        runtime_pack: &canonical_pack,
        receipt: &stale_receipt_dir,
        inherited_env: &BTreeMap::new(),
        timeout: LaunchTimeout::Fixed(Duration::from_secs(1)),
    })
    .unwrap_err();
    assert!(err.to_string().contains("already exists"), "{err}");
    assert!(!started_marker.exists());

    // 3. Non-empty PSIV_SAVE_DIR is refused before launching host.
    let dirty_saves_dir = scratch.path().join("dirty-saves-dir");
    fs::create_dir_all(dirty_saves_dir.join("slow-a-saves")).unwrap();
    fs::write(dirty_saves_dir.join("slow-a-saves/slot0.sav"), b"old").unwrap();
    let err = capture_bevy_launch_group(&BevyLaunchRequest {
        group,
        bevy_host: &slow_host,
        runtime_pack: &canonical_pack,
        receipt: &dirty_saves_dir,
        inherited_env: &BTreeMap::new(),
        timeout: LaunchTimeout::Fixed(Duration::from_secs(1)),
    })
    .unwrap_err();
    assert!(err.to_string().contains("not empty"), "{err}");
    assert!(!started_marker.exists());

    // 4. Fixed timeout terminates a hung Bevy host cleanly and fails the group.
    let timeout_receipt = scratch.path().join("timeout-receipt");
    let timeout_out = capture_bevy_launch_group(&BevyLaunchRequest {
        group,
        bevy_host: &slow_host,
        runtime_pack: &canonical_pack,
        receipt: &timeout_receipt,
        inherited_env: &env_of(&[("PATH", &std::env::var("PATH").unwrap_or_default())]),
        timeout: LaunchTimeout::Fixed(Duration::from_millis(150)),
    })
    .unwrap();
    assert!(timeout_out.timed_out);
    assert_eq!(timeout_out.host_exit, 124);
    assert!(
        timeout_out
            .host_error
            .as_deref()
            .is_some_and(|e| e.contains("timed out"))
    );

    // 5. Cooperative cancel terminates a running Bevy host promptly with Interrupted.
    let _ = fs::remove_file(&started_marker);
    let (cancel, watcher) = cancel_at_marker(&started_marker);
    let cancel_receipt = scratch.path().join("cancel-receipt");
    let cancel_err = capture_bevy_launch_group_cancellable(
        &BevyLaunchRequest {
            group,
            bevy_host: &slow_host,
            runtime_pack: &canonical_pack,
            receipt: &cancel_receipt,
            inherited_env: &env_of(&[("PATH", &std::env::var("PATH").unwrap_or_default())]),
            timeout: LaunchTimeout::Fixed(Duration::from_secs(30)),
        },
        Some(&cancel),
    )
    .unwrap_err();
    assert!(watcher.join().unwrap().elapsed() < Duration::from_secs(5));
    assert!(
        matches!(cancel_err, ExecutionError::Interrupted(_)),
        "{cancel_err}"
    );
    let _ = root;
}

#[test]
fn bevy_env_host_only_applies_when_opt_in_and_multi_group_cancel_preserves_completed_group() {
    let state_200 = crate::bevy::game_state(200);
    let (scratch, root, canonical_pack) = setup_minimal_bevy_root("certify-bevy-env-and-cancel");
    let scratch_dir = fs::canonicalize(scratch.path()).unwrap();
    let receipt = scratch_dir.join("receipt-env-host");
    let fake_host = scratch_dir.join("bin/env-bevy-host");
    write_executable(&fake_host, "#!/bin/sh\nexit 0\n");

    // Explicit --backend godot keeps the legacy backend and never resolves
    // PSIV_BEVY_HOST.
    let godot_receipt = scratch_dir.join("receipt-godot");
    let godot_default = Command::new(BIN)
        .args([
            "certify",
            "--backend",
            "godot",
            "--no-build",
            "--no-oracle-regen",
            "--only",
            "title",
            "--root",
            root.to_str().unwrap(),
            "--receipt-dir",
            godot_receipt.to_str().unwrap(),
        ])
        .env_clear()
        .env("PATH", "")
        .env(BEVY_HOST_ENV, &fake_host)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(godot_default.status.code(), Some(2));
    assert!(
        !godot_receipt.join("certify.json").exists(),
        "--backend godot must ignore PSIV_BEVY_HOST and refuse missing Godot"
    );

    // Default certify backend resolves PSIV_BEVY_HOST when no --bevy-host is given.
    let lock_file = scratch_dir.join("heavy.lock");
    let mut opt_in_cmd = Command::new(BIN);
    opt_in_cmd
        .args([
            "certify",
            "--no-build",
            "--no-oracle-regen",
            "--only",
            "title",
            "--root",
            root.to_str().unwrap(),
            "--receipt-dir",
            receipt.to_str().unwrap(),
        ])
        .env_clear()
        .env("PATH", "")
        .env(BEVY_HOST_ENV, &fake_host)
        .stdin(Stdio::null());
    #[cfg(target_os = "linux")]
    opt_in_cmd.env("PSIV_HEAVY_LOCK", &lock_file);
    #[cfg(not(target_os = "linux"))]
    {
        let gate =
            crate::cli::setup_fake_gate(&scratch_dir, 1, &scratch_dir.join("gate.log"), &lock_file);
        opt_in_cmd.arg("--gate-bin").arg(gate);
    }
    let opt_in = opt_in_cmd.output().unwrap();
    assert_eq!(
        opt_in.status.code(),
        Some(1),
        "stderr: {}",
        String::from_utf8_lossy(&opt_in.stderr)
    );
    #[cfg(target_os = "linux")]
    {
        assert!(lock_file.exists(), "in-process gate must use isolated lock");
        crate::signal_helpers::assert_lock_released(&lock_file);
    }
    let receipt_json: Value =
        serde_json::from_str(&fs::read_to_string(receipt.join("certify.json")).unwrap()).unwrap();
    assert_eq!(receipt_json["backend"], "bevy");
    assert_eq!(
        receipt_json["bevy"]["host"],
        fake_host.to_string_lossy().as_ref()
    );

    // CertifyReceipt rejects mismatched backend vs provenance fields.
    let bad_receipt = CertifyReceipt {
        backend: CaptureBackendKind::Bevy,
        git: collect_git_provenance(&root),
        jobs: 1,
        launches: 1,
        oracle_s: 0.0,
        capture_s: 0.0,
        interrupted: None,
        run_root: None,
        bevy: None,
        pairs: Vec::new(),
    };
    assert!(bad_receipt.to_json().is_err());

    // Multi-group cancel with 1 worker preserves first completed group while cancelling the second.
    let (oracle_png, oracle_rgb) = solid_retail_png([20, 60, 100]);
    let oracle_sha = sha256(&oracle_png);
    let oracle_rel = "frame_100.png";
    let oracle_path = root.join(oracle_rel);
    fs::create_dir_all(oracle_path.parent().unwrap()).unwrap();
    fs::write(&oracle_path, &oracle_png).unwrap();

    let second_started = scratch.path().join("second-group-started");
    let multi_host = scratch.path().join("bin/multi-group-host");
    let src_png = scratch.path().join("multi.png");
    fs::write(&src_png, &oracle_png).unwrap();
    write_executable(
        &multi_host,
        &format!(
            "#!/bin/sh\nset -eu\n\
             receipt_out=\"$2\"\n\
             dir=\"$(dirname \"$receipt_out\")\"\n\
             if [ \"${{PSIV_DEBUG_EVENT:-}}\" = '0x30' ]; then\n\
               printf 'started\\n' > '{marker}.tmp' && mv '{marker}.tmp' '{marker}'\n\
               sleep 30\n\
               exit 0\n\
             fi\n\
             cp '{src}' \"$dir/first-t200.png\"\n\
             printf '%s\\n' '{state_200}' > \"$dir/first-state.json\"\n\
             cat > \"$receipt_out\" <<EOF\n\
             {{\"backend\":\"bevy\",\"path\":\"live_planes\",\"adapter\":{{\"name\":\"llvmpipe\",\"backend\":\"Vulkan\",\"device_type\":\"Cpu\",\"driver\":\"llvmpipe\",\"driver_info\":\"Mesa\"}},\"captures\":[{{\"tick\":200,\"shot\":\"$dir/first-t200.png\",\"state\":\"$dir/first-state.json\",\"rgb_sha256\":\"{rgb}\"}}],\"readbacks\":1}}\n\
             EOF\n",
            marker = second_started.display(),
            src = src_png.display(),
            rgb = oracle_rgb,
        ),
    );
    let env_first = [("PSIV_DEBUG_EVENT", "0x7D")];
    let env_second = [("PSIV_DEBUG_EVENT", "0x30")];
    let pairs = vec![
        Pair {
            name: "first",
            env: &env_first,
            tick: 200, // higher tick -> scheduled first (longest-first)
            oracle_frame: oracle_rel,
            oracle_sha256: &oracle_sha,
            recipe: None,
        },
        Pair {
            name: "second",
            env: &env_second,
            tick: 60, // scheduled second
            oracle_frame: oracle_rel,
            oracle_sha256: &oracle_sha,
            recipe: None,
        },
    ];
    let plan = CertificationPlan::from_pairs(pairs, CertifyFlags::bundled().unwrap()).unwrap();

    let (cancel, watcher) = cancel_at_marker(&second_started);

    let multi_receipt = scratch.path().join("receipt-multi-cancel");
    let cfg = BevyExecutionConfig::new(&root, &multi_receipt, &multi_host, &canonical_pack, 1)
        .with_inherited_env(env_of(&[(
            "PATH",
            &std::env::var("PATH").unwrap_or_default(),
        )]))
        .with_cancel(cancel);
    let result = execute_bevy_plan(&plan, &cfg).unwrap();
    assert!(watcher.join().unwrap().elapsed() < Duration::from_secs(5));

    assert!(result.outcome.interrupted.is_some());
    assert!(result.outcome.verdicts[0].pass, "first group must pass");
    assert!(!result.outcome.verdicts[1].pass, "second group must fail");
    assert!(
        result.outcome.verdicts[1]
            .error
            .as_deref()
            .is_some_and(|e| e.contains("interrupted"))
    );
}
