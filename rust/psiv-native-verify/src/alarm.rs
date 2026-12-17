//! Check captured BioPlant alarm palette stages against the original component
//! ramps.
//!
//! The reference is the restored native frame (`alarm-in-8.png`), not an
//! emulator image. This checks the fade's pixels and four-frame cadence, not
//! whole-scene retail parity.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use psiv_compare::{Rgb, read_rgb};
use serde::Serialize;
use serde_json::Value;

use crate::{Result, array, require};

/// Original BioPlant alarm green component ramp (8 levels).
pub const GREEN: [u8; 8] = [0, 32, 68, 101, 137, 170, 206, 238];
/// Original BioPlant alarm blue component ramp (8 levels).
pub const BLUE: [u8; 8] = [0, 32, 65, 98, 139, 172, 205, 238];
/// Restored native reference capture inside `observations/`.
pub const REFERENCE_FILE: &str = "alarm-in-8.png";
/// Output report written next to `receipt.json` in Bevy mode and next to
/// `native.json` in Godot mode.
pub const OUTPUT_FILE: &str = "alarm-pixels.json";
/// Expected gameplay frames between consecutive alarm stages.
pub const STAGE_CADENCE_FRAMES: i64 = 4;

/// Fade direction for one BioPlant alarm stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AlarmDirection {
    Out,
    In,
}

impl AlarmDirection {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Out => "out",
            Self::In => "in",
        }
    }
}

/// Pixel and cadence comparison for one alarm stage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AlarmFrameResult {
    pub direction: AlarmDirection,
    pub stage: u8,
    pub pixels_different: u64,
    pub red_pixels_different: u64,
    pub tick_error: i64,
}

/// Complete alarm ramp and cadence verdict written to `alarm-pixels.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AlarmVerdict {
    pub reference: String,
    pub frames: Vec<AlarmFrameResult>,
    pub stage_ticks: BTreeMap<String, i64>,
    pub complete: bool,
}

/// Observation label for a BioPlant alarm stage (`alarm-out-1`..`alarm-in-8`).
pub fn stage_label(direction: AlarmDirection, stage: u8) -> String {
    format!("alarm-{}-{stage}", direction.as_str())
}

/// Nearest component-ramp index, breaking ties toward the lower index (matches
/// `numpy.argmin`).
pub fn nearest_level(value: u8, ramp: &[u8; 8]) -> usize {
    let value = i16::from(value);
    let mut best_index = 0usize;
    let mut best_dist = (value - i16::from(ramp[0])).abs();
    for (index, &entry) in ramp.iter().enumerate().skip(1) {
        let dist = (value - i16::from(entry)).abs();
        if dist < best_dist {
            best_dist = dist;
            best_index = index;
        }
    }
    best_index
}

fn read_tick(value: &Value) -> Result<i64> {
    if let Some(tick) = value.as_i64() {
        return Ok(tick);
    }
    if let Some(tick) = value.as_f64()
        && tick.is_finite()
        && tick.fract() == 0.0
        && (i64::MIN as f64..i64::MAX as f64).contains(&tick)
    {
        return Ok(tick as i64);
    }
    Err("invalid alarm observation frame".into())
}

fn parse_observation_frames(native: &Value) -> Result<BTreeMap<String, i64>> {
    let mut frames = BTreeMap::new();
    for row in array(&native["observations"])? {
        let label = row["label"]
            .as_str()
            .ok_or("missing alarm observation label")?;
        let tick = read_tick(&row["frame"])?;
        require(
            frames.insert(label.to_owned(), tick).is_none(),
            "duplicate alarm observation label",
        )?;
    }
    Ok(frames)
}

fn check_rgb_buffer(rgb: &Rgb, label: &str) -> Result<()> {
    let expected = rgb
        .width
        .checked_mul(rgb.height)
        .and_then(|pixels| pixels.checked_mul(3));
    require(
        expected == Some(rgb.pixels.len()),
        &format!("{label}: malformed RGB pixel buffer"),
    )
}

fn check_reference_has_green_or_blue(reference: &Rgb) -> Result<()> {
    check_rgb_buffer(reference, "alarm-in-8")?;
    require(
        reference
            .pixels
            .as_chunks::<3>()
            .0
            .iter()
            .any(|pixel| pixel[1] != 0 || pixel[2] != 0),
        "restored alarm reference has no green or blue pixels",
    )
}

/// Judge decoded alarm stage captures and frame ticks against the original
/// green/blue ramps and four-frame cadence.
pub fn verify_observations(
    frames: &BTreeMap<String, i64>,
    captures: &BTreeMap<String, Rgb>,
) -> Result<AlarmVerdict> {
    let reference = captures
        .get("alarm-in-8")
        .ok_or("missing alarm-in-8 capture")?;
    check_reference_has_green_or_blue(reference)?;

    let pixel_count = reference.width * reference.height;
    let mut green_levels = Vec::with_capacity(pixel_count);
    let mut blue_levels = Vec::with_capacity(pixel_count);
    for pixel in reference.pixels.as_chunks::<3>().0 {
        green_levels.push(nearest_level(pixel[1], &GREEN));
        blue_levels.push(nearest_level(pixel[2], &BLUE));
    }

    let first_tick = *frames
        .get("alarm-out-1")
        .ok_or("missing alarm-out-1 observation")?;
    let mut frame_results = Vec::with_capacity(16);
    let mut stage_ticks = BTreeMap::new();

    for (phase, direction) in [(0_i64, AlarmDirection::Out), (1_i64, AlarmDirection::In)] {
        for stage in 1_u8..=8 {
            let label = stage_label(direction, stage);
            let actual = captures
                .get(&label)
                .ok_or_else(|| format!("missing {label} capture"))?;
            check_rgb_buffer(actual, &label)?;
            require(
                (actual.width, actual.height) == (reference.width, reference.height)
                    && actual.pixels.len() == reference.pixels.len(),
                &format!("{label}: capture size changed"),
            )?;

            let stage_usize = usize::from(stage);
            let mut pixels_different = 0_u64;
            let mut red_pixels_different = 0_u64;
            for (index, (actual_pixel, ref_pixel)) in actual
                .pixels
                .as_chunks::<3>()
                .0
                .iter()
                .zip(reference.pixels.as_chunks::<3>().0.iter())
                .enumerate()
            {
                let green_index = if phase == 1 {
                    green_levels[index].min(stage_usize)
                } else {
                    green_levels[index].saturating_sub(stage_usize)
                };
                let blue_index = if phase == 1 {
                    blue_levels[index].min(stage_usize)
                } else {
                    blue_levels[index].saturating_sub(stage_usize)
                };
                let expected_r = ref_pixel[0];
                let expected_g = GREEN[green_index];
                let expected_b = BLUE[blue_index];
                if actual_pixel[0] != expected_r
                    || actual_pixel[1] != expected_g
                    || actual_pixel[2] != expected_b
                {
                    pixels_different += 1;
                }
                if actual_pixel[0] != expected_r {
                    red_pixels_different += 1;
                }
            }

            let tick = *frames
                .get(&label)
                .ok_or_else(|| format!("missing {label} observation"))?;
            let expected_tick = first_tick
                .checked_add((phase * 8 + i64::from(stage) - 1) * STAGE_CADENCE_FRAMES)
                .ok_or("alarm observation tick overflow")?;
            let tick_error = tick
                .checked_sub(expected_tick)
                .ok_or("alarm observation tick overflow")?;
            stage_ticks.insert(label, tick);
            frame_results.push(AlarmFrameResult {
                direction,
                stage,
                pixels_different,
                red_pixels_different,
                tick_error,
            });
        }
    }

    let complete = frame_results.iter().all(|row| {
        row.pixels_different == 0 && row.red_pixels_different == 0 && row.tick_error == 0
    });

    Ok(AlarmVerdict {
        reference: REFERENCE_FILE.to_owned(),
        frames: frame_results,
        stage_ticks,
        complete,
    })
}

fn read_png(path: &Path) -> Result<Rgb> {
    let bytes = std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
    read_rgb(&bytes).map_err(|error| format!("{}: {error}", path.display()))
}

/// Read `native.json` and `observations/alarm-*.png` from `directory` and judge
/// them without writing `alarm-pixels.json`.
pub fn verify_directory(directory: &Path) -> Result<AlarmVerdict> {
    let receipt_path = directory.join("native.json");
    let receipt_bytes = std::fs::read(&receipt_path)
        .map_err(|error| format!("{}: {error}", receipt_path.display()))?;
    let native: Value = serde_json::from_slice(&receipt_bytes)
        .map_err(|error| format!("{}: {error}", receipt_path.display()))?;
    require(
        native.get("graphics").is_none(),
        "use --backend bevy with the verified replay root",
    )?;
    let frames = parse_observation_frames(&native)?;

    let observations_dir = directory.join("observations");
    let reference = read_png(&observations_dir.join(REFERENCE_FILE))?;
    // Check the restored reference before decoding the remaining stages so a
    // blank reference fails immediately, matching the standalone contract.
    check_reference_has_green_or_blue(&reference)?;

    let mut captures = BTreeMap::new();
    captures.insert("alarm-in-8".to_owned(), reference);
    for direction in [AlarmDirection::Out, AlarmDirection::In] {
        for stage in 1_u8..=8 {
            let label = stage_label(direction, stage);
            if label == "alarm-in-8" {
                continue;
            }
            let image = read_png(&observations_dir.join(format!("{label}.png")))?;
            captures.insert(label, image);
        }
    }

    verify_observations(&frames, &captures)
}

/// Verify `directory` and write `alarm-pixels.json` alongside `native.json`.
/// Structural, I/O, blank-reference, and size-change errors fail before writing
/// the output file.
pub fn run_directory(directory: &Path) -> Result<(AlarmVerdict, PathBuf)> {
    publish(directory, verify_directory(directory)?)
}

/// Judge a Bevy replay from its verifier-owned output directory.
///
/// # Errors
/// Return an error if replay evidence is missing or malformed, the alarm
/// observations are incomplete, or the verdict cannot be written.
pub fn run_bevy_directory(directory: &Path) -> Result<(AlarmVerdict, PathBuf)> {
    let root = crate::tape::bevy::presentations::open_replay(directory)?;
    let shots = crate::tape::bevy::presentations::Captures::load(&root)?;
    let frames = parse_observation_frames(&shots.native)?;
    let verdict = verify_observations(&frames, &shots.images)?;
    root.check()?;
    publish(&root.path, verdict)
}

fn publish(directory: &Path, verdict: AlarmVerdict) -> Result<(AlarmVerdict, PathBuf)> {
    let body = serde_json::to_string_pretty(&verdict).map_err(|error| error.to_string())?;
    let output = crate::certification::provenance::write_json_in_existing_dir(
        directory,
        OUTPUT_FILE,
        &(body + "\n"),
    )?;
    Ok((verdict, output))
}
