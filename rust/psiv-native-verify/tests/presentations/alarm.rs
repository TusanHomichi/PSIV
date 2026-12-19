use std::collections::BTreeMap;

use psiv_compare::Rgb;
use psiv_native_verify::alarm::{self, AlarmDirection, BLUE, GREEN, stage_label};

fn build_alarm_inputs(
    first_tick: i64,
    tick_shift: Option<(&str, i64)>,
    pixel_override: Option<(&str, [u8; 3])>,
) -> (BTreeMap<String, i64>, BTreeMap<String, Rgb>) {
    let mut frames = BTreeMap::new();
    let mut captures = BTreeMap::new();
    for (phase, direction) in [(0_i64, AlarmDirection::Out), (1_i64, AlarmDirection::In)] {
        for stage in 1_u8..=8 {
            let label = stage_label(direction, stage);
            let mut tick = first_tick + (phase * 8 + i64::from(stage) - 1) * 4;
            if tick_shift.is_some_and(|(target, _)| target == label) {
                tick += tick_shift.unwrap().1;
            }
            frames.insert(label.clone(), tick);
            let level = if phase == 1 {
                usize::from(stage).min(7)
            } else {
                7_usize.saturating_sub(usize::from(stage))
            };
            let pixel = match pixel_override {
                Some((target, override_px)) if target == label => override_px,
                _ => [238_u8, GREEN[level], BLUE[level]],
            };
            captures.insert(
                label,
                Rgb {
                    width: 1,
                    height: 1,
                    pixels: pixel.to_vec(),
                },
            );
        }
    }
    (frames, captures)
}

#[test]
fn component_ramps_and_four_frame_cadence_with_negative_controls() {
    let (frames, captures) = build_alarm_inputs(100, None, None);
    let pass = alarm::verify_observations(&frames, &captures).unwrap();
    assert!(pass.complete);
    assert_eq!(pass.frames.len(), 16);
    assert_eq!(pass.stage_ticks["alarm-out-1"], 100);
    assert_eq!(pass.stage_ticks["alarm-in-8"], 160);

    // Negative control: one frame off the four-frame cadence.
    let (bad_frames, captures) = build_alarm_inputs(100, Some(("alarm-out-2", 1)), None);
    let bad_tick = alarm::verify_observations(&bad_frames, &captures).unwrap();
    assert!(!bad_tick.complete);
    assert_eq!(bad_tick.frames[1].tick_error, 1);

    // Negative control: restored cadence, altered pixel (red + green + blue).
    let (frames, bad_captures) = build_alarm_inputs(100, None, Some(("alarm-out-1", [0, 0, 0])));
    let bad_pixel = alarm::verify_observations(&frames, &bad_captures).unwrap();
    assert!(!bad_pixel.complete);
    assert_eq!(bad_pixel.frames[0].pixels_different, 1);
    assert_eq!(bad_pixel.frames[0].red_pixels_different, 1);
}

#[test]
fn negative_control_blank_captures_cannot_prove_a_palette_ramp() {
    let (frames, mut captures) = build_alarm_inputs(100, None, None);
    for image in captures.values_mut() {
        image.pixels.fill(0);
    }
    let error = alarm::verify_observations(&frames, &captures).unwrap_err();
    assert!(error.contains("no green or blue"), "{error}");
}

#[test]
fn capture_size_change_and_green_only_difference_are_rejected() {
    // Green-only change: pixels_different increments while red_pixels_different stays 0.
    let (frames, mut captures) =
        build_alarm_inputs(100, None, Some(("alarm-out-1", [238, GREEN[5], BLUE[6]])));
    let verdict = alarm::verify_observations(&frames, &captures).unwrap();
    assert!(!verdict.complete);
    assert_eq!(verdict.frames[0].pixels_different, 1);
    assert_eq!(verdict.frames[0].red_pixels_different, 0);

    // Capture dimension change is a hard error.
    captures.insert(
        "alarm-out-3".to_owned(),
        Rgb {
            width: 2,
            height: 1,
            pixels: vec![238, GREEN[4], BLUE[4], 238, GREEN[4], BLUE[4]],
        },
    );
    let error = alarm::verify_observations(&frames, &captures).unwrap_err();
    assert!(error.contains("capture size changed"), "{error}");
}

#[test]
fn nearest_ramp_level_breaks_midpoints_toward_lower_index() {
    // 16 is equidistant from GREEN[0]=0 and GREEN[1]=32, and from BLUE[0]=0 and BLUE[1]=32.
    assert_eq!(alarm::nearest_level(16, &GREEN), 0);
    assert_eq!(alarm::nearest_level(16, &BLUE), 0);
    assert_eq!(alarm::nearest_level(17, &GREEN), 1);

    let mut frames = BTreeMap::new();
    let mut captures = BTreeMap::new();
    for (phase, direction) in [(0_i64, AlarmDirection::Out), (1_i64, AlarmDirection::In)] {
        for stage in 1_u8..=8 {
            let label = stage_label(direction, stage);
            let tick = 200 + (phase * 8 + i64::from(stage) - 1) * 4;
            frames.insert(label.clone(), tick);
            // Pixel 0 sits at midpoint 16 -> level 0 -> always ramps to (238, 0, 0).
            // Pixel 1 sits at level 7 -> ramps through GREEN[level], BLUE[level].
            let level = if phase == 1 {
                usize::from(stage).min(7)
            } else {
                7_usize.saturating_sub(usize::from(stage))
            };
            let pixels = if label == "alarm-in-8" {
                vec![238, 16, 16, 238, GREEN[7], BLUE[7]]
            } else {
                vec![238, 0, 0, 238, GREEN[level], BLUE[level]]
            };
            captures.insert(
                label,
                Rgb {
                    width: 2,
                    height: 1,
                    pixels,
                },
            );
        }
    }
    let verdict = alarm::verify_observations(&frames, &captures).unwrap();
    // On alarm-in-8 itself, actual pixel 0 is (238, 16, 16) while expected quantized pixel 0 is (238, 0, 0).
    assert!(!verdict.complete);
    assert_eq!(verdict.frames[0].pixels_different, 0);
    assert_eq!(verdict.frames[15].pixels_different, 1);
    assert_eq!(verdict.frames[15].red_pixels_different, 0);
}
