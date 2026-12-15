//! Reopen the artifacts of a completed Godot replay. Validate every state
//! and picture against a replay expectation built from the requested inputs.

use psiv_compare::{Rgb, normalize_godot};
use psiv_data::tape_replay::{ObservationOutcome, ReplayReportExpectation, TapeReplayReport};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};

use super::{Directory, TapeReceipt};
use crate::{Result, number, position, require, run_root::read_artifact, sha256};

pub(crate) fn json<T: DeserializeOwned>(bytes: &[u8], name: &str) -> Result<T> {
    let source = std::str::from_utf8(bytes).map_err(|e| format!("{name}: {e}"))?;
    if !source.trim_start().starts_with('{') {
        return Err(format!("{name}: expected an object"));
    }
    kit_diag::from_str(source).map_err(|e| format!("{name}: {}", e.message))
}

/// Rows and original game-size images verified against one save-backed replay.
pub(crate) struct SavedReplay {
    pub(crate) rows: Vec<ObservationOutcome>,
    pub(crate) images: BTreeMap<String, Rgb>,
    pub(crate) slot: Vec<u8>,
}

/// Godot round-trips the state through its JSON parser and records whole
/// numbers as floats. Convert the address fields only after requiring exact
/// integer values. Reject two names addressing the same state field.
fn normalize_position(value: &mut Value) -> Result<()> {
    let (map, cell) = position(value).ok_or("invalid Godot replay position")?;
    value["map"] = json!(map);
    value["cell"] = json!(cell);
    Ok(())
}

fn godot_report(mut value: Value) -> Result<TapeReplayReport> {
    let declared = value["frames_declared"]
        .as_str()
        .and_then(|v| v.parse::<u64>().ok())
        .ok_or("invalid Godot tape length")?;
    value["frames_declared"] = json!(declared);
    normalize_position(&mut value["endpoint"])?;
    for row in value["observations"]
        .as_array_mut()
        .ok_or("missing Godot observation rows")?
    {
        let state = row.get_mut("state").ok_or("missing Godot state")?;
        normalize_position(state)?;
        let state = state.as_object_mut().ok_or("invalid Godot state")?;
        for (original, shared) in [("leader", "leader_sheet"), ("scene", "scene_active")] {
            let item = state
                .remove(original)
                .ok_or_else(|| format!("missing Godot {original}"))?;
            require(
                state.insert(shared.to_owned(), item).is_none(),
                "ambiguous Godot state",
            )?;
        }
        let tick = state
            .get("tick")
            .and_then(number)
            .ok_or("invalid Godot state clock")?;
        state.insert("tick".to_owned(), json!(tick));
    }
    serde_json::from_value(value).map_err(|e| format!("invalid Godot replay report: {e}"))
}

/// Recheck a completed Godot tape against the actual artifacts in the
/// supplied directory. The report never selects a file to open.
pub(crate) fn load_godot(
    root: &Directory,
    source: &[u8],
    tape: &[u8],
    expected: &ReplayReportExpectation,
) -> Result<SavedReplay> {
    let read = |name: &str| read_artifact(&root.path.join(name), name);
    let receipt_bytes = read("receipt.json")?;
    let receipt: TapeReceipt = json(&receipt_bytes, "receipt.json")?;
    let native: Value = json(&read("native.json")?, "native.json")?;
    require(
        receipt.pass
            && receipt.compute_pass()
            && receipt.native_report.as_ref() == Some(&native)
            && receipt.tape_sha256_before == sha256(tape)
            && receipt.source_sha256_before.as_deref() == Some(sha256(source).as_str())
            && receipt.checkpoints_file.is_none()
            && receipt.checkpoint_saves_sha256.is_empty()
            && receipt.observations == expected.observations
            && receipt.ordinary_save_acknowledged,
        "expected the verified Godot replay of the exact tape and source save",
    )?;
    let report = godot_report(native)?;
    report.validate_gameplay(expected)?;
    require(
        report.graphics.is_none()
            && report.tape == receipt.tape
            && report.source_bytes == Some(source.len())
            && report.camp_save_acks == Some([1, 0, 0]),
        "unexpected Godot replay metadata or SAVE acknowledgements",
    )?;
    let saves = Directory::open_existing(root.path.join("saves"))?;
    let pictures = Directory::open_existing(root.path.join("observations"))?;
    let slot = read("saves/slot_1.sram")?;
    let digest = sha256(&slot);
    require(
        slot == read("slot_1.snapshot.sram")?
            && report.snapshot_bytes == Some(slot.len())
            && receipt.snapshot_sha256.as_ref() == Some(&digest)
            && receipt.live_slot_sha256.as_ref() == Some(&digest),
        "the live Godot SAVE or snapshot differs from the verified replay",
    )?;
    let rows = report.observations.ok_or("missing Godot observations")?;
    let mut images = BTreeMap::new();
    for row in &rows {
        if let Some(path) = &row.capture {
            let file = pictures.path.join(format!("{}.png", row.label));
            require(Path::new(path) == file, "unexpected Godot capture path")?;
            let bytes = read_artifact(&file, "Godot capture")?;
            require(
                row.capture_file_sha256.as_ref() == Some(&sha256(&bytes)),
                "Godot image differs from the verified capture",
            )?;
            let image = crate::decode_viewport(&bytes, &file)?;
            let normalized = normalize_godot(&image).map_err(|e| e.to_string())?;
            images.insert(row.label.clone(), normalized);
        }
    }
    saves.check()?;
    pictures.check()?;
    root.check()?;
    require(
        read("receipt.json")? == receipt_bytes,
        "Godot receipt changed during comparison",
    )?;
    Ok(SavedReplay { rows, images, slot })
}
