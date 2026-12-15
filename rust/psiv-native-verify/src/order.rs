//! Verify the ordinary-input BioPlant ORDER receipt against save and oracle
//! bytes.
//!
//! Static menu comparisons cover the two ORDER windows while choosing, then the
//! chosen-list window after commit. Oracle frame ranges let the independently
//! clocked cursor reach the same visible/hidden phase; no pixels inside the
//! compared rectangles are masked. The surrounding camp summary and field
//! camera are outside this comparison.

mod probe;
pub use probe::{prepare, run_replay};

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use psiv_compare::{Region, first_mismatch, normalize_godot, read_rgb};
use serde::Serialize;
use serde_json::{Map, Number, Value, json};

use crate::{Result, array, number, require, sha256};

/// Retail SRAM save size (header + odd-byte payload).
pub const SAVE_BYTES: usize = 0x1600;
/// Retail SRAM header byte count before payload starts at `$0201`.
pub const HEADER_BYTES: usize = 0x200;
/// Party slot offset inside the odd-byte save payload (`$030A..=$030E`).
pub const PARTY_PAYLOAD_OFFSET: usize = 0x30A;
/// Five party slot bytes (four active members plus `$FF` sentinel).
pub const PARTY_SLOT_COUNT: usize = 5;
/// US `Current_Party_Slots` offset in 64 KiB work RAM (`$FFFFF40A`).
pub const ORACLE_RAM_PARTY_OFFSET: usize = 0xF40A;
/// Starting BioPlant ORDER party (`[Alys, Chaz, Hahn, Gryz, empty]`).
pub const ORIGINAL_PARTY: [u8; PARTY_SLOT_COUNT] = [1, 0, 2, 4, 255];
/// Committed BioPlant ORDER party (`[Gryz, Alys, Chaz, Hahn, empty]`).
pub const WANTED_PARTY: [u8; PARTY_SLOT_COUNT] = [4, 1, 0, 2, 255];
/// New party leader id after committing ORDER (`Gryz = 4`).
pub const WANTED_LEADER: u64 = 4;
pub const EXPECTED_VIEWPORT: (usize, usize) = (1280, 800);

const UNCHANGED_KEYS: [&str; 7] = [
    "map",
    "cell",
    "money",
    "inventory",
    "flags",
    "party_status",
    "party_resources",
];
const UNCHANGED_LABELS: [&str; 4] = [
    "order-open",
    "order-picked",
    "order-undone",
    "order-cancelled",
];
const COMMITTED_LABELS: [&str; 3] = ["order-committed", "BioPlant-Gryz-leading", "Saved"];
const COMMITTED_UNCHANGED_KEYS: [&str; 5] = ["map", "cell", "money", "inventory", "flags"];
const PARTY_ARRAY_KEYS: [&str; 2] = ["party_status", "party_resources"];

/// One bounded ORDER window comparison against a range of oracle frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OrderRegionSpec {
    pub label: &'static str,
    /// Inclusive first oracle frame in the candidate cursor-phase range.
    pub frame_start: u64,
    /// Exclusive upper bound of the oracle frame range.
    pub frame_end_exclusive: u64,
    /// Rectangle `[left, top, right, bottom]` in 320x224 retail coordinates.
    pub rect: [usize; 4],
}

impl OrderRegionSpec {
    pub const fn region(self) -> Region {
        Region {
            x: self.rect[0],
            y: self.rect[1],
            width: self.rect[2] - self.rect[0],
            height: self.rect[3] - self.rect[1],
        }
    }
}

/// The four bounded ORDER menu comparisons.
pub const MENU_REGION_SPECS: [OrderRegionSpec; 4] = [
    OrderRegionSpec {
        label: "order-open",
        frame_start: 1810,
        frame_end_exclusive: 1859,
        rect: [16, 104, 144, 184],
    },
    OrderRegionSpec {
        label: "order-picked",
        frame_start: 1875,
        frame_end_exclusive: 1896,
        rect: [16, 104, 144, 184],
    },
    OrderRegionSpec {
        label: "order-undone",
        frame_start: 1903,
        frame_end_exclusive: 1927,
        rect: [16, 104, 144, 184],
    },
    OrderRegionSpec {
        label: "order-committed",
        frame_start: 1985,
        frame_end_exclusive: 1986,
        rect: [88, 104, 144, 184],
    },
];

/// Input paths for an ORDER verification run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderPaths {
    pub source: PathBuf,
    pub ordered: PathBuf,
    pub route: PathBuf,
    pub oracle_ram: PathBuf,
    pub oracle_frames: PathBuf,
}

/// Exact pixel match record for one ORDER menu window.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OrderMenuComparison {
    pub label: String,
    pub region: [usize; 4],
    pub oracle_frame: u64,
    pub different_pixels: u64,
    pub rmse: f64,
    pub native_sha256: String,
    pub oracle_sha256: String,
}

/// Complete ORDER verification receipt written to `--out` and stdout.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OrderVerdict {
    pub complete: bool,
    pub source_sha256: String,
    pub ordered_sha256: String,
    pub party_before: [u8; PARTY_SLOT_COUNT],
    pub party_after: [u8; PARTY_SLOT_COUNT],
    pub changed_payload_offsets: Vec<String>,
    pub oracle_ram_sha256: String,
    pub menu_regions: Vec<OrderMenuComparison>,
}

fn read_bytes(path: &Path) -> Result<Vec<u8>> {
    crate::run_root::read_artifact(path, "ORDER input")
}

/// Verify retail SRAM save length, odd-byte party permutation at `$030A..$030F`,
/// exact raw-byte diff set, unchanged header, slot 0, and additive 16-bit
/// checksum.
pub fn verify_saves(source: &[u8], ordered: &[u8]) -> Result<()> {
    require(
        source.len() == SAVE_BYTES && ordered.len() == SAVE_BYTES,
        "ORDER saves must each be 0x1600 bytes",
    )?;
    validate_source(source)?;
    let ordered_payload: Vec<u8> = ordered[HEADER_BYTES + 1..]
        .iter()
        .step_by(2)
        .copied()
        .collect();
    let end = PARTY_PAYLOAD_OFFSET + PARTY_SLOT_COUNT;
    require(
        ordered_payload[PARTY_PAYLOAD_OFFSET..end] == WANTED_PARTY,
        "ordered save party slots do not match committed BioPlant ORDER party",
    )?;
    let raw_changes: Vec<usize> = source
        .iter()
        .zip(ordered.iter())
        .enumerate()
        .filter_map(|(index, (left, right))| (left != right).then_some(index))
        .collect();
    let expected_changes: Vec<usize> = (PARTY_PAYLOAD_OFFSET..PARTY_PAYLOAD_OFFSET + 4)
        .map(|offset| HEADER_BYTES + 1 + 2 * offset)
        .collect();
    require(
        raw_changes == expected_changes,
        "ORDER save changed bytes outside party slots 0x30a..0x30e",
    )?;
    // A permutation also preserves the cartridge's additive checksum.
    require(
        source[..HEADER_BYTES] == ordered[..HEADER_BYTES],
        "ORDER save header changed",
    )?;
    verify_checksum(ordered, &ordered_payload)
}

fn validate_source(source: &[u8]) -> Result<()> {
    require(
        source.len() == SAVE_BYTES,
        "ORDER source must be 0x1600 bytes",
    )?;
    let payload: Vec<u8> = source[HEADER_BYTES + 1..]
        .iter()
        .step_by(2)
        .copied()
        .collect();
    require(
        payload[PARTY_PAYLOAD_OFFSET..PARTY_PAYLOAD_OFFSET + PARTY_SLOT_COUNT] == ORIGINAL_PARTY,
        "source save party slots do not match BioPlant ORDER start",
    )?;
    verify_checksum(source, &payload)
}

fn verify_checksum(bytes: &[u8], payload: &[u8]) -> Result<()> {
    let header: Vec<u8> = bytes[1..HEADER_BYTES].iter().step_by(2).copied().collect();
    let slot = u16::from_be_bytes([header[0x12], header[0x13]]);
    require(slot == 0, "ORDER save header slot must be 0")?;
    let checksum = u16::from_be_bytes([header[0x14], header[0x15]]);
    let expected_checksum =
        (payload.iter().map(|&byte| u32::from(byte)).sum::<u32>() & 0xFFFF) as u16;
    require(
        checksum == expected_checksum,
        "ORDER save header additive checksum mismatch",
    )
}

/// Verify US work RAM at `$FFFFF40A` matches the committed ORDER party slots.
pub fn verify_oracle_ram(oracle_ram: &[u8]) -> Result<()> {
    let end = ORACLE_RAM_PARTY_OFFSET + PARTY_SLOT_COUNT;
    require(
        oracle_ram.get(ORACLE_RAM_PARTY_OFFSET..end) == Some(WANTED_PARTY.as_slice()),
        "oracle RAM at $F40A does not match committed ORDER party",
    )
}

fn json_number_equal(left: &Number, right: &Number) -> bool {
    if left == right {
        return true;
    }
    if let (Some(a), Some(b)) = (left.as_i64(), right.as_i64()) {
        return a == b;
    }
    if let (Some(a), Some(b)) = (left.as_u64(), right.as_u64()) {
        return a == b;
    }
    if let (Some(a), Some(b)) = (left.as_i64(), right.as_f64()) {
        return b.is_finite()
            && b.fract() == 0.0
            && (i64::MIN as f64..i64::MAX as f64).contains(&b)
            && (b as i64) == a;
    }
    if let (Some(a), Some(b)) = (left.as_f64(), right.as_i64()) {
        return a.is_finite()
            && a.fract() == 0.0
            && (i64::MIN as f64..i64::MAX as f64).contains(&a)
            && (a as i64) == b;
    }
    if let (Some(a), Some(b)) = (left.as_u64(), right.as_f64()) {
        return b.is_finite()
            && b.fract() == 0.0
            && (0.0..u64::MAX as f64).contains(&b)
            && (b as u64) == a;
    }
    if let (Some(a), Some(b)) = (left.as_f64(), right.as_u64()) {
        return a.is_finite()
            && a.fract() == 0.0
            && (0.0..u64::MAX as f64).contains(&a)
            && (a as u64) == b;
    }
    matches!((left.as_f64(), right.as_f64()), (Some(a), Some(b)) if a == b)
}

fn json_equal(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::Number(a), Value::Number(b)) => json_number_equal(a, b),
        (Value::String(a), Value::String(b)) => a == b,
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| json_equal(x, y))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(k, v)| b.get(k).is_some_and(|other| json_equal(v, other)))
        }
        _ => false,
    }
}

fn party_ids(entries: &Value) -> Result<Vec<u64>> {
    array(entries)?
        .iter()
        .map(|entry| number(&entry["id"]).ok_or_else(|| "missing numeric party id".to_owned()))
        .collect()
}

fn sorted_party_entries(entries: &Value) -> Result<Vec<(u64, &Value)>> {
    let mut keyed: Vec<(u64, &Value)> = array(entries)?
        .iter()
        .map(|entry| {
            let id = number(&entry["id"]).ok_or_else(|| "missing numeric party id".to_owned())?;
            Ok((id, entry))
        })
        .collect::<Result<_>>()?;
    keyed.sort_by_key(|(id, _)| *id);
    Ok(keyed)
}

fn required_field<'a>(state: &'a Map<String, Value>, label: &str, key: &str) -> Result<&'a Value> {
    state
        .get(key)
        .ok_or_else(|| format!("{label}: missing state field {key}"))
}

/// Verify the ordinary-input ORDER route receipt checkpoints and invariants.
pub fn verify_route_receipt(receipt: &Value) -> Result<()> {
    require(
        receipt["complete"].as_bool() == Some(true) && number(&receipt["battles"]) == Some(0),
        "ORDER route receipt must be complete with zero battles",
    )?;
    let mut states: BTreeMap<&str, &Map<String, Value>> = BTreeMap::new();
    let labels = std::iter::once("CONTINUE-BioPlant-order")
        .chain(UNCHANGED_LABELS)
        .chain(COMMITTED_LABELS);
    let entries = array(&receipt["checkpoints"])?;
    require(
        entries
            .iter()
            .map(|row| row["name"].as_str())
            .eq(labels.map(Some)),
        "ORDER checkpoints are missing, extra or out of sequence",
    )?;
    for entry in entries {
        let name = entry["name"]
            .as_str()
            .ok_or("ORDER checkpoint missing name")?;
        let state = entry["state"]
            .as_object()
            .ok_or_else(|| format!("ORDER checkpoint {name} state must be an object"))?;
        require(
            states.insert(name, state).is_none(),
            &format!("duplicate ORDER checkpoint {name}"),
        )?;
    }

    verify_states(&states, "leader", "scene")
}

/// Judge the actual menu pages. An unchanged party until the commit alone
/// cannot distinguish an undo and a cancel from an idle menu.
fn check_menu(
    label: &str,
    state: &Map<String, Value>,
    leader_key: &str,
    scene_key: &str,
) -> Result<()> {
    let bad = || format!("unexpected ORDER state at {label}");
    let camp = state.get("camp").ok_or_else(bad)?;
    let before = &ORIGINAL_PARTY[..4];
    let after = &WANTED_PARTY[..4];
    let committed = matches!(label, "order-committed" | "BioPlant-Gryz-leading" | "Saved");
    let party = if committed { after } else { before };
    for name in ["party_status", "party_resources"] {
        let ids = party_ids(state.get(name).ok_or_else(bad)?)?;
        require(
            ids.iter().copied().eq(party.iter().copied().map(u64::from)),
            &bad(),
        )?;
    }
    require(
        state.get(leader_key).and_then(number) == Some(u64::from(party[0]))
            && state.get("map").and_then(number) == Some(0xA7)
            && state
                .get("cell")
                .is_some_and(|cell| json_equal(cell, &json!([68, 66])))
            && state.get("battle") == Some(&Value::Null)
            && [scene_key, "title", "dialogue", "stepping", "transition"]
                .into_iter()
                .all(|key| state.get(key) == Some(&Value::Bool(false)))
            && state
                .get("flags")
                .and_then(Value::as_array)
                .is_some_and(|flags| flags.iter().any(|id| number(id) == Some(0x37))),
        &bad(),
    )?;
    let draft = |page: &str, chosen: &[u8], remaining: &[u8]| {
        camp["mode"] == page
            && number(&camp["order_cursor"]) == Some(0)
            && json_equal(&camp["order_chosen"], &json!(chosen))
            && json_equal(&camp["order_remaining"], &json!(remaining))
    };
    let correct = match label {
        "CONTINUE-BioPlant-order" | "BioPlant-Gryz-leading" => camp.is_null(),
        "order-open" | "order-undone" => draft("Order", &[], before),
        "order-picked" => draft("Order", &after[..1], &before[..3]),
        "order-cancelled" => draft("State", &[], before) && number(&camp["state"]) == Some(1),
        "order-committed" => draft("OrderDone", after, &[]),
        "Saved" => {
            camp["mode"] == "SaveResult"
                && number(&camp["save"]) == Some(0)
                && camp["message"] == "FILE SAVED"
        }
        _ => false,
    };
    require(correct, &bad())
}

fn verify_states(
    states: &BTreeMap<&str, &Map<String, Value>>,
    leader_key: &str,
    scene_key: &str,
) -> Result<()> {
    for (&label, &state) in states {
        check_menu(label, state, leader_key, scene_key)?;
    }
    let initial = states
        .get("CONTINUE-BioPlant-order")
        .copied()
        .ok_or("missing CONTINUE-BioPlant-order checkpoint")?;

    for label in UNCHANGED_LABELS {
        let state = states
            .get(label)
            .copied()
            .ok_or_else(|| format!("missing {label} checkpoint"))?;
        for key in UNCHANGED_KEYS.into_iter().chain([leader_key]) {
            let left = required_field(initial, "CONTINUE-BioPlant-order", key)?;
            let right = required_field(state, label, key)?;
            require(
                json_equal(left, right),
                &format!("ORDER checkpoint {label} changed {key}"),
            )?;
        }
    }

    let wanted_ids: Vec<u64> = WANTED_PARTY[..4].iter().copied().map(u64::from).collect();
    for label in COMMITTED_LABELS {
        let state = states
            .get(label)
            .copied()
            .ok_or_else(|| format!("missing {label} checkpoint"))?;
        let status = required_field(state, label, "party_status")?;
        require(
            party_ids(status)? == wanted_ids,
            &format!("ORDER checkpoint {label} party_status ids do not match committed order"),
        )?;
        let leader = required_field(state, label, leader_key)?;
        require(
            number(leader) == Some(WANTED_LEADER),
            &format!("ORDER checkpoint {label} leader must be {WANTED_LEADER}"),
        )?;
        for key in COMMITTED_UNCHANGED_KEYS {
            let left = required_field(initial, "CONTINUE-BioPlant-order", key)?;
            let right = required_field(state, label, key)?;
            require(
                json_equal(left, right),
                &format!("ORDER checkpoint {label} changed {key}"),
            )?;
        }
        for key in PARTY_ARRAY_KEYS {
            let left =
                sorted_party_entries(required_field(initial, "CONTINUE-BioPlant-order", key)?)?;
            let right = sorted_party_entries(required_field(state, label, key)?)?;
            let same = left.len() == right.len()
                && left
                    .iter()
                    .zip(right.iter())
                    .all(|((_, a), (_, b))| json_equal(a, b));
            require(
                same,
                &format!("ORDER checkpoint {label} altered member records in {key}"),
            )?;
        }
    }

    Ok(())
}

/// Compare the four bounded ORDER menu captures in `route_dir` against oracle
/// frame ranges in `oracle_frames`, with zero masked pixels inside each region.
pub fn verify_menu_regions(
    route_dir: &Path,
    oracle_frames: &Path,
) -> Result<Vec<OrderMenuComparison>> {
    compare_regions(oracle_frames, |spec| {
        let native_path = route_dir.join(format!("{}.png", spec.label));
        let native_bytes = read_bytes(&native_path)?;
        let native_rgb = read_rgb(&native_bytes)
            .map_err(|error| format!("{}: {error}", native_path.display()))?;
        require(
            (native_rgb.width, native_rgb.height) == EXPECTED_VIEWPORT,
            &format!(
                "{}: expected 1280x800 native capture, got {}x{}",
                spec.label, native_rgb.width, native_rgb.height
            ),
        )?;
        let normalized =
            normalize_godot(&native_rgb).map_err(|error| format!("{}: {error}", spec.label))?;
        Ok((normalized, sha256(&native_bytes)))
    })
}

fn compare_regions(
    oracle_frames: &Path,
    mut image: impl FnMut(&OrderRegionSpec) -> Result<(psiv_compare::Rgb, String)>,
) -> Result<Vec<OrderMenuComparison>> {
    let mut comparisons = Vec::with_capacity(MENU_REGION_SPECS.len());
    for spec in MENU_REGION_SPECS {
        let (normalized, native_sha256) = image(&spec)?;
        let region = spec.region();
        let mut first_match: Option<(u64, String)> = None;
        for frame in spec.frame_start..spec.frame_end_exclusive {
            let oracle_path = oracle_frames.join(format!("frame_{frame}.png"));
            let oracle_bytes = read_bytes(&oracle_path)?;
            let header = psiv_pack::png::parse_header(&oracle_bytes)
                .map_err(|error| format!("{}: {error}", oracle_path.display()))?;
            require(
                (header.width, header.height) == (320, 224),
                "expected a 320x224 ORDER oracle frame",
            )?;
            let oracle_rgb = read_rgb(&oracle_bytes)
                .map_err(|error| format!("{}: {error}", oracle_path.display()))?;
            let mismatch = first_mismatch(&normalized, &oracle_rgb, region)
                .map_err(|error| format!("{} frame_{frame}: {error}", spec.label))?;
            if mismatch.is_none() && first_match.is_none() {
                first_match = Some((frame, sha256(&oracle_bytes)));
            }
        }
        let (oracle_frame, oracle_sha256) =
            first_match.ok_or_else(|| format!("no exact ORDER region match for {}", spec.label))?;
        comparisons.push(OrderMenuComparison {
            label: spec.label.to_owned(),
            region: spec.rect,
            oracle_frame,
            different_pixels: 0,
            rmse: 0.0,
            native_sha256,
            oracle_sha256,
        });
    }
    Ok(comparisons)
}

/// Run the full ORDER verification against save bytes, oracle RAM, route
/// receipt, and bounded menu captures without writing an output file.
pub fn verify(paths: &OrderPaths) -> Result<OrderVerdict> {
    let source = read_bytes(&paths.source)?;
    let ordered = read_bytes(&paths.ordered)?;
    verify_saves(&source, &ordered)?;

    let oracle_ram = read_bytes(&paths.oracle_ram)?;
    verify_oracle_ram(&oracle_ram)?;

    let route_bytes = read_bytes(&paths.route)?;
    let receipt: Value = serde_json::from_slice(&route_bytes)
        .map_err(|error| format!("{}: {error}", paths.route.display()))?;
    verify_route_receipt(&receipt)?;

    let route_dir = paths.route.parent().unwrap_or_else(|| Path::new(""));
    let menu_regions = verify_menu_regions(route_dir, &paths.oracle_frames)?;

    Ok(verdict(&source, &ordered, &oracle_ram, menu_regions))
}

fn verdict(
    source: &[u8],
    ordered: &[u8],
    oracle_ram: &[u8],
    menu_regions: Vec<OrderMenuComparison>,
) -> OrderVerdict {
    OrderVerdict {
        complete: true,
        source_sha256: sha256(source),
        ordered_sha256: sha256(ordered),
        party_before: ORIGINAL_PARTY,
        party_after: WANTED_PARTY,
        changed_payload_offsets: (PARTY_PAYLOAD_OFFSET..PARTY_PAYLOAD_OFFSET + 4)
            .map(|offset| format!("0x{offset:x}"))
            .collect(),
        oracle_ram_sha256: sha256(oracle_ram),
        menu_regions,
    }
}

/// Verify ORDER inputs and write the pretty JSON receipt to `out`. Failing
/// verification never writes `out`.
pub fn run(paths: &OrderPaths, out: &Path) -> Result<OrderVerdict> {
    let verdict = verify(paths)?;
    let body = serde_json::to_string_pretty(&verdict).map_err(|error| error.to_string())?;
    std::fs::write(out, format!("{body}\n"))
        .map_err(|error| format!("{}: {error}", out.display()))?;
    Ok(verdict)
}
