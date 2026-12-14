use std::collections::BTreeMap;
use std::path::Path;

use psiv_compare::Rgb;
use psiv_native_verify::alarm::{
    self, AlarmDirection, BLUE, GREEN, OUTPUT_FILE, REFERENCE_FILE, stage_label,
};
use serde_json::{Value, json};

use crate::helpers::{run_cli, solid_rgb_png, write_rgb_png};

fn write_alarm_fixture(root: &Path) -> Vec<Value> {
    let shots = root.join("observations");
    std::fs::create_dir_all(&shots).unwrap();
    let mut rows = Vec::new();
    for (phase, direction) in [(0_i64, AlarmDirection::Out), (1_i64, AlarmDirection::In)] {
        for stage in 1_u8..=8 {
            let label = stage_label(direction, stage);
            let level = if phase == 1 {
                usize::from(stage).min(7)
            } else {
                7_usize.saturating_sub(usize::from(stage))
            };
            let pixel = [238_u8, GREEN[level], BLUE[level]];
            write_rgb_png(&shots.join(format!("{label}.png")), 1, 1, &pixel);
            rows.push(json!({
                "label": label,
                "frame": 100 + (phase * 8 + i64::from(stage) - 1) * 4,
                "state": {},
            }));
        }
    }
    std::fs::write(
        root.join("native.json"),
        serde_json::to_string(&json!({"observations": rows})).unwrap(),
    )
    .unwrap();
    rows
}

#[test]
fn component_ramps_and_four_frame_cadence_with_negative_controls() {
    let root = psiv_testkit::scratch_dir("alarm-cadence");
    let mut rows = write_alarm_fixture(&root);

    let pass = run_cli(&["alarm", root.to_str().unwrap()]);
    assert_eq!(pass.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&pass.stdout);
    let output_path = root.join(OUTPUT_FILE);
    assert!(
        stdout.contains(&format!(
            "Alarm pixels and cadence: PASS ({})",
            output_path.display()
        )),
        "{stdout}"
    );
    let report: Value = serde_json::from_slice(&std::fs::read(&output_path).unwrap()).unwrap();
    assert_eq!(report["reference"], REFERENCE_FILE);
    assert_eq!(report["complete"], true);
    assert_eq!(report["frames"].as_array().unwrap().len(), 16);
    assert_eq!(report["stage_ticks"]["alarm-out-1"], 100);
    assert_eq!(report["stage_ticks"]["alarm-in-8"], 160);

    // Negative control: one frame off the four-frame cadence.
    rows[1]["frame"] = json!(rows[1]["frame"].as_i64().unwrap() + 1);
    std::fs::write(
        root.join("native.json"),
        serde_json::to_string(&json!({"observations": rows})).unwrap(),
    )
    .unwrap();
    let bad_tick = run_cli(&["alarm", root.to_str().unwrap()]);
    assert_eq!(bad_tick.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&bad_tick.stdout).contains("Alarm pixels and cadence: FAIL"),
        "{}",
        String::from_utf8_lossy(&bad_tick.stdout)
    );
    let tick_report: Value = serde_json::from_slice(&std::fs::read(&output_path).unwrap()).unwrap();
    assert_eq!(tick_report["complete"], false);
    assert_eq!(tick_report["frames"][1]["tick_error"], 1);

    // Negative control: restored cadence, altered pixel (red + green + blue).
    rows[1]["frame"] = json!(rows[1]["frame"].as_i64().unwrap() - 1);
    std::fs::write(
        root.join("native.json"),
        serde_json::to_string(&json!({"observations": rows})).unwrap(),
    )
    .unwrap();
    write_rgb_png(&root.join("observations/alarm-out-1.png"), 1, 1, &[0, 0, 0]);
    let bad_pixel = run_cli(&["alarm", root.to_str().unwrap()]);
    assert_eq!(bad_pixel.status.code(), Some(1));
    let pixel_report: Value =
        serde_json::from_slice(&std::fs::read(&output_path).unwrap()).unwrap();
    assert_eq!(pixel_report["complete"], false);
    assert_eq!(pixel_report["frames"][0]["pixels_different"], 1);
    assert_eq!(pixel_report["frames"][0]["red_pixels_different"], 1);
}

#[test]
fn negative_control_blank_captures_cannot_prove_a_palette_ramp() {
    let root = psiv_testkit::scratch_dir("alarm-blank");
    write_alarm_fixture(&root);
    let blank = solid_rgb_png(1, 1, [0, 0, 0]);
    for direction in [AlarmDirection::Out, AlarmDirection::In] {
        for stage in 1_u8..=8 {
            let label = stage_label(direction, stage);
            std::fs::write(
                root.join("observations").join(format!("{label}.png")),
                &blank,
            )
            .unwrap();
        }
    }
    let error = alarm::verify_directory(&root).unwrap_err();
    assert!(error.contains("no green or blue"), "{error}");

    let output = run_cli(&["alarm", root.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("no green or blue"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!root.join(OUTPUT_FILE).exists());
}

#[test]
fn capture_size_change_and_green_only_difference_are_rejected() {
    let root = psiv_testkit::scratch_dir("alarm-size");
    write_alarm_fixture(&root);

    // Green-only change: pixels_different increments while red_pixels_different stays 0.
    write_rgb_png(
        &root.join("observations/alarm-out-1.png"),
        1,
        1,
        &[238, GREEN[5], BLUE[6]],
    );
    let verdict = alarm::verify_directory(&root).unwrap();
    assert!(!verdict.complete);
    assert_eq!(verdict.frames[0].pixels_different, 1);
    assert_eq!(verdict.frames[0].red_pixels_different, 0);

    // Capture dimension change is a hard error and writes no output report.
    write_rgb_png(
        &root.join("observations/alarm-out-3.png"),
        2,
        1,
        &[238, GREEN[4], BLUE[4], 238, GREEN[4], BLUE[4]],
    );
    let error = alarm::run_directory(&root).unwrap_err();
    assert!(error.contains("capture size changed"), "{error}");
    assert!(!root.join(OUTPUT_FILE).exists());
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
