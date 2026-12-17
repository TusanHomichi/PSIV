//! Read a synchronized state, then capture its draw at the driver's boundary.
//! The field flash is sampled on its only visible tick.

use std::path::PathBuf;

use psiv_core::{RetailLocation, RetailSlot};
use psiv_frame::harness::{
    BATTLE_ARGUMENT, HarnessStepper, LaunchSelectors, ShotSchedule, observed_battle_menu,
    observed_play_state,
};
use psiv_runtime::Runtime;
use serde_json::{Value, json};

use super::{Directories, Shot, check_saves};
use crate::{
    controls::{assert_idempotent_exact_readback, receipt::write_json_receipt},
    isolation::{read_regular_non_symlink_bytes, sha256_hex},
    session_host::PsivPreviewHost,
};

pub(in crate::controls) fn battle_stepper(id: u16) -> Result<HarnessStepper, String> {
    if matches!(id, 0x88 | 0x89) {
        return Err("choose a live formation, not a static battle probe".into());
    }
    let args = [format!("{BATTLE_ARGUMENT}{id:x}").into()];
    let selectors = LaunchSelectors::from_lookup(|_| None, args);
    Ok(HarnessStepper::new(selectors, ShotSchedule::Unset))
}

pub(in crate::controls) struct Observation {
    pub(in crate::controls) shot: Shot,
    pub(in crate::controls) draw_tick: u64,
}

impl Observation {
    fn describe(&self) -> Value {
        let mut item = self.shot.description();
        item["tick"] = self.shot.state["tick"].clone();
        item["draw_tick"] = self.draw_tick.into();
        item
    }
}

// Read actual synchronized texture visibility, including the single-frame
// poison flash. Never infer a successful upload from a runtime event.
pub(in crate::controls) fn observe(host: &mut PsivPreviewHost) -> Result<(Value, Vec<u8>), String> {
    let rgb = assert_idempotent_exact_readback(host, "status observation", true)?;
    let live = host.live_planes_snapshot().ok_or("missing live display")?;
    let mut state = observed_play_state(host.session(), host.presenter())
        .ok_or("unobserved field-status tick")?;
    let battle = observed_battle_menu(host.session(), host.presenter(), None);
    for (name, value) in [
        ("battle", json!(battle)),
        ("poison_flash", json!(live.poison_flash_visible)),
        ("text_plane_visible", json!(live.text_visible)),
    ] {
        if state.insert(name.into(), value).is_some() {
            return Err(format!("duplicate status field {name}"));
        }
    }
    Ok((Value::Object(state), rgb))
}

// Compare the runtime's read-only slot encoding with the original location.
// Comparing only the two loads would miss a repeatable wrong spawn.
pub(in crate::controls) fn check_saved_location(
    host: &PsivPreviewHost,
    slot: usize,
) -> Result<(), String> {
    let location = |bytes: &[u8]| -> Result<RetailLocation, String> {
        RetailSlot::from_bytes(bytes, slot)
            .and_then(|save| save.decode())
            .map(|save| save.location)
            .map_err(|error| error.to_string())
    };
    let seed = &host.paths().seeded_slots()[&slot];
    let original = read_regular_non_symlink_bytes(&seed.dest, "staged source")?;
    let current = host
        .session()
        .runtime()
        .slot_bytes(slot)
        .map_err(|error| error.to_string())?;
    if sha256_hex(&original) != seed.sha256 || location(&original)? != location(&current)? {
        return Err("loaded field location differs from the original slot".into());
    }
    Ok(())
}

/// The original source is always read-only. Only the isolated copy may be
/// replaced, and only by an acknowledged save to that same slot.
pub(in crate::controls) enum SaveProof<'a> {
    Unchanged,
    NewSlot(usize, &'a [u8]),
    UpdatedCopy(&'a [u8]),
}

pub(in crate::controls) fn check_staged(host: &PsivPreviewHost, slot: usize) -> Result<(), String> {
    let seed = &host.paths().seeded_slots()[&slot];
    if sha256_hex(&read_regular_non_symlink_bytes(
        &seed.dest,
        "staged source",
    )?) != seed.sha256
    {
        return Err("the staged source save changed".into());
    }
    Ok(())
}

/// Check the acknowledged bytes before and after publishing the images.
pub(in crate::controls) fn publish(
    host: &PsivPreviewHost,
    directories: &Directories,
    slot: usize,
    proof: SaveProof<'_>,
    observations: &[Observation],
    details: Value,
) -> Result<PathBuf, String> {
    let paths = host.paths();
    let seed = &paths.seeded_slots()[&slot];
    let mut slots = vec![slot];
    let saved = match proof {
        SaveProof::Unchanged => None,
        SaveProof::NewSlot(destination, bytes) => {
            if slot == destination {
                return Err("expected a separate Camp SAVE destination".into());
            }
            slots.push(destination);
            Some((destination, bytes))
        }
        SaveProof::UpdatedCopy(bytes) => Some((slot, bytes)),
    };
    let verify = || -> Result<(), String> {
        directories.verify(paths)?;
        check_saves(paths, &slots)?;
        if !matches!(proof, SaveProof::UpdatedCopy(_)) {
            check_staged(host, slot)?;
        }
        if let Some((destination, bytes)) = saved {
            let path =
                Runtime::slot_path(paths.save_dir(), destination).map_err(|e| e.to_string())?;
            if read_regular_non_symlink_bytes(&path, "Camp SAVE")? != bytes {
                return Err("Camp SAVE differs from the acknowledged session".into());
            }
        }
        paths.verify_all_untouched()
    };
    verify()?;
    for observation in observations {
        observation.shot.write(paths, directories)?;
    }
    for observation in observations {
        observation.shot.verify(paths)?;
    }
    let mut report = json!({
        "complete": true, "fixture": true,
        "adapter":host.adapter_receipt(), "path":psiv_data::capture::BEVY_LIVE_PLANES_PATH,
        "pack_sha256":paths.pack_sha256(),"pid":std::process::id(),
        "source_slot":slot,"source_sha256":seed.sha256,
        "observations":observations.iter().map(Observation::describe).collect::<Vec<_>>(),
    });
    if let Some((destination, bytes)) = saved {
        report["destination_slot"] = destination.into();
        report["saved_sha256"] = sha256_hex(bytes).into();
    }
    let fields = report.as_object_mut().unwrap();
    for (name, value) in details.as_object().ok_or("missing fixture details")? {
        if fields.insert(name.clone(), value.clone()).is_some() {
            return Err(format!("duplicate control receipt field {name}"));
        }
    }
    let receipt = paths.scratch_dir().join("receipt.json");
    verify()?;
    write_json_receipt(&receipt, &report)?;
    Ok(receipt)
}
