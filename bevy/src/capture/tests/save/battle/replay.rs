use super::*;
use psiv_runtime::Button;

impl BattleFixture {
    pub(super) fn plan(&self) -> CapturePlan {
        CapturePlan::prepare_battle(
            &self.base.receipt,
            &self.tape,
            env_lookup_from(&self.base.env),
        )
        .unwrap()
    }

    fn state(&self, tick: u64) -> Value {
        let path = self.base.output.join(format!("{tick}.json"));
        serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
    }

    pub(super) fn run(
        &self,
        plan: &CapturePlan,
        read: impl FnMut(&mut App) -> Result<Vec<u8>, String>,
    ) -> Result<CaptureReceipt, String> {
        self.assert_untouched();
        let mut stepper = HarnessStepper::new(plan.selectors.clone(), plan.schedule.clone());
        let mut app = build_non_gpu_capture_app(plan, &stepper);
        run_plan_loop(plan, &mut stepper, &mut app, lavapipe_receipt(), read, true)
    }
}

#[test]
fn scheduled_pulses_reach_the_live_command_menu_after_the_named_pre_step_boundary() {
    let mut f = BattleFixture::new(1);
    let ticks = [31_u64, 100, 101, 129, 130, 131, 132];
    let entries: Vec<_> = ticks
        .iter()
        .map(|tick| {
            json!({
                "tick": tick,
                "shot": f.base.output.join(format!("{tick}.png")),
                "state": f.base.output.join(format!("{tick}.json")),
            })
        })
        .collect();
    f.set_schedule(json!(entries));
    let mut pads = vec![0; 131];
    pads[99] = Button::Speak.bit();
    pads[129] = Button::Right.bit();
    f.set_tape(
        TapeStart::Save {
            hash: source_hash(&f.base),
        },
        pads.clone(),
    );

    let plan = f.plan();
    let result = f.run(&plan, non_gpu_live_plane_rgb24).unwrap();
    let wire = fs::read(&f.base.receipt).unwrap();
    let record: Value = serde_json::from_slice(&wire).unwrap();
    assert!(serde_json::from_slice::<CaptureReceipt>(&wire).is_err());
    assert_eq!(record["formation"], 0);
    assert_eq!(record["frames"], 131);
    assert_eq!(record["tape_sha256"], sha256_hex(&f.tape_bytes));
    assert_eq!(record["pack_sha256"], f.base.pack_hash);
    assert_eq!(record["capture"], json!(result));
    assert_eq!(result.source_save.unwrap().slot, 1);
    assert_eq!(result.readbacks, ticks.len() as u64);
    for (tick, shot) in ticks.into_iter().zip(&result.captures) {
        let report = f.state(tick);
        assert_eq!(shot.tick, tick);
        assert_eq!(report["tick"], tick);
        assert_eq!(report["completed"], tick - 1);
        assert_eq!(report["pad"], pads[tick as usize - 2]);
        assert!(report["state"]["battle"].is_array());
        assert!(report["battle"]["enemies"].is_array());
        assert!(f.base.output.join(format!("{tick}.png")).is_file());
    }
    assert_eq!(f.state(31)["battle"]["ready"], false);
    assert_eq!(f.state(100)["battle"]["ready"], true);
    assert!(f.state(100)["battle"]["menu"].is_null());
    for (tick, cursor) in [(129, 0), (130, 0), (131, 1), (132, 1)] {
        let state = f.state(tick);
        let menu = &state["battle"]["menu"];
        assert_eq!(menu["page"], "Actions");
        assert_eq!(menu["cursor"], cursor, "tick {tick}");
    }
    assert_eq!(fs::read(&f.tape).unwrap(), f.tape_bytes);
    f.base.assert_inputs();
}

#[test]
fn replacing_a_recording_after_preparation_is_rejected_before_save_staging() {
    let f = BattleFixture::new(1);
    let plan = f.plan();
    fs::rename(&f.tape, f.tape.with_extension("original")).unwrap();
    fs::write(&f.tape, &f.tape_bytes).unwrap();
    let error = crate::capture::runner::execute_gpu_capture(&plan).unwrap_err();
    assert!(error.contains("changed identity"), "{error}");
    f.assert_untouched();
}

#[test]
fn changing_tape_bytes_during_readback_prevents_publication() {
    let f = BattleFixture::new(1);
    let plan = f.plan();
    let error = f
        .run(&plan, |app| {
            let rgb = non_gpu_live_plane_rgb24(app)?;
            fs::write(&f.tape, b"different contents").unwrap();
            Ok(rgb)
        })
        .unwrap_err();
    assert!(error.contains("changed during capture"), "{error}");
    assert!(!f.base.receipt.exists());
    assert!(f.base.output.join("frame.png").is_file());
    f.base.assert_inputs();
}
