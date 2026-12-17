mod battle;

use super::*;
use psiv_core::RetailSlot;
use psiv_data::GameData;
use psiv_frame::harness::BootSource;
use psiv_runtime::{SaveStore, Session};

use crate::capture::{runner::publish_receipt, seed::SOURCE_ENV};

type Env = BTreeMap<String, OsString>;

// Produce a real sandbox save in the requested slot. Slot checksums in
// the header are indexed by slot, so a renamed slot 1 is not a slot 2.
fn write_save(dir: &Path, visible: usize, money: u32) -> PathBuf {
    let data = GameData::load(&default_sandbox_pack()).unwrap();
    let field = Session::start(data.clone()).field().unwrap();
    let bytes = field.snapshot_sram_bytes().unwrap();
    let mut save = RetailSlot::from_bytes(&bytes, 0).unwrap().decode().unwrap();
    save.snapshot.money = money;
    save.snapshot.message_speed = 3;
    let writer = Session::start(data)
        .with_saves(SaveStore::new(dir))
        .from_save(save)
        .unwrap();
    writer.save_slot(visible - 1).unwrap()
}

struct Fixture {
    root: PathBuf,
    receipt: PathBuf,
    output: PathBuf,
    saves: PathBuf,
    source: PathBuf,
    env: Env,
    source_hash: String,
    pack_hash: String,
    schedule: Vec<u8>,
}

impl Fixture {
    fn new(visible: usize) -> Self {
        let temp = unique_temp("capture-save");
        make_private_dir(&temp);
        let root = fs::canonicalize(temp).unwrap();
        let input = root.join("source");
        make_private_dir(&input);
        let source = write_save(&input, visible, 9876);
        let output = root.join("capture");
        let saves = output.join("saves");
        make_private_dir(&saves);
        let schedule = serde_json::to_vec(&json!([{
            "tick":1, "shot":output.join("frame.png"), "state":output.join("state.json"),
        }]))
        .unwrap();
        let request = output.join("schedule.json");
        fs::write(&request, &schedule).unwrap();
        let pack = default_sandbox_pack();
        let env = Env::from([
            ("PSIV_RUNTIME_PACK".into(), pack.clone().into_os_string()),
            ("PSIV_SAVE_DIR".into(), saves.clone().into_os_string()),
            ("PSIV_DEBUG_SHOT_SCHEDULE".into(), request.into_os_string()),
            ("PSIV_LOAD_SLOT".into(), visible.to_string().into()),
            (SOURCE_ENV.into(), source.clone().into_os_string()),
        ]);
        Self {
            root,
            receipt: output.join("receipt.json"),
            output,
            saves,
            source,
            env,
            source_hash: hash_directory_tree(&input).unwrap(),
            pack_hash: hash_directory_tree(&pack).unwrap(),
            schedule,
        }
    }

    fn assert_inputs(&self) {
        assert_eq!(
            hash_directory_tree(&self.root.join("source")).unwrap(),
            self.source_hash
        );
        assert_eq!(
            hash_directory_tree(&default_sandbox_pack()).unwrap(),
            self.pack_hash
        );
    }
    fn assert_empty(&self) {
        assert!(!self.receipt.exists());
        assert!(!self.output.join("frame.png").exists());
        assert!(!self.output.join("state.json").exists());
        assert_eq!(
            fs::read(self.output.join("schedule.json")).unwrap(),
            self.schedule
        );
        assert_eq!(fs::read_dir(&self.saves).unwrap().count(), 0);
    }
    fn refuse(&self, key: &str, value: impl Into<OsString>) {
        let mut env = self.env.clone();
        let value = value.into();
        env.insert(key.into(), value.clone());
        let error = CapturePlan::prepare(&self.receipt, env_lookup_from(&env)).unwrap_err();
        assert!(!error.trim().is_empty(), "{key}={value:?}");
        self.assert_empty();
    }
    fn plan(&self) -> (CapturePlan, HarnessStepper) {
        let plan = CapturePlan::prepare(&self.receipt, env_lookup_from(&self.env)).unwrap();
        self.assert_empty();
        let stepper = HarnessStepper::new(plan.selectors.clone(), plan.schedule.clone());
        (plan, stepper)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).unwrap();
    }
}

#[test]
fn source_save_requires_one_matching_slot_and_no_boot_fixture() {
    let f = Fixture::new(2);
    for key in ["PSIV_LOAD_SLOT", SOURCE_ENV] {
        let mut env = f.env.clone();
        env.remove(key);
        let error = CapturePlan::prepare(&f.receipt, env_lookup_from(&env)).unwrap_err();
        assert!(error.contains("PSIV_LOAD_SLOT") && error.contains(SOURCE_ENV));
        f.assert_empty();
        f.refuse(key, "");
    }
    for value in ["0", "4", "abc", "1", "3"] {
        f.refuse("PSIV_LOAD_SLOT", value);
    }
    for key in ["PSIV_DEBUG_CAMP", "PSIV_DEBUG_ENCOUNTER_ENTRY"] {
        f.refuse(key, "1");
    }
    let (plan, _) = f.plan();
    assert!(
        plan.seed
            .as_ref()
            .unwrap()
            .verify_boot(BootSource::SceneFixture(0x8007))
            .is_err()
    );
    f.assert_inputs();
}

#[test]
fn source_save_path_violations_are_refused_without_side_effects() {
    let f = Fixture::new(2);
    let bytes = fs::read(&f.source).unwrap();
    let missing = f.root.join("missing");
    let plain = f.root.join("plain.sram");
    let inside = f.output.join("inside.sram");
    let sub = f.root.join("sub");
    make_private_dir(&sub);
    for path in [&plain, &inside] {
        fs::write(path, &bytes).unwrap();
    }
    let damaged = f.root.join("bad.sram");
    let mut corrupt = bytes.clone();
    *corrupt.last_mut().unwrap() ^= 1;
    fs::write(&damaged, corrupt).unwrap();
    for path in [
        missing.clone(),
        sub,
        inside.clone(),
        damaged,
        f.output.join("schedule.json"),
        fs::canonicalize(default_sandbox_pack())
            .unwrap()
            .join("manifest.json"),
    ] {
        f.refuse(SOURCE_ENV, path);
    }
    for short in ["./plain.sram", "/plain.sram", "sub/../plain.sram"] {
        f.refuse(SOURCE_ENV, format!("{}/{short}", f.root.display()));
    }
    assert!(!missing.exists());
    assert_eq!(fs::read(&plain).unwrap(), bytes);
    assert_eq!(fs::read(&inside).unwrap(), bytes);
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let link = f.root.join("link");
        symlink(&f.source, &link).unwrap();
        f.refuse(SOURCE_ENV, &link);
        assert!(link.is_symlink());
        let parent = f.root.join("linked-parent");
        symlink(f.source.parent().unwrap(), &parent).unwrap();
        f.refuse(SOURCE_ENV, parent.join(f.source.file_name().unwrap()));
    }
    let overlap = f.saves.join("slot_2.sram");
    fs::write(&overlap, &bytes).unwrap();
    let mut env = f.env.clone();
    env.insert(SOURCE_ENV.into(), overlap.clone().into_os_string());
    assert!(CapturePlan::prepare(&f.receipt, env_lookup_from(&env)).is_err());
    assert_eq!(fs::read(&overlap).unwrap(), bytes);
    fs::remove_file(overlap).unwrap();
    f.assert_empty();
    f.assert_inputs();
}

#[test]
fn valid_source_save_requires_private_empty_destination_on_preflight() {
    let f = Fixture::new(2);
    let missing = f.output.join("missing");
    f.refuse("PSIV_SAVE_DIR", &missing);
    assert!(!missing.exists());
    let full = f.output.join("nonempty");
    make_private_dir(&full);
    let sentinel = full.join("slot_2.sram");
    fs::write(&sentinel, b"keep").unwrap();
    f.refuse("PSIV_SAVE_DIR", full);
    assert_eq!(fs::read(sentinel).unwrap(), b"keep");
    let external = f.root.join("external");
    make_private_dir(&external);
    f.refuse("PSIV_SAVE_DIR", &external);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let public = f.output.join("public");
        make_private_dir(&public);
        fs::set_permissions(&public, fs::Permissions::from_mode(0o755)).unwrap();
        f.refuse("PSIV_SAVE_DIR", public);
        let link = f.output.join("link");
        symlink(&external, &link).unwrap();
        f.refuse("PSIV_SAVE_DIR", &link);
        assert!(link.is_symlink());
    }
    assert_eq!(fs::read_dir(external).unwrap().count(), 0);
    f.assert_inputs();
}

#[test]
fn changed_source_or_replaced_directory_is_refused_before_staging() {
    for case in [
        "bytes",
        "same bytes, different file",
        "removed",
        "directory",
        #[cfg(unix)]
        "symlink",
    ] {
        let f = Fixture::new(3);
        let (plan, stepper) = f.plan();
        let other = write_save(&f.root, 3, 1111);
        match case {
            "bytes" => {
                fs::copy(other, &f.source).unwrap();
            }
            "same bytes, different file" => {
                let old = f.root.join("former.sram");
                fs::rename(&f.source, &old).unwrap();
                fs::copy(old, &f.source).unwrap();
                f.assert_inputs();
            }
            "removed" => fs::remove_file(&f.source).unwrap(),
            #[cfg(unix)]
            "symlink" => {
                fs::remove_file(&f.source).unwrap();
                std::os::unix::fs::symlink(other, &f.source).unwrap();
            }
            "directory" => {
                fs::rename(&f.saves, f.output.join("former")).unwrap();
                make_private_dir(&f.saves);
            }
            _ => unreachable!(),
        }
        let error =
            boot_capture_resource(&plan.pack_dir, &plan.save_dir, &stepper, plan.seed.as_ref())
                .err()
                .expect("stale plan must not stage a slot");
        assert!(!error.trim().is_empty());
        f.assert_empty();
        assert_eq!(
            hash_directory_tree(&default_sandbox_pack()).unwrap(),
            f.pack_hash
        );
    }
}

#[test]
fn ending_capture_refuses_a_save_before_staging() {
    use crate::capture::ending::EndingPlan;
    use psiv_frame::harness::{ENDING_EVENT, EndingProbe};

    let mut f = Fixture::new(1);
    f.env.remove("PSIV_DEBUG_SHOT_SCHEDULE");
    f.env.insert(
        "PSIV_DEBUG_EVENT".into(),
        format!("{ENDING_EVENT:#06x}").into(),
    );
    for probe in [EndingProbe::staff(), EndingProbe::credits()] {
        let error = EndingPlan::prepare(&f.receipt, &probe, env_lookup_from(&f.env))
            .err()
            .expect("ending must start in a fresh session");
        assert!(
            error.contains("source save conflicts with ending capture"),
            "{error}"
        );
        f.assert_empty();
        f.assert_inputs();
    }
}

#[test]
fn meeting_capture_refuses_a_save_before_staging() {
    use crate::capture::meeting::MeetingPlan;
    use psiv_frame::harness::MEETING_RIKA_EVENT;

    let mut f = Fixture::new(1);
    f.env.remove("PSIV_DEBUG_SHOT_SCHEDULE");
    f.env.insert(
        "PSIV_DEBUG_EVENT".into(),
        format!("{MEETING_RIKA_EVENT:#06x}").into(),
    );
    for flag in ["PSIV_DEBUG_AUTOCLOSE_SCENE", "PSIV_DEBUG_RETAIL_PACE"] {
        f.env.insert(flag.into(), "1".into());
    }
    let error = MeetingPlan::prepare(&f.receipt, env_lookup_from(&f.env))
        .err()
        .expect("meeting must start in a fresh session");
    assert!(
        error.contains("source save conflicts with meeting capture"),
        "{error}"
    );
    f.assert_empty();
    f.assert_inputs();
}

#[test]
fn every_visible_slot_boots_the_verified_copy_and_binds_the_receipt() {
    for visible in 1..=3 {
        let f = Fixture::new(visible);
        let (plan, mut stepper) = f.plan();
        f.assert_inputs();
        let mut app = build_non_gpu_capture_app(&plan, &stepper);
        let session = app.world().resource::<PsivSessionResource>().session();
        assert!(session.title().is_none());
        assert_eq!(session.runtime().game().money(), 9876);
        assert_eq!(session.runtime().game().message_speed(), 3);
        assert_eq!(session.runtime().map_id().0, 0x10);
        let slots: [bool; 3] = std::array::from_fn(|slot| slot + 1 == visible);
        assert_eq!(session.save_slots(), slots);
        let bytes = fs::read(&f.source).unwrap();
        let copy = f.saves.join(format!("slot_{visible}.sram"));
        assert_eq!(fs::read_dir(&f.saves).unwrap().count(), 1);
        assert!(!copy.is_symlink());
        assert_eq!(fs::read(copy).unwrap(), bytes);
        assert!(
            !f.receipt.exists()
                && !f.output.join("frame.png").exists()
                && !f.output.join("state.json").exists()
        );
        let receipt = run_plan_loop(
            &plan,
            &mut stepper,
            &mut app,
            lavapipe_receipt(),
            non_gpu_live_plane_rgb24,
            true,
        )
        .unwrap();
        let recorded: CaptureReceipt =
            serde_json::from_slice(&fs::read(&f.receipt).unwrap()).unwrap();
        assert_eq!(recorded, receipt);
        let input = recorded.source_save.unwrap();
        assert_eq!(input.slot, visible);
        assert_eq!(input.sha256, sha256_hex(&bytes));
        f.assert_inputs();
    }
}

#[test]
fn edits_after_boot_prevent_receipt_publication() {
    for source in [false, true] {
        let f = Fixture::new(1);
        let (plan, mut stepper) = f.plan();
        let mut app = build_non_gpu_capture_app(&plan, &stepper);
        let receipt = run_plan_loop(
            &plan,
            &mut stepper,
            &mut app,
            lavapipe_receipt(),
            non_gpu_live_plane_rgb24,
            false,
        )
        .unwrap();
        let path = if source {
            f.source.clone()
        } else {
            f.saves.join("slot_1.sram")
        };
        fs::write(&path, b"changed").unwrap();
        assert!(publish_receipt(&plan, &receipt).is_err());
        assert_eq!(fs::read(path).unwrap(), b"changed");
        assert!(!f.receipt.exists());
    }
}

#[test]
fn house_input_checks_every_capture_before_staging_the_source() {
    let mut f = Fixture::new(1);
    for (name, value) in [
        ("PSIV_DEBUG_HOUSE_ANSWER", "yes"),
        ("PSIV_DEBUG_EVENT", "3B"),
        ("PSIV_DEBUG_RETAIL_PACE", "1"),
        ("PSIV_DEBUG_AUTOCLOSE_SCENE", "1"),
    ] {
        f.env.insert(name.into(), value.into());
    }
    let err = CapturePlan::prepare(&f.receipt, env_lookup_from(&f.env)).unwrap_err();
    assert!(err.contains("400, 480 and 620"), "{err}");
    f.assert_empty();

    f.schedule = serde_json::to_vec(&[400, 480, 620].map(|tick| {
        json!({
            "tick":tick,"shot":f.output.join(format!("{tick}.png")),
            "state":f.output.join(format!("{tick}.json")),
        })
    }))
    .unwrap();
    fs::write(f.output.join("schedule.json"), &f.schedule).unwrap();
    for answer in ["yes", "no", "cancel"] {
        f.env
            .insert("PSIV_DEBUG_HOUSE_ANSWER".into(), answer.into());
        let (plan, _) = f.plan();
        assert_eq!(plan.entries.len(), 3);
        assert!(plan.seed.is_some());
    }
    f.refuse("PSIV_DEBUG_RETAIL_PACE", "0");
    f.refuse("PSIV_DEBUG_HOUSE_ANSWER", "later");
    f.refuse("PSIV_DEBUG_OPENING_INPUT", "up");
    let mut no_save = f.env.clone();
    no_save.remove(SOURCE_ENV);
    assert!(CapturePlan::prepare(&f.receipt, env_lookup_from(&no_save)).is_err());
    f.assert_empty();
    f.assert_inputs();
    assert_eq!(fs::read_dir(&f.output).unwrap().count(), 2);
}
