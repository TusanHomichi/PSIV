use super::*;

#[test]
fn wait_for_four_transfers_then_freeze_on_the_first_clear() {
    let mut visible = 0;
    for tick in 1..4 {
        assert_eq!(
            match_staff(tick, 0, &mut visible, STAFF_PHASES[0].state),
            Ok(None)
        );
    }
    let mut off_phase = STAFF_PHASES[0].state;
    off_phase.word47 ^= 2;
    assert_eq!(match_staff(4, 0, &mut visible, off_phase), Ok(None));
    for (index, phase) in STAFF_PHASES.iter().enumerate() {
        let tick = 5 + index as u64;
        if !phase.state.visible {
            let other = StaffState {
                word47: 0,
                ..phase.state
            };
            assert!(match_staff(tick, index, &mut visible, other).is_err());
        }
        let actual = match_staff(tick, index, &mut visible, phase.state)
            .unwrap()
            .unwrap();
        assert_eq!(actual, *phase);
        let sample = EndingCapture {
            tick,
            sample: Sample::Staff(actual),
        };
        let row = sample.row([320, 224]);
        assert_eq!(row["label"], phase.label);
        assert_eq!(row["tick"], tick);
        assert_eq!(row["word47"], phase.state.word47);
        assert_eq!(row["visible"], phase.state.visible);
        assert_eq!(row["viewport"], serde_json::json!([320, 224]));
    }
}

#[test]
fn a_white_transition_cannot_stand_in_for_tone_white() {
    for (index, phase) in CREDITS_PHASES.iter().enumerate() {
        let mut wrong = phase.state;
        wrong.bg_y = wrong.bg_y.wrapping_add(1);
        assert_eq!(match_credits(1, index, Some(wrong), || true), Ok(None));
        wrong = phase.state;
        wrong.word30 ^= 2;
        assert_eq!(match_credits(2, index, Some(wrong), || true), Ok(None));
        if phase.label == "tone_white" {
            assert!(match_credits(3, index, Some(phase.state), || false).is_err());
        }
        let actual = match_credits(3, index, Some(phase.state), || phase.label == "tone_white")
            .unwrap()
            .unwrap();
        assert_eq!(actual, *phase);
        let sample = EndingCapture {
            tick: 3,
            sample: Sample::Credits(actual),
        };
        let row = sample.row([320, 224]);
        assert_eq!(row["stage"], phase.state.stage);
        assert_eq!(row["column_scroll"], phase.state.column_scroll);
        assert_eq!(row["word50"], phase.state.word50);
    }
}

#[test]
fn accept_the_last_tick_and_refuse_even_a_matching_one_afterwards() {
    let staff = STAFF_PHASES[0].state;
    let credits = Some(CREDITS_PHASES[0].state);
    assert!(match_staff(45_000, 0, &mut 3, staff).unwrap().is_some());
    assert!(match_staff(45_001, 0, &mut 3, staff).is_err());
    assert!(
        match_credits(62_000, 0, credits, || false)
            .unwrap()
            .is_some()
    );
    assert!(match_credits(62_001, 0, credits, || false).is_err());
}
