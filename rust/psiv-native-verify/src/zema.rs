//! Check tape-addressed Zema pages, Igglanova entrance, restored resident
//! palette and rendered captures from Godot or Bevy.
//!
//! This proves captured presentation state and decoded viewport captures, not
//! whole-scene retail pixel parity. The palette copy is
//! `MapDataMan_ChkZemaNormal` at US `$051E56`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use psiv_compare::read_rgb;
use serde::Serialize;
use serde_json::Value;

use crate::{Result, array, number, require};

/// Zema map id (`$24`).
pub const EXPECTED_MAP: u64 = 0x24;
/// Story flag set once Zema is restored (`$37`).
pub const RESTORED_FLAG: u64 = 0x37;
/// Igglanova temporary object id (`$188`).
pub const IGGLANOVA_ID: u64 = 0x188;
pub const IGGLANOVA_X: u64 = 480;
pub const IGGLANOVA_HALFWAY_Y: u64 = 176;
pub const IGGLANOVA_ARRIVED_Y: u64 = 192;
/// US `MapDataMan_ChkZemaNormal` palette copy address.
pub const PALETTE_COPY_ADDRESS: &str = "0x051E56";
pub const CRAM_LINE: u8 = 3;
pub const PAGE_COUNT: usize = 50;
pub const RESIDENT_COUNT: usize = 7;
pub const EXPECTED_VIEWPORT: (usize, usize) = (1280, 800);
pub const MAP_RELATIVE_PATH: &str = "maps/024_Zema.json";
pub const OUTPUT_FILE: &str = "zema-presentation.json";

/// One capture path validated by [`verify_state`] for PNG decoding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ZemaCapture {
    pub label: String,
    pub path: String,
}

/// Verified Zema recorded state together with the capture paths to decode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ZemaStateVerdict {
    pub pass: bool,
    pub pages: usize,
    pub resident_sheets: usize,
    pub palette_copy: &'static str,
    pub cram_line: u8,
    pub frames: Vec<u64>,
    pub captures: Vec<ZemaCapture>,
}

/// Zema presentation verdict for state and decoded captures.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ZemaVerdict {
    pub pass: bool,
    pub pages: usize,
    pub resident_sheets: usize,
    pub palette_copy: &'static str,
    pub cram_line: u8,
    pub frames: Vec<u64>,
}

/// JSON receipt written to `zema-presentation.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum ZemaReport {
    Pass(ZemaVerdict),
    Fail { pass: bool, error: String },
}

impl ZemaReport {
    pub const fn passed(&self) -> bool {
        matches!(self, Self::Pass(verdict) if verdict.pass)
    }
}

fn observations(native: &Value) -> Result<BTreeMap<&str, &Value>> {
    let mut rows = BTreeMap::new();
    for row in array(&native["observations"])? {
        let label = row["label"].as_str().ok_or("missing observation label")?;
        require(
            rows.insert(label, row).is_none(),
            "duplicate observation label",
        )?;
    }
    Ok(rows)
}

/// The capture observation `label` wrote: a path whose file is `<label>.png`,
/// as [`crate::receipt`] names it, never a missing, foreign or non-text capture.
fn capture<'a>(row: &'a Value, label: &str) -> Result<&'a str> {
    let file = format!("{label}.png");
    row["capture"]
        .as_str()
        .filter(|path| Path::new(path).file_name().and_then(|name| name.to_str()) == Some(&file))
        .ok_or_else(|| format!("{label} capture is missing or is not {file}"))
}

fn indices(rows: &Value) -> Result<BTreeSet<u64>> {
    let rows = array(rows)?;
    let set: BTreeSet<_> = rows
        .iter()
        .map(|v| number(v).ok_or_else(|| "invalid resident index".to_owned()))
        .collect::<Result<_>>()?;
    require(
        rows.len() == RESIDENT_COUNT && set.len() == RESIDENT_COUNT,
        "expected seven distinct active resident indices",
    )?;
    Ok(set)
}

/// US `MapDataMan_ChkZemaNormal` (`$051E56`): all restored active residents
/// must receive their extracted replacement sheets, alongside the live palette
/// copy.
pub fn verify_state(native: &Value, map: &Value) -> Result<ZemaStateVerdict> {
    let rows = observations(native)?;
    let row = |label: &str| {
        rows.get(label)
            .copied()
            .ok_or_else(|| format!("missing {label}"))
    };
    let mut pages = BTreeSet::new();
    let mut frames = Vec::with_capacity(PAGE_COUNT);
    let mut captures = Vec::with_capacity(PAGE_COUNT + 3);
    for n in 1..=PAGE_COUNT {
        let label = format!("zema-page-{n:02}");
        let r = row(&label)?;
        let page = &r["state"]["dialogue_page"];
        require(
            number(&r["state"]["map"]) == Some(EXPECTED_MAP) && page["ready"] == true,
            "Zema page is not a ready page in Zema",
        )?;
        // The dialogue view carries a u8 tree. Godot can encode that same
        // tree as 105.0, which must not count as a second distinct page.
        let tree = number(&page["tree"])
            .and_then(|id| u8::try_from(id).ok())
            .ok_or_else(|| format!("{label}: invalid dialogue tree"))?;
        let lines = array(&page["lines"])?
            .iter()
            .map(Value::as_str)
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| format!("{label}: expected dialogue text"))?;
        require(
            lines.iter().any(|line| !line.trim().is_empty()),
            &format!("{label}: empty dialogue page"),
        )?;
        pages.insert((tree, lines));
        frames.push(r["frame"].as_u64().ok_or("invalid Zema page frame")?);
        captures.push(ZemaCapture {
            path: capture(r, &label)?.to_owned(),
            label,
        });
    }
    require(
        pages.len() == PAGE_COUNT && frames.windows(2).all(|p| p[0] < p[1]),
        "Zema must have 50 distinct pages at increasing tape frames",
    )?;
    for (label, y) in [
        ("igglanova-halfway", IGGLANOVA_HALFWAY_Y),
        ("igglanova-arrived", IGGLANOVA_ARRIVED_Y),
    ] {
        let r = row(label)?;
        let state = &r["state"];
        require(
            number(&state["map"]) == Some(EXPECTED_MAP)
                && array(&state["temporary_objects"])?.iter().any(|o| {
                    number(&o["id"]) == Some(IGGLANOVA_ID)
                        && o["position"].as_array().is_some_and(|p| {
                            p.len() == 2
                                && number(&p[0]) == Some(IGGLANOVA_X)
                                && number(&p[1]) == Some(y)
                        })
                }),
            "missing Igglanova at recorded entrance position",
        )?;
        captures.push(ZemaCapture {
            label: label.to_owned(),
            path: capture(r, label)?.to_owned(),
        });
    }
    let r = row("zema-restored")?;
    let restored = &r["state"];
    require(
        number(&restored["map"]) == Some(EXPECTED_MAP)
            && array(&restored["flags"])?
                .iter()
                .any(|v| number(v) == Some(RESTORED_FLAG)),
        "Zema aftermath not restored",
    )?;
    let active = indices(&restored["active_npcs"])?;
    let mut copies = Vec::new();
    for entry in array(&map["map_effects"])? {
        for path in array(&entry["paths"])? {
            if let Some(effects) = path.get("deferred_effects") {
                copies.extend(
                    array(effects)?
                        .iter()
                        .filter(|e| e["at"] == PALETTE_COPY_ADDRESS),
                );
            }
        }
    }
    require(
        copies.len() == 1,
        "pack must contain one US Zema palette copy at $051E56",
    )?;
    let copy = copies[0];
    let words: Vec<_> = array(&copy["words_hex"])?
        .iter()
        .map(|v| {
            v.as_str()
                .and_then(|s| u64::from_str_radix(s.trim_start_matches("0x"), 16).ok())
                .ok_or_else(|| "invalid palette word".to_owned())
        })
        .collect::<Result<_>>()?;
    let cram = array(&restored["cram"]["words"])?;
    require(
        words.len() == 16
            && cram.len() == 64
            && restored["cram"]["live"] == true
            && cram[48..]
                .iter()
                .map(number)
                .eq(words.iter().copied().map(Some)),
        "restored Zema CRAM line 3 differs from extracted palette copy",
    )?;
    let mut targets = BTreeMap::new();
    for target in array(&copy["affects"]["npc_sheets"])? {
        let index = number(&target["npc_index"]).ok_or("invalid replacement resident index")?;
        let sheet = target["to"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("invalid replacement sheet")?;
        require(
            targets.insert(index, sheet).is_none(),
            "duplicate replacement resident index",
        )?;
    }
    require(
        targets.keys().copied().collect::<BTreeSet<_>>() == active,
        "replacement mapping must cover all seven active residents",
    )?;
    let mut sheets = BTreeMap::new();
    for sheet in array(&restored["npc_sheets"])? {
        let index = number(&sheet["index"]).ok_or("invalid captured resident index")?;
        require(
            sheets.insert(index, sheet["sheet"].as_str()).is_none(),
            "duplicate captured resident index",
        )?;
    }
    require(
        sheets.keys().copied().collect::<BTreeSet<_>>() == active,
        "captured sheets must cover exactly the seven active residents",
    )?;
    for (index, target) in &targets {
        require(
            sheets.get(index) == Some(&Some(*target)),
            "resident has not taken its restored palette sheet",
        )?;
    }
    captures.push(ZemaCapture {
        label: "zema-restored".to_owned(),
        path: capture(r, "zema-restored")?.to_owned(),
    });
    Ok(ZemaStateVerdict {
        pass: true,
        pages: PAGE_COUNT,
        resident_sheets: RESIDENT_COUNT,
        palette_copy: PALETTE_COPY_ADDRESS,
        cram_line: CRAM_LINE,
        frames,
        captures,
    })
}

/// Decode every capture through [`psiv_compare::read_rgb`] and require the
/// rendered 1280x800 viewport size.
pub fn verify_captures(captures: &[ZemaCapture]) -> Result<()> {
    for capture in captures {
        let path = Path::new(&capture.path);
        let bytes = std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
        let image = read_rgb(&bytes).map_err(|error| format!("{}: {error}", capture.label))?;
        require(
            (image.width, image.height) == EXPECTED_VIEWPORT,
            &format!("{}: expected a 1280x800 rendered capture", capture.label),
        )?;
    }
    Ok(())
}

/// Validate Zema recorded state against `pack/maps/024_Zema.json` and decode
/// every referenced capture as a 1280x800 PNG.
pub fn verify(native: &Value, pack: &Path) -> Result<ZemaVerdict> {
    let map_path = pack.join(MAP_RELATIVE_PATH);
    let map_bytes =
        std::fs::read(&map_path).map_err(|error| format!("{}: {error}", map_path.display()))?;
    let map: Value = serde_json::from_slice(&map_bytes)
        .map_err(|error| format!("{}: {error}", map_path.display()))?;
    let state = verify_state(native, &map)?;
    verify_captures(&state.captures)?;
    Ok(verdict(state))
}

fn verdict(state: ZemaStateVerdict) -> ZemaVerdict {
    ZemaVerdict {
        pass: state.pass,
        pages: state.pages,
        resident_sheets: state.resident_sheets,
        palette_copy: state.palette_copy,
        cram_line: state.cram_line,
        frames: state.frames,
    }
}

/// Read `directory/native.json` and verify Zema state and captures against
/// `pack`.
pub fn verify_directory(directory: &Path, pack: &Path) -> Result<ZemaVerdict> {
    let native_path = directory.join("native.json");
    let native_bytes = std::fs::read(&native_path)
        .map_err(|error| format!("{}: {error}", native_path.display()))?;
    let native: Value = serde_json::from_slice(&native_bytes)
        .map_err(|error| format!("{}: {error}", native_path.display()))?;
    verify(&native, pack)
}

/// Verify `directory` against `pack` and write `zema-presentation.json` for
/// both pass and fail verdicts, matching the standalone presentation contract.
pub fn run_directory(directory: &Path, pack: &Path) -> Result<(ZemaReport, PathBuf)> {
    publish(directory, verify_directory(directory, pack))
}

/// Check the Zema observations from a verified Bevy tape against its
/// fingerprinted runtime pack and decoded native-size images.
///
/// # Errors
/// Return an error if the verdict file cannot be published. As for Godot,
/// invalid state or missing capture evidence yields a failing report.
pub fn run_bevy_directory(directory: &Path, pack: &Path) -> Result<(ZemaReport, PathBuf)> {
    let root = crate::tape::bevy::presentations::open_replay(directory)?;
    let result = verify_bevy(&root, pack);
    root.check()?;
    publish(&root.path, result)
}

fn verify_bevy(directory: &crate::tape::bevy::Directory, pack: &Path) -> Result<ZemaVerdict> {
    let shots = crate::tape::bevy::presentations::Captures::load(directory)?;
    let map = shots.map(pack, MAP_RELATIVE_PATH)?;
    let state = verify_state(&shots.native, &map)?;
    for capture in &state.captures {
        require(
            shots.images.contains_key(&capture.label),
            &format!("missing verified image for {}", capture.label),
        )?;
    }
    Ok(verdict(state))
}

fn publish(directory: &Path, result: Result<ZemaVerdict>) -> Result<(ZemaReport, PathBuf)> {
    let report = match result {
        Ok(verdict) => ZemaReport::Pass(verdict),
        Err(error) => ZemaReport::Fail { pass: false, error },
    };
    let body = serde_json::to_string_pretty(&report).map_err(|error| error.to_string())?;
    let output = crate::certification::provenance::write_json_in_existing_dir(
        directory,
        OUTPUT_FILE,
        &(body + "\n"),
    )?;
    Ok((report, output))
}
