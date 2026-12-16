use super::*;
use crate::capture::runner::publish_receipt;
use crate::capture::validate::write_new_file;
use kit_io::{STAGING_PREFIX, publish_new};

fn list_temp_files(dir: &Path) -> Vec<String> {
    fs::read_dir(dir)
        .unwrap()
        .filter_map(|entry| {
            let name = entry.ok()?.file_name().to_string_lossy().into_owned();
            (name.starts_with(".psiv-tmp-") || kit_io::is_staging_name(name.as_ref()))
                .then_some(name)
        })
        .collect()
}

#[test]
fn unsorted_schedule_is_refused_before_any_file_is_written() {
    // Capture results must preserve schedule order.
    let root = unique_temp("reg-order");
    let receipt_dir = root.join("receipts");
    let save_dir = receipt_dir.join("group-saves");
    make_private_dir(&receipt_dir);
    make_private_dir(&save_dir);
    let canonical_dir = fs::canonicalize(&receipt_dir).unwrap();

    let shot_1 = canonical_dir.join("a-t1.png");
    let shot_10 = canonical_dir.join("a-t10.png");
    let shot_24 = canonical_dir.join("c-t24.png");
    let shot_25 = canonical_dir.join("b-t25.png");
    let shot_25_b = canonical_dir.join("b2-t25.png");
    let shot_40 = canonical_dir.join("d-t40.png");
    let schedule = canonical_dir.join("order-schedule.json");

    let mut env = BTreeMap::new();
    env.insert(
        "PSIV_RUNTIME_PACK".into(),
        default_sandbox_pack().into_os_string(),
    );
    env.insert("PSIV_SAVE_DIR".into(), save_dir.into_os_string());
    env.insert(
        "PSIV_DEBUG_SHOT_SCHEDULE".into(),
        schedule.clone().into_os_string(),
    );

    let receipt_path = canonical_dir.join("order-receipt.json");

    for bad_schedule in [
        json!([
            {"tick": 25, "shot": shot_25.to_str().unwrap()},
            {"tick": 10, "shot": shot_10.to_str().unwrap()},
        ]),
        json!([
            {"tick": 1, "shot": shot_1.to_str().unwrap()},
            {"tick": 25, "shot": shot_25.to_str().unwrap()},
            {"tick": 10, "shot": shot_10.to_str().unwrap()},
            {"tick": 40, "shot": shot_40.to_str().unwrap()},
        ]),
        json!([
            {"tick": 10, "shot": shot_10.to_str().unwrap()},
            {"tick": 25, "shot": shot_25.to_str().unwrap()},
            {"tick": 25, "shot": shot_25_b.to_str().unwrap()},
            {"tick": 24, "shot": shot_24.to_str().unwrap()},
        ]),
    ] {
        fs::write(&schedule, serde_json::to_vec_pretty(&bad_schedule).unwrap()).unwrap();
        assert!(
            CapturePlan::prepare(&receipt_path, env_lookup_from(&env)).is_err(),
            "non-monotonic schedule ticks must be refused up front rather than silently reordered"
        );
    }

    // Discriminating positive control: non-decreasing schedule with coinciding ticks succeeds.
    fs::write(
        &schedule,
        serde_json::to_vec_pretty(&json!([
            {"tick": 1, "shot": shot_1.to_str().unwrap()},
            {"tick": 25, "shot": shot_25.to_str().unwrap()},
            {"tick": 25, "shot": shot_25_b.to_str().unwrap()},
            {"tick": 40, "shot": shot_40.to_str().unwrap()},
        ]))
        .unwrap(),
    )
    .unwrap();
    let plan = CapturePlan::prepare(&receipt_path, env_lookup_from(&env))
        .expect("sorted non-decreasing schedule must be accepted");
    assert_eq!(
        plan.entries.iter().map(|e| e.tick).collect::<Vec<_>>(),
        vec![1, 25, 25, 40]
    );
    assert!(!receipt_path.exists());
    assert!(!shot_1.exists());
    fs::remove_dir_all(&root).unwrap();
}

#[cfg(unix)]
#[test]
fn symlink_ancestors_are_refused_in_receipt_and_output_paths() {
    // Every ancestor component of receipt, save_dir,
    // schedule, and scheduled outputs must reject symlinks.
    use std::os::unix::fs::symlink;

    let root = unique_temp("reg-symlink-ancestor");
    let real_outer = root.join("real-outer");
    let real_sub = real_outer.join("real-sub");
    let save_dir = real_sub.join("saves");
    make_private_dir(&real_outer);
    make_private_dir(&real_sub);
    make_private_dir(&save_dir);

    let canonical_sub = fs::canonicalize(&real_sub).unwrap();
    let canonical_save = fs::canonicalize(&save_dir).unwrap();
    let link_outer = root.join("link-outer");
    symlink(&real_outer, &link_outer).unwrap();
    let aliased_sub = link_outer.join("real-sub");

    let real_shot = canonical_sub.join("pair-t1.png");
    let real_state = canonical_sub.join("pair-t1.json");
    let real_receipt = canonical_sub.join("receipt.json");
    let real_schedule = canonical_sub.join("schedule.json");

    let aliased_shot = aliased_sub.join("pair-t1.png");
    let aliased_state = aliased_sub.join("pair-t1.json");
    let aliased_receipt = aliased_sub.join("receipt.json");
    let aliased_save = aliased_sub.join("saves");
    let aliased_schedule = aliased_sub.join("schedule.json");

    let make_env = |save: &Path, sched: &Path| {
        let mut env = BTreeMap::new();
        env.insert(
            "PSIV_RUNTIME_PACK".into(),
            default_sandbox_pack().into_os_string(),
        );
        env.insert("PSIV_SAVE_DIR".into(), save.as_os_str().to_os_string());
        env.insert(
            "PSIV_DEBUG_SHOT_SCHEDULE".into(),
            sched.as_os_str().to_os_string(),
        );
        env
    };

    // 1. Receipt and shot through symlink ancestor -> refused.
    fs::write(
        &real_schedule,
        serde_json::to_vec_pretty(&json!([
            {"tick": 1, "shot": aliased_shot.to_str().unwrap()}
        ]))
        .unwrap(),
    )
    .unwrap();
    assert!(
        CapturePlan::prepare(
            &aliased_receipt,
            env_lookup_from(&make_env(&canonical_save, &real_schedule))
        )
        .is_err(),
        "receipt and scheduled paths traversing a symlink ancestor must be refused"
    );

    // 2. Real receipt, symlink ancestor on PSIV_SAVE_DIR -> refused.
    fs::write(
        &real_schedule,
        serde_json::to_vec_pretty(&json!([
            {"tick": 1, "shot": real_shot.to_str().unwrap(), "state": real_state.to_str().unwrap()}
        ]))
        .unwrap(),
    )
    .unwrap();
    assert!(
        CapturePlan::prepare(
            &real_receipt,
            env_lookup_from(&make_env(&aliased_save, &real_schedule))
        )
        .is_err(),
        "PSIV_SAVE_DIR traversing a symlink ancestor must be refused"
    );

    // 3. Real receipt, symlink ancestor on PSIV_DEBUG_SHOT_SCHEDULE -> refused.
    assert!(
        CapturePlan::prepare(
            &real_receipt,
            env_lookup_from(&make_env(&canonical_save, &aliased_schedule))
        )
        .is_err(),
        "PSIV_DEBUG_SHOT_SCHEDULE traversing a symlink ancestor must be refused"
    );

    // 4. Real receipt, symlink ancestor on scheduled shot -> refused.
    fs::write(
        &real_schedule,
        serde_json::to_vec_pretty(&json!([
            {"tick": 1, "shot": aliased_shot.to_str().unwrap(), "state": real_state.to_str().unwrap()}
        ]))
        .unwrap(),
    )
    .unwrap();
    assert!(
        CapturePlan::prepare(
            &real_receipt,
            env_lookup_from(&make_env(&canonical_save, &real_schedule))
        )
        .is_err(),
        "scheduled shot traversing a symlink ancestor must be refused"
    );

    // 5. Real receipt, symlink ancestor on scheduled state -> refused.
    fs::write(
        &real_schedule,
        serde_json::to_vec_pretty(&json!([
            {"tick": 1, "shot": real_shot.to_str().unwrap(), "state": aliased_state.to_str().unwrap()}
        ]))
        .unwrap(),
    )
    .unwrap();
    assert!(
        CapturePlan::prepare(
            &real_receipt,
            env_lookup_from(&make_env(&canonical_save, &real_schedule))
        )
        .is_err(),
        "scheduled state traversing a symlink ancestor must be refused"
    );

    // Discriminating positive control: identical fixture via real paths succeeds.
    fs::write(
        &real_schedule,
        serde_json::to_vec_pretty(&json!([
            {"tick": 1, "shot": real_shot.to_str().unwrap(), "state": real_state.to_str().unwrap()}
        ]))
        .unwrap(),
    )
    .unwrap();
    assert!(
        CapturePlan::prepare(
            &real_receipt,
            env_lookup_from(&make_env(&canonical_save, &real_schedule))
        )
        .is_ok(),
        "identical fixture with real non-symlink paths must succeed"
    );

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn refuses_root_pack_aliasing_schedule_overlap_and_interior_dot_paths() {
    let root = unique_temp("neg-root-alias");
    let synth_pack = root.join("pack");
    let pack_sub = synth_pack.join("sub");
    let receipt_dir = root.join("receipts");
    let save_dir = receipt_dir.join("saves");
    make_private_dir(&synth_pack);
    make_private_dir(&pack_sub);
    fs::write(synth_pack.join("manifest.json"), b"{\"synthetic\":true}").unwrap();
    let pack_hash_before = hash_directory_tree(&synth_pack).unwrap();
    make_private_dir(&receipt_dir);
    make_private_dir(&save_dir);

    let canonical_pack = fs::canonicalize(&synth_pack).unwrap();
    let canonical_dir = fs::canonicalize(&receipt_dir).unwrap();
    let canonical_save = fs::canonicalize(&save_dir).unwrap();
    let receipt_path = canonical_dir.join("out-receipt.json");
    let schedule_path = canonical_dir.join("schedule.json");
    let valid_shot = canonical_dir.join("ok-t1.png");
    let valid_state = canonical_dir.join("ok-t1.json");

    let write_valid_sched = |path: &Path| {
        fs::write(
            path,
            serde_json::to_vec_pretty(&json!([
                {"tick": 1, "shot": valid_shot.to_str().unwrap(), "state": valid_state.to_str().unwrap()}
            ]))
            .unwrap(),
        )
        .unwrap();
    };
    write_valid_sched(&schedule_path);

    let make_env = |pack: &Path, save: &Path, sched: &Path| {
        let mut env = BTreeMap::new();
        env.insert("PSIV_RUNTIME_PACK".into(), pack.as_os_str().to_os_string());
        env.insert("PSIV_SAVE_DIR".into(), save.as_os_str().to_os_string());
        env.insert(
            "PSIV_DEBUG_SHOT_SCHEDULE".into(),
            sched.as_os_str().to_os_string(),
        );
        env
    };

    // 1. Filesystem root as receipt parent or PSIV_RUNTIME_PACK -> refused.
    assert!(
        CapturePlan::prepare(
            Path::new("/psiv-root-receipt.json"),
            env_lookup_from(&make_env(&canonical_pack, &canonical_save, &schedule_path))
        )
        .is_err()
    );
    assert!(
        CapturePlan::prepare(
            &receipt_path,
            env_lookup_from(&make_env(Path::new("/"), &canonical_save, &schedule_path))
        )
        .is_err()
    );

    // 2. Schedule file overlapping PSIV_RUNTIME_PACK -> refused.
    let pack_schedule = canonical_pack.join("schedule.json");
    write_valid_sched(&pack_schedule);
    assert!(
        CapturePlan::prepare(
            &receipt_path,
            env_lookup_from(&make_env(&canonical_pack, &canonical_save, &pack_schedule))
        )
        .is_err()
    );
    fs::remove_file(&pack_schedule).unwrap();

    // 3. Interior `.` and trailing `/.` segments (which Path::components strips) -> refused.
    let dot_receipt = PathBuf::from(format!("{}/./out-receipt.json", canonical_dir.display()));
    let trailing_dot_receipt =
        PathBuf::from(format!("{}/out-receipt.json/.", canonical_dir.display()));
    for bad_receipt in [&dot_receipt, &trailing_dot_receipt] {
        assert!(
            CapturePlan::prepare(
                bad_receipt,
                env_lookup_from(&make_env(&canonical_pack, &canonical_save, &schedule_path))
            )
            .is_err(),
            "receipt path with '.' segment must be refused: {}",
            bad_receipt.display()
        );
    }

    let dot_save = PathBuf::from(format!("{}/./saves", canonical_dir.display()));
    assert!(
        CapturePlan::prepare(
            &receipt_path,
            env_lookup_from(&make_env(&canonical_pack, &dot_save, &schedule_path))
        )
        .is_err()
    );

    let dot_sched = PathBuf::from(format!("{}/./schedule.json", canonical_dir.display()));
    assert!(
        CapturePlan::prepare(
            &receipt_path,
            env_lookup_from(&make_env(&canonical_pack, &canonical_save, &dot_sched))
        )
        .is_err()
    );

    for bad_shot in [
        format!("{}/./dot-shot.png", canonical_dir.display()),
        format!("{}/dot-shot.png/.", canonical_dir.display()),
    ] {
        fs::write(
            &schedule_path,
            serde_json::to_vec_pretty(&json!([{"tick": 1, "shot": bad_shot}])).unwrap(),
        )
        .unwrap();
        assert!(
            CapturePlan::prepare(
                &receipt_path,
                env_lookup_from(&make_env(&canonical_pack, &canonical_save, &schedule_path))
            )
            .is_err(),
            "scheduled shot with '.' segment must be refused: {bad_shot}"
        );
    }

    let dot_state = format!("{}/./dot-state.json", canonical_dir.display());
    fs::write(
        &schedule_path,
        serde_json::to_vec_pretty(&json!([{
            "tick": 1,
            "shot": valid_shot.to_str().unwrap(),
            "state": dot_state,
        }]))
        .unwrap(),
    )
    .unwrap();
    assert!(
        CapturePlan::prepare(
            &receipt_path,
            env_lookup_from(&make_env(&canonical_pack, &canonical_save, &schedule_path))
        )
        .is_err()
    );

    // 4. Non-canonical double-slash single scheduled output refused on Unix.
    #[cfg(unix)]
    {
        let double_slash_shot = format!("{}//single.png", canonical_dir.display());
        fs::write(
            &schedule_path,
            serde_json::to_vec_pretty(&json!([{"tick": 1, "shot": double_slash_shot}])).unwrap(),
        )
        .unwrap();
        assert!(
            CapturePlan::prepare(
                &receipt_path,
                env_lookup_from(&make_env(&canonical_pack, &canonical_save, &schedule_path))
            )
            .is_err()
        );
    }

    write_valid_sched(&schedule_path);

    // 5. Unix pack symlink aliasing: pack symlink inside receipt_dir, pack symlink to
    //    receipt_dir, and receipt via symlink ancestor into pack.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;

        let outside = root.join("outside");
        make_private_dir(&outside);

        let pack_link_inside_receipt = canonical_dir.join("pack-link");
        symlink(&canonical_pack, &pack_link_inside_receipt).unwrap();
        assert!(
            CapturePlan::prepare(
                &receipt_path,
                env_lookup_from(&make_env(
                    &pack_link_inside_receipt,
                    &canonical_save,
                    &schedule_path
                ))
            )
            .is_err(),
            "pack symlink located inside receipt parent must be refused"
        );
        // A separate mount can reach the same forbidden link through a
        // chain with a relative symlink target.
        let chained = outside.join("through-receipt");
        symlink(&pack_link_inside_receipt, &chained).unwrap();
        let indirect = outside.join("relative-alias");
        symlink("through-receipt", &indirect).unwrap();
        assert!(
            CapturePlan::prepare(
                &receipt_path,
                env_lookup_from(&make_env(&indirect, &canonical_save, &schedule_path))
            )
            .is_err(),
            "a mount link hidden inside the output directory was accepted"
        );
        fs::remove_file(&indirect).unwrap();
        fs::remove_file(&chained).unwrap();
        fs::remove_file(&pack_link_inside_receipt).unwrap();

        let pack_link_to_receipt = outside.join("pack-to-receipt");
        symlink(&canonical_dir, &pack_link_to_receipt).unwrap();
        assert!(
            CapturePlan::prepare(
                &receipt_path,
                env_lookup_from(&make_env(
                    &pack_link_to_receipt,
                    &canonical_save,
                    &schedule_path
                ))
            )
            .is_err(),
            "pack symlink pointing to receipt parent must be refused"
        );

        let pack_alias_dir = outside.join("pack-alias");
        symlink(&canonical_pack, &pack_alias_dir).unwrap();
        assert!(
            CapturePlan::prepare(
                &pack_alias_dir.join("sub").join("escape-receipt.json"),
                env_lookup_from(&make_env(&canonical_pack, &canonical_save, &schedule_path))
            )
            .is_err(),
            "receipt traversing symlink ancestor into pack must be refused"
        );
    }

    // Discriminating positive control: clean disjoint synthetic paths succeed.
    assert!(
        CapturePlan::prepare(
            &receipt_path,
            env_lookup_from(&make_env(&canonical_pack, &canonical_save, &schedule_path))
        )
        .is_ok()
    );
    assert!(!receipt_path.exists());
    assert!(!valid_shot.exists());
    assert_eq!(hash_directory_tree(&synth_pack).unwrap(), pack_hash_before);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn atomic_publication_refuses_replacing_existing_files_and_leaves_no_temp_files() {
    let root = unique_temp("atomic-pub");
    let receipt_dir = root.join("receipts");
    let save_dir = receipt_dir.join("saves");
    make_private_dir(&receipt_dir);
    make_private_dir(&save_dir);

    let canonical_dir = fs::canonicalize(&receipt_dir).unwrap();

    // 1. Direct write_new_file publishes atomically with nlink == 1 and zero leftover temps.
    let fresh_file = canonical_dir.join("fresh.bin");
    write_new_file(&fresh_file, b"atomic-payload").unwrap();
    assert_eq!(fs::read(&fresh_file).unwrap(), b"atomic-payload");
    assert!(list_temp_files(&canonical_dir).is_empty());
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::symlink_metadata(&fresh_file).unwrap();
        assert_eq!(meta.nlink(), 1);
        assert_eq!(meta.mode() & 0o777, 0o600);
    }

    // 2. Direct write_new_file and publish_new (bypassing pre-check to simulate
    //    publication-time collision) refuse replacing an existing regular file or directory
    //    without altering the sentinel or leaving temp files behind.
    let existing_file = canonical_dir.join("sentinel.bin");
    fs::write(&existing_file, b"keep-sentinel").unwrap();
    assert!(write_new_file(&existing_file, b"overwrite").is_err());
    assert_eq!(fs::read(&existing_file).unwrap(), b"keep-sentinel");
    assert!(list_temp_files(&canonical_dir).is_empty());

    assert!(publish_new(&existing_file, b"overwrite").is_err());
    assert_eq!(fs::read(&existing_file).unwrap(), b"keep-sentinel");
    assert!(list_temp_files(&canonical_dir).is_empty());

    let existing_dir = canonical_dir.join("existing-dir");
    make_private_dir(&existing_dir);
    assert!(write_new_file(&existing_dir, b"overwrite").is_err());
    assert!(publish_new(&existing_dir, b"overwrite").is_err());
    assert!(existing_dir.is_dir());
    assert!(list_temp_files(&canonical_dir).is_empty());

    // 3. Unix symlink targets (live & dangling) and symlink ancestors are refused without
    //    modifying targets or leaving temp files.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;

        let outside = root.join("outside");
        make_private_dir(&outside);
        let canonical_outside = fs::canonicalize(&outside).unwrap();

        let outside_target = canonical_outside.join("target.bin");
        fs::write(&outside_target, b"outside-sentinel").unwrap();
        let live_link = canonical_dir.join("live-link.bin");
        symlink(&outside_target, &live_link).unwrap();
        assert!(write_new_file(&live_link, b"clobber").is_err());
        assert!(publish_new(&live_link, b"clobber").is_err());
        assert!(
            fs::symlink_metadata(&live_link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read(&outside_target).unwrap(), b"outside-sentinel");
        assert!(list_temp_files(&canonical_dir).is_empty());

        let dangling_target = canonical_outside.join("never-created.bin");
        let dangling_link = canonical_dir.join("dangling-link.bin");
        symlink(&dangling_target, &dangling_link).unwrap();
        assert!(write_new_file(&dangling_link, b"clobber").is_err());
        assert!(publish_new(&dangling_link, b"clobber").is_err());
        assert!(
            fs::symlink_metadata(&dangling_link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert!(!dangling_target.exists());
        assert!(list_temp_files(&canonical_dir).is_empty());

        let link_outer = root.join("link-outer");
        symlink(&canonical_dir, &link_outer).unwrap();
        assert!(write_new_file(&link_outer.join("via-link.bin"), b"escape").is_err());
        assert!(!canonical_dir.join("via-link.bin").exists());
        assert!(list_temp_files(&canonical_dir).is_empty());
    }

    // 4. Atomic publish_receipt and post-prepare collisions during run_plan_loop refuse
    //    replacing pre-existing state, shot, or receipt sentinels and leave no temp files.
    let shot_path = canonical_dir.join("pair-t1.png");
    let state_path = canonical_dir.join("pair-t1.json");
    let receipt_path = canonical_dir.join("pair-receipt.json");
    let schedule_path = canonical_dir.join("schedule.json");
    fs::write(
        &schedule_path,
        serde_json::to_vec_pretty(&json!([{
            "tick": 1,
            "shot": shot_path.to_str().unwrap(),
            "state": state_path.to_str().unwrap(),
        }]))
        .unwrap(),
    )
    .unwrap();

    let mut env = BTreeMap::new();
    env.insert(
        "PSIV_RUNTIME_PACK".into(),
        default_sandbox_pack().into_os_string(),
    );
    env.insert("PSIV_SAVE_DIR".into(), save_dir.into_os_string());
    env.insert(
        "PSIV_DEBUG_SHOT_SCHEDULE".into(),
        schedule_path.into_os_string(),
    );
    let plan = CapturePlan::prepare(&receipt_path, env_lookup_from(&env)).unwrap();

    // 4a. Post-prepare collision on state output.
    fs::write(&state_path, b"keep-state-sentinel").unwrap();
    let mut stepper = HarnessStepper::new(plan.selectors.clone(), plan.schedule.clone());
    let mut app = build_non_gpu_capture_app(&plan, &stepper);
    assert!(
        run_plan_loop(
            &plan,
            &mut stepper,
            &mut app,
            lavapipe_receipt(),
            non_gpu_live_plane_rgb24,
            true,
        )
        .is_err()
    );
    assert_eq!(fs::read(&state_path).unwrap(), b"keep-state-sentinel");
    assert!(!shot_path.exists());
    assert!(!receipt_path.exists());
    assert!(list_temp_files(&canonical_dir).is_empty());
    fs::remove_file(&state_path).unwrap();

    // 4b. Post-prepare collision on shot output.
    fs::write(&shot_path, b"keep-shot-sentinel").unwrap();
    let mut stepper2 = HarnessStepper::new(plan.selectors.clone(), plan.schedule.clone());
    let mut app2 = build_non_gpu_capture_app(&plan, &stepper2);
    assert!(
        run_plan_loop(
            &plan,
            &mut stepper2,
            &mut app2,
            lavapipe_receipt(),
            non_gpu_live_plane_rgb24,
            true,
        )
        .is_err()
    );
    assert_eq!(fs::read(&shot_path).unwrap(), b"keep-shot-sentinel");
    assert!(!receipt_path.exists());
    assert!(list_temp_files(&canonical_dir).is_empty());
    fs::remove_file(&shot_path).unwrap();
    if state_path.exists() {
        fs::remove_file(&state_path).unwrap();
    }

    // 4c. Post-prepare collision on receipt output via publish_receipt and run_plan_loop.
    let sample_receipt = CaptureReceipt {
        backend: CAPTURE_BACKEND.to_owned(),
        path: CAPTURE_PATH.to_owned(),
        adapter: lavapipe_receipt(),
        source_save: None,
        captures: Vec::new(),
        readbacks: 0,
    };
    fs::write(&receipt_path, b"keep-receipt-sentinel").unwrap();
    assert!(publish_receipt(&plan, &sample_receipt).is_err());
    assert_eq!(fs::read(&receipt_path).unwrap(), b"keep-receipt-sentinel");
    assert!(list_temp_files(&canonical_dir).is_empty());

    let mut stepper3 = HarnessStepper::new(plan.selectors.clone(), plan.schedule.clone());
    let mut app3 = build_non_gpu_capture_app(&plan, &stepper3);
    assert!(
        run_plan_loop(
            &plan,
            &mut stepper3,
            &mut app3,
            lavapipe_receipt(),
            non_gpu_live_plane_rgb24,
            true,
        )
        .is_err()
    );
    assert_eq!(fs::read(&receipt_path).unwrap(), b"keep-receipt-sentinel");
    assert!(list_temp_files(&canonical_dir).is_empty());

    // Discriminating positive control: clearing the receipt sentinel lets publish_receipt succeed.
    fs::remove_file(&receipt_path).unwrap();
    publish_receipt(&plan, &sample_receipt).unwrap();
    let parsed: CaptureReceipt = serde_json::from_slice(&fs::read(&receipt_path).unwrap()).unwrap();
    assert_eq!(parsed, sample_receipt);
    assert!(list_temp_files(&canonical_dir).is_empty());
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        assert_eq!(fs::symlink_metadata(&receipt_path).unwrap().nlink(), 1);
    }

    fs::remove_dir_all(&root).unwrap();
}

#[test]
#[cfg(unix)]
fn nested_pack_alias_cannot_expose_an_output_directory() {
    use crate::isolation::IsolatedRoot;
    use std::os::unix::fs::symlink;

    let root = unique_temp("mounted-alias");
    let pack = root.join("pack");
    let out = root.join("out");
    let saves = out.join("saves");
    make_private_dir(&pack);
    make_private_dir(&saves);
    let out = fs::canonicalize(out).unwrap();
    let saves = fs::canonicalize(saves).unwrap();
    let schedule = out.join("schedule.json");
    let receipt = out.join("receipt.json");
    let shot = out.join("frame.png");
    fs::write(&schedule, json!([{"tick":1,"shot":shot}]).to_string()).unwrap();
    let env = BTreeMap::from([
        ("PSIV_RUNTIME_PACK".into(), pack.as_os_str().to_owned()),
        ("PSIV_SAVE_DIR".into(), saves.as_os_str().to_owned()),
        ("PSIV_DEBUG_SHOT_SCHEDULE".into(), schedule.into_os_string()),
    ]);
    let plan = CapturePlan::prepare(&receipt, env_lookup_from(&env)).unwrap();
    let result = CaptureReceipt {
        backend: CAPTURE_BACKEND.to_owned(),
        path: CAPTURE_PATH.to_owned(),
        adapter: lavapipe_receipt(),
        source_save: None,
        captures: Vec::new(),
        readbacks: 0,
    };
    fs::write(pack.join("changed"), b"different contents").unwrap();
    let error = publish_receipt(&plan, &result).unwrap_err();
    assert!(error.contains("modified"), "{error}");
    assert!(!receipt.exists());
    fs::remove_file(pack.join("changed")).unwrap();
    symlink(&out, pack.join("extra")).unwrap();
    assert!(CapturePlan::prepare(&receipt, env_lookup_from(&env)).is_err());
    let scratch = out.join("scratch");
    assert!(IsolatedRoot::create(&pack, &scratch).is_err());
    assert!(!scratch.exists() && !receipt.exists() && !shot.exists());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn scheduled_outputs_and_receipts_cannot_use_temporary_names() {
    use crate::isolation::{MountedPack, PathBoundary};
    let root = unique_temp("capture-staging");
    let pack = root.join("pack");
    let out = root.join("out");
    make_private_dir(&pack);
    make_private_dir(&out);
    let out = fs::canonicalize(out).unwrap();
    let mounted = MountedPack::open(&pack, "pack").unwrap();
    let open = |file: &Path| {
        PathBoundary::open_strict_for_fresh_file(
            mounted.clone(),
            file,
            "receipt",
            "directory",
            "pack",
        )
    };
    for prefix in [".psiv-tmp-", STAGING_PREFIX] {
        let disguised = out.join(format!("{prefix}{}-0.tmp", std::process::id()));
        assert!(open(&disguised).is_err());
        let (boundary, _) = open(&out.join("receipt.json")).unwrap();
        assert!(
            boundary
                .validate_fresh_canonical_child(&disguised, "shot")
                .is_err()
        );
        assert!(!disguised.exists());
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn save_receipt_cannot_replace_existing_evidence_or_follow_a_link() {
    use crate::controls::{read_json_receipt, write_json_receipt};

    let root = unique_temp("save-receipt");
    make_private_dir(&root);
    let root = fs::canonicalize(root).unwrap();
    let protected = root.join("original.json");
    write_json_receipt(&protected, &42u32).unwrap();
    #[cfg(unix)]
    {
        let link = root.join("writer_receipt.json");
        std::os::unix::fs::symlink(&protected, &link).unwrap();
        assert!(write_json_receipt(&link, &93u32).is_err());
        assert!(read_json_receipt::<u32>(&link).is_err());
    }
    assert!(write_json_receipt(&protected, &93u32).is_err());
    assert_eq!(read_json_receipt::<u32>(&protected).unwrap(), 42);
    fs::remove_dir_all(root).unwrap();
}
