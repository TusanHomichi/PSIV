//! Exercise the BioPlant ORDER sequence through the existing CONTINUE tape
//! driver. All observations refer to completed gameplay frames, independent
//! of the number of shell ticks spent booting and selecting CONTINUE.

use std::{collections::BTreeMap, fs::File, io::Write, path::Path};

use psiv_data::tape_replay::{ObservationRequest, ReplayReportExpectation, TapeStartKind};
use psiv_runtime::{
    Button, Pad,
    tape::{Tape, TapeStart, fnv1a64},
};
use serde_json::json;

use super::{
    OrderVerdict, compare_regions, validate_source, verdict, verify_oracle_ram, verify_saves,
    verify_states,
};
use crate::{
    PresentationBackend, Result,
    run_root::read_artifact,
    sha256,
    tape::{
        bevy::presentations::Captures,
        evidence::{Directory, presentations::load_godot},
    },
};

struct Probe {
    tape: Tape,
    observations: Vec<ObservationRequest>,
}

impl Probe {
    fn new(source: &[u8]) -> Result<Self> {
        use Button::{Camp, Cancel, Down, Speak};
        validate_source(source)?;
        let mut probe = Self {
            tape: Tape::new(TapeStart::Save {
                hash: fnv1a64(source),
            }),
            observations: Vec::new(),
        };
        // Leave the title fade before opening Camp. The manual ORDER driver
        // released each press for one frame and then waited ten frames in
        // ORDER, eight on the SAVE path. Keep that input cadence here.
        probe.rest(60);
        probe.observe("CONTINUE-BioPlant-order", true);
        let state = [Camp, Down, Down, Down, Down, Speak];
        probe.press(&state, 12);
        probe.press(&[Down, Speak], 12);
        probe.observe("order-open", true);
        let pick = [Down, Down, Down, Speak];
        probe.press(&pick, 12);
        probe.observe("order-picked", true);
        probe.press(&[Cancel], 12);
        probe.observe("order-undone", true);
        probe.press(&[Cancel], 12);
        probe.observe("order-cancelled", false);

        // Choose the fourth row again. Two confirmations leave a single
        // remaining member. The menu itself places that last member.
        probe.press(&[Speak], 12);
        probe.press(&pick, 12);
        probe.press(&[Speak, Speak], 12);
        probe.observe("order-committed", true);
        probe.press(&[Speak, Cancel], 12);
        probe.rest(11);
        probe.observe("BioPlant-Gryz-leading", true);
        probe.press(&state, 10);
        probe.press(&[Down, Down, Speak, Speak], 10);
        probe.observe("Saved", true);
        Ok(probe)
    }

    fn rest(&mut self, frames: usize) {
        self.tape
            .pads
            .extend(std::iter::repeat_n(Pad::NEUTRAL.bits(), frames));
    }

    fn press(&mut self, buttons: &[Button], cadence: usize) {
        for &button in buttons {
            self.tape.pads.push(Pad::new(button).bits());
            self.rest(cadence - 1);
        }
    }

    fn observe(&mut self, label: &str, capture: bool) {
        self.observations.push(ObservationRequest {
            frame: self.tape.pads.len() as u64,
            label: label.to_owned(),
            capture: Some(capture),
        });
    }

    fn expected(&self, source: &[u8]) -> ReplayReportExpectation {
        ReplayReportExpectation {
            start_kind: TapeStartKind::Save,
            frames_declared: self.tape.pads.len() as u64,
            frames_limit: None,
            source_fnv_hex: Some(format!("{:016x}", fnv1a64(source))),
            first_pad: self.tape.pads.first().copied(),
            last_pad: self.tape.pads.last().copied(),
            expect_chapter_snapshot: false,
            require_camp_save_slot: Some(0),
            expect_map: Some(0xA7),
            expect_cell: Some([68, 66]),
            checkpoints: Vec::new(),
            observations: self.observations.clone(),
        }
    }
}

fn write_new(path: &Path, text: &str) -> Result<()> {
    File::create_new(path)
        .and_then(|mut file| file.write_all(text.as_bytes()))
        .map_err(|error| format!("{}: {error}", path.display()))
}

/// Write a save-bound input tape and a hash-pinned observation manifest.
/// Only the tape runner opens the source in a live session.
pub fn prepare(source: &Path, output: &Path) -> Result<()> {
    let source = read_artifact(source, "ORDER source")?;
    let probe = Probe::new(&source)?;
    let tape = probe.tape.render();
    let manifest = json!({"tape_sha256": sha256(tape.as_bytes()), "requests": probe.observations});
    let dir = Directory::create(std::path::absolute(output).map_err(|e| e.to_string())?)?;
    dir.check()?;
    write_new(&dir.path.join("order.tape"), &tape)?;
    dir.check()?;
    write_new(
        &dir.path.join("observations.json"),
        &format!("{manifest:#}\n"),
    )?;
    dir.check()
}

/// Rebuild the input sequence and verify the actual accepted state, pictures
/// and ordinary slot against the same SRAM, work RAM and bounded regions.
pub fn run_replay(
    backend: PresentationBackend,
    source_path: &Path,
    replay: &Path,
    oracle_ram_path: &Path,
    oracle_frames: &Path,
    out: &Path,
) -> Result<OrderVerdict> {
    let source = read_artifact(source_path, "ORDER source")?;
    let probe = Probe::new(&source)?;
    let directory = std::path::absolute(replay).map_err(|e| e.to_string())?;
    let root = Directory::open_existing(directory)?;
    let load = match backend {
        PresentationBackend::Godot => load_godot,
        PresentationBackend::Bevy => Captures::load_saved,
    };
    let mut captures = load(
        &root,
        &source,
        probe.tape.render().as_bytes(),
        &probe.expected(&source),
    )?;
    verify_saves(&source, &captures.slot)?;
    let oracle_ram = read_artifact(oracle_ram_path, "ORDER oracle RAM")?;
    verify_oracle_ram(&oracle_ram)?;
    let rows = &captures.rows;
    let mut states = BTreeMap::new();
    for row in rows {
        states.insert(row.label.as_str(), &row.state);
    }
    verify_states(&states, "leader_sheet", "scene_active")?;
    let menu = compare_regions(oracle_frames, |spec| {
        let image = captures
            .images
            .remove(spec.label)
            .ok_or_else(|| format!("missing {} image", spec.label))?;
        let hash = rows
            .iter()
            .find(|row| row.label == spec.label)
            .and_then(|row| row.capture_file_sha256.clone())
            .ok_or_else(|| format!("missing {} image digest", spec.label))?;
        Ok((image, hash))
    })?;
    let result = verdict(&source, &captures.slot, &oracle_ram, menu);
    root.check()?;
    let text = serde_json::to_string_pretty(&result).map_err(|e| e.to_string())?;
    write_new(out, &format!("{text}\n"))?;
    Ok(result)
}
