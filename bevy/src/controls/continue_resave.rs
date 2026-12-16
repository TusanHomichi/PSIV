//! Fresh-process multi-slot CONTINUE through the same keyboard and live
//! display planes as the other offscreen controls. Only the initial copy
//! uses the filesystem. The session itself must acknowledge the Camp SAVE.

use std::{
    fs,
    path::{Path, PathBuf},
};

use psiv_campaign::verify_continue;
use psiv_core::{INVENTORY_SLOTS, RETAIL_SLOT_COUNT};
use psiv_frame::{HEIGHT, WIDTH, harness::observed_play_state};
use psiv_runtime::{Button, CampPage, Runtime, TitlePhase, TitleWindow};
use same_file::Handle;
use serde_json::{Value, json};

use super::{
    assert_idempotent_exact_readback,
    receipt::{AdapterPolicy, write_json_receipt},
    save_flow::{clear_field_transition_dense, step_title_to_menu_dense},
};
use crate::{
    isolation::{IsolatedPaths, read_regular_non_symlink_bytes, sha256_hex, write_new_file},
    keymap::primary_key,
    session_host::{BootConfig, DisplayPath, PsivPreviewHost},
};

/// All indices are zero-based, like save-writer and the runtime.
pub struct ResaveOptions {
    pub source: PathBuf,
    pub source_slot: usize,
    pub destination_slot: usize,
    pub item_slot: Option<usize>,
    pub route_receipt: Option<PathBuf>,
}

/// Continue one occupied slot and save to another, checking both the
/// observed checkpoints and the allowed SRAM changes before publication.
///
/// # Errors
///
/// Refuses invalid seeds, slot choices, input or output aliases, unexpected
/// state transitions, failed GPU comparisons and any unverified resave.
pub fn run_continue_resave(
    pack: &Path,
    scratch: &Path,
    options: &ResaveOptions,
) -> Result<PathBuf, String> {
    if std::env::var_os("PSIV_SETTINGS").is_some() {
        return Err("unset PSIV_SETTINGS for an isolated CONTINUE run".into());
    }
    let source = options.source_slot;
    let destination = options.destination_slot;
    if source >= RETAIL_SLOT_COUNT || destination >= RETAIL_SLOT_COUNT || source == destination {
        return Err("select two different, in-range source and destination slots".into());
    }
    if options
        .item_slot
        .is_some_and(|item| item >= INVENTORY_SLOTS)
    {
        return Err("item slot is out of range".into());
    }
    let expected = options
        .route_receipt
        .as_deref()
        .map(Expected::read)
        .transpose()?;
    let paths = IsolatedPaths::create_for_continue(pack, scratch, &options.source, source)?;
    let directories = Directories::pin(&paths)?;
    let config = BootConfig {
        pack_dir: paths.pack_dir().to_owned(),
        scratch_dir: paths.scratch_dir().to_owned(),
        start_at_title: true,
        enable_battles: true,
        mount_battle_stage: true,
        attach_save_store: true,
        seed_slot_0: None,
        display_path: DisplayPath::LivePlanes,
    };
    let mut host = PsivPreviewHost::from_paths(&config, paths, AdapterPolicy::SoftwareVulkan)?;
    host.adapter_receipt()
        .verify(AdapterPolicy::SoftwareVulkan)
        .map_err(|e| e.to_string())?;
    let mut shots = Vec::new();

    continue_slot(&mut host, source)?;
    let loaded = observe(&mut host, "continued")?;
    if let Some(expected) = &expected {
        expected.verify(&loaded.state)?;
    }
    shots.push(loaded);

    if let Some(item) = options.item_slot {
        press(&mut host, Button::Camp)?;
        choose_camp_row(&mut host, CampPage::Root, 0)?;
        press(&mut host, Button::Speak)?;
        choose_camp_row(&mut host, CampPage::ItemList, item)?;
        shots.push(observe(&mut host, "last-inventory-slot")?);
        press(&mut host, Button::Cancel)?;
        if host.session().camp_view().is_some() {
            press(&mut host, Button::Cancel)?;
        }
        if host.session().camp_view().is_some() {
            return Err("could not leave the inventory without using an item".into());
        }
    }

    // One ordinary edge only. A blocked cell or an encounter must fail
    // instead of the driver steering the party back onto the expected cell.
    let old = host.session().runtime().state().cell();
    press(&mut host, Button::Down)?;
    for _ in 0..120 {
        if !host.session().runtime().state().is_stepping() {
            break;
        }
        host.step(&[])?;
    }
    let new = host.session().runtime().state().cell();
    if old.x != new.x || old.y.checked_add(1) != Some(new.y) {
        return Err("expected exactly one field step down".into());
    }
    shots.push(observe(&mut host, "moved")?);

    press(&mut host, Button::Camp)?;
    choose_camp_row(&mut host, CampPage::Root, 4)?;
    press(&mut host, Button::Speak)?;
    choose_camp_row(&mut host, CampPage::State, 2)?;
    press(&mut host, Button::Speak)?;
    choose_camp_row(&mut host, CampPage::SaveSlots, destination)?;
    shots.push(observe(&mut host, "save-slot-selected")?);
    directories.verify(host.paths())?;
    let seed = &host.paths().seeded_slots()[&source];
    let original = read_regular_non_symlink_bytes(&seed.dest, "staged source")?;
    if sha256_hex(&original) != seed.sha256 {
        return Err("staged source changed before SAVE".into());
    }
    check_saves(host.paths(), &[source])?;
    host.step(&[primary_key(Button::Speak)])?;
    if host.state().last_camp_save_written() != Some(destination)
        || host.state().last_camp_save_error().is_some()
        || !host
            .session()
            .camp_view()
            .is_some_and(|v| v.page == CampPage::SaveResult && v.message == "FILE SAVED")
    {
        return Err(format!(
            "Camp did not confirm the requested SAVE: {:?}",
            host.state().last_camp_save_error()
        ));
    }
    host.step(&[])?;
    if host.state().last_camp_save_written().is_some()
        || host.state().last_camp_save_error().is_some()
    {
        return Err("SAVE acknowledgement persisted after release".into());
    }
    shots.push(observe(&mut host, "resaved")?);

    let paths = host.paths();
    directories.verify(paths)?;
    check_saves(paths, &[source, destination])?;
    let resaved_path =
        Runtime::slot_path(paths.save_dir(), destination).map_err(|e| e.to_string())?;
    let resaved = read_regular_non_symlink_bytes(&resaved_path, "destination slot")?;
    if verify_continue::read_slot(&resaved)?.0 != destination {
        return Err("the resave records another slot".into());
    }
    let seed = &paths.seeded_slots()[&source];
    let observations: Vec<_> = shots
        .iter()
        .map(|shot| {
            json!({
                "label": shot.label, "state": shot.state,
                "rgb_sha256": shot.rgb_sha256, "capture_file_sha256": sha256_hex(&shot.png),
            })
        })
        .collect();
    let mut report = json!({
        "complete": true,
        "pid": std::process::id(),
        "adapter": host.adapter_receipt(), "path": psiv_data::capture::BEVY_LIVE_PLANES_PATH,
        "pack_sha256": paths.pack_sha256(),
        "source_slot": source, "destination_slot": destination,
        "source_sha256": seed.sha256, "resaved_sha256": sha256_hex(&resaved),
        "observations": observations,
    });
    let changes = verify_continue::verify(&original, &seed.sha256, &resaved, &report)?;
    report["changes"] = changes.to_json(&format!("slot_{}.sram", source + 1));
    for shot in &shots {
        directories.verify(paths)?;
        write_new_file(&shot.path(paths), &shot.png)?;
    }
    paths.verify_all_untouched()?;
    if let Some(expected) = expected {
        expected.recheck()?;
    }
    directories.verify(paths)?;
    check_saves(paths, &[source, destination])?;
    if read_regular_non_symlink_bytes(&seed.dest, "staged source")? != original
        || read_regular_non_symlink_bytes(&resaved_path, "resaved slot")? != resaved
    {
        return Err("isolated save bytes changed".into());
    }
    for shot in &shots {
        if read_regular_non_symlink_bytes(&shot.path(paths), shot.label)? != shot.png {
            return Err(format!("{} capture changed", shot.label));
        }
    }
    let receipt = paths.scratch_dir().join("receipt.json");
    write_json_receipt(&receipt, &report)?;
    Ok(receipt)
}

fn press(host: &mut PsivPreviewHost, button: Button) -> Result<(), String> {
    host.step(&[primary_key(button)])?;
    host.step(&[])
}

fn continue_slot(host: &mut PsivPreviewHost, slot: usize) -> Result<(), String> {
    step_title_to_menu_dense(host)?;
    let menu = host.session().title().ok_or("title menu absent")?;
    let expected = std::array::from_fn(|i| i == slot);
    if menu.window != TitleWindow::SaveOptions || menu.cursor != 0 || menu.slots != expected {
        return Err(format!(
            "expected CONTINUE with slot {slot} occupied, got {menu:?}"
        ));
    }
    press(host, Button::Speak)?;
    // The title cursor opens on the first occupied slot. The isolated
    // save directory contains exactly the requested source.
    let view = host.session().title().ok_or("missing CONTINUE slot list")?;
    if view.phase != TitlePhase::Slots || view.cursor != slot || view.slots != expected {
        return Err(format!("wrong CONTINUE slot state: {view:?}"));
    }
    press(host, Button::Speak)?;
    if host.session().title().is_some() {
        return Err(format!("CONTINUE refused slot {slot}"));
    }
    clear_field_transition_dense(host, "CONTINUE")
}

fn choose_camp_row(
    host: &mut PsivPreviewHost,
    page: CampPage,
    target: usize,
) -> Result<(), String> {
    // Every menu on this path takes an Up/Down edge, including the
    // inventory's scrollable rows. Refuse an unavailable row on wrap.
    let mut previous = None;
    for _ in 0..=INVENTORY_SLOTS {
        let view = host.session().camp_view().ok_or("Camp menu closed")?;
        if view.page != page {
            return Err(format!("expected {page:?}, saw {:?}", view.page));
        }
        let current = match page {
            CampPage::Root => view.root_selection,
            CampPage::State => view.state_selection,
            CampPage::ItemList => view.item_selection,
            CampPage::SaveSlots => view.save_selection,
            _ => return Err(format!("unexpected Camp page {page:?}")),
        };
        if current == target {
            return Ok(());
        }
        if previous.is_some_and(|distance| current.abs_diff(target) >= distance) {
            break;
        }
        previous = Some(current.abs_diff(target));
        press(
            host,
            if current < target {
                Button::Down
            } else {
                Button::Up
            },
        )?;
    }
    Err(format!("could not select row {target} on {page:?}"))
}

struct Shot {
    label: &'static str,
    state: Value,
    png: Vec<u8>,
    rgb_sha256: String,
}

impl Shot {
    fn path(&self, paths: &IsolatedPaths) -> PathBuf {
        paths.scratch_dir().join(format!("{}.png", self.label))
    }
}

fn observe(host: &mut PsivPreviewHost, label: &'static str) -> Result<Shot, String> {
    let rt = host.session().runtime();
    if host.session().title().is_some()
        || rt.scene_active()
        || rt.dialogue_open()
        || rt.state().is_stepping()
        || rt.battle_active()
        || host.presenter().display().transition().is_some()
    {
        return Err(format!("{label}: the field has not settled"));
    }
    let state = observed_play_state(host.session(), host.presenter())
        .ok_or_else(|| format!("{label}: unobserved gameplay frame"))?;
    let rgb = assert_idempotent_exact_readback(host, label, true)?;
    let png = psiv_pack::png::encode_rgb(WIDTH as u32, HEIGHT as u32, &rgb)
        .map_err(|e| format!("cannot encode {label}: {e}"))?;
    Ok(Shot {
        label,
        state: Value::Object(state),
        png,
        rgb_sha256: sha256_hex(&rgb),
    })
}

/// The optional reference is the last checkpoint recorded by a route driver.
struct Expected {
    path: PathBuf,
    bytes: Vec<u8>,
    state: Value,
}

impl Expected {
    fn read(path: &Path) -> Result<Self, String> {
        let bytes = read_regular_non_symlink_bytes(path, "route receipt")?;
        let text = std::str::from_utf8(&bytes).map_err(|e| e.to_string())?;
        let receipt: Value = kit_diag::from_str(text)
            .map_err(|e| format!("invalid route receipt: {}", e.message))?;
        let state = receipt["checkpoints"]
            .as_array()
            .and_then(|v| v.last())
            .and_then(|last| last.get("state"))
            .ok_or("missing final route checkpoint state")?;
        for key in ["map", "cell", "money", "flags", "leader"] {
            if state[key].is_null() {
                return Err(format!("missing {key} in final route checkpoint"));
            }
        }
        Ok(Self {
            path: path.to_owned(),
            bytes,
            state: state.clone(),
        })
    }

    fn verify(&self, loaded: &Value) -> Result<(), String> {
        for key in [
            "map",
            "cell",
            "money",
            "flags",
            "leader",
            "inventory",
            "chests",
            "party_status",
            "party_resources",
        ] {
            if let Some(value) = self.state.get(key)
                && !same_state(value, &loaded[key])
            {
                return Err(format!("CONTINUE changed {key}"));
            }
        }
        Ok(())
    }

    fn recheck(&self) -> Result<(), String> {
        if read_regular_non_symlink_bytes(&self.path, "route receipt")? != self.bytes {
            return Err("the route checkpoint changed during CONTINUE".into());
        }
        Ok(())
    }
}

/// Godot round-trips the small integers in these fields through JSON floats.
fn same_state(expected: &Value, actual: &Value) -> bool {
    match (expected, actual) {
        (Value::Number(a), Value::Number(b)) if a.is_f64() && b.is_u64() => {
            a.as_f64()
                == b.as_u64()
                    .and_then(|v| u32::try_from(v).ok())
                    .map(f64::from)
        }
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same_state(x, y))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(k, x)| b.get(k).is_some_and(|y| same_state(x, y)))
        }
        _ => expected == actual,
    }
}

struct Directories {
    scratch: Handle,
    saves: Handle,
}

impl Directories {
    fn pin(paths: &IsolatedPaths) -> Result<Self, String> {
        Ok(Self {
            scratch: Handle::from_path(paths.scratch_dir()).map_err(|e| e.to_string())?,
            saves: Handle::from_path(paths.save_dir()).map_err(|e| e.to_string())?,
        })
    }

    fn verify(&self, paths: &IsolatedPaths) -> Result<(), String> {
        for (dir, original) in [
            (paths.scratch_dir(), &self.scratch),
            (paths.save_dir(), &self.saves),
        ] {
            if !fs::symlink_metadata(dir)
                .map_err(|e| e.to_string())?
                .is_dir()
                || fs::canonicalize(dir).map_err(|e| e.to_string())? != dir
                || &Handle::from_path(dir).map_err(|e| e.to_string())? != original
            {
                return Err(format!("replaced output directory {}", dir.display()));
            }
        }
        Ok(())
    }
}

fn check_saves(paths: &IsolatedPaths, slots: &[usize]) -> Result<(), String> {
    let mut files = fs::read_dir(paths.save_dir())
        .map_err(|e| e.to_string())?
        .map(|r| r.map(|e| e.path()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    for &slot in slots {
        let path = Runtime::slot_path(paths.save_dir(), slot).map_err(|e| e.to_string())?;
        let i = files
            .iter()
            .position(|p| p == &path)
            .ok_or_else(|| format!("missing isolated save slot {slot}"))?;
        files.swap_remove(i);
        let meta = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
        if !meta.is_file() {
            return Err(format!("unexpected save entry: {}", path.display()));
        }
        #[cfg(unix)]
        if std::os::unix::fs::MetadataExt::nlink(&meta) != 1 {
            return Err(format!("aliased save slot {slot}"));
        }
    }
    if !files.is_empty() {
        return Err("unexpected file in isolated save directory".into());
    }
    Ok(())
}
