//! Measure the cartridge's cutscene-return field reload, one map at a time.
//!
//! Ported from the retired Python `reload_frames` module.
//!
//! `FieldRoutine_Cutscene` (`ps4.asm:120739-120758`) answers a zero return with
//! `bset #2, Map_Load_Flags` and `GameMode_LoadFieldMap` (mode 8). The frames
//! that mode spends - object-less map load, `Pal_FadeIn` - are
//! CPU/decompression work, so they differ per map. This runs the oracle host
//! over tape 35's field prefix: frame 7000 loads the map (mode 8), frame 7200
//! puts the field in Events with `Event_Index = $8000` (`Event_NoEvent`, an
//! immediate zero return), and the rows the log spends in mode 8 are the
//! reload.

mod cli;

pub use cli::{ReloadCli, emit_rust, merge_receipts, parse_args, run_cli, run_with, write_table};

use std::collections::HashMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::host_binary::{
    DEFAULT_CORE_REL, DEFAULT_RAM_MAP_REL, DEFAULT_ROM_NAME, HostBinary, HostConfig, ensure,
};

pub const DEFAULT_PACK_REL: &str = "runtime-pack";
pub const DEFAULT_OUT_REL: &str = "build/s8-reload/oracle";
/// Ship-menu certification tape (`oracle/tapes/35_ship_destination_menu.tape`).
pub const SHIP_MENU_TAPE_REL: &str = "oracle/tapes/35_ship_destination_menu.tape";
/// Frame the fixture reloads the map, and the frame it fires the cutscene.
pub const LOAD_FRAME: u64 = 7000;
pub const CUTSCENE_FRAME: u64 = 7200;
/// Tape 35's prefix ends at 7400; the closing speak and flight are not used.
pub const TAPE_TAIL_LINES: usize = 2;
pub const EXTRA_FRAMES: u64 = 300;
pub const SAVED_SOUND: &str = "FFFFECEC";
/// Rows of the three organic captures that took the load's music branch (the
/// saved word differed going in), which the table pins over the fixture's own
/// B column: the principal's end on `$14` (tape 07, 55) and the two flight
/// landings (tape 35, `$18D` 52 and `$BF` 42).
pub const ORGANIC_MUSIC_TAKEN: &[(u16, u16)] = &[(0x14, 55), (0x18D, 52), (0xBF, 42)];
pub const MODE_LOAD_FIELD_MAP: u16 = 8;

pub const BEGIN_GENERATED_ROWS: &str = "// BEGIN GENERATED: cargo run --locked --quiet --manifest-path rust/Cargo.toml -p psiv-oracle -- reload-frames --write-table <this file>";
pub const END_GENERATED_ROWS: &str = "// END GENERATED\n";
pub const BEGIN_GENERATED_PROXY: &str = "// BEGIN GENERATED PROXY\n";
pub const END_GENERATED_PROXY: &str = "// END GENERATED PROXY";

pub(crate) const USAGE: &str = "\
usage:
  psiv-oracle reload-frames [options]

options:
  --maps [IDS...]      map ids (hex or decimal; default: every pack map)
  --out DIR            output directory for receipts and table.json (default: build/s8-reload/oracle)
  --jobs N             parallel worker threads (default: 2)
  --retry-failures     rerun maps recorded as failures in --out/table.json and merge
  --emit-rust PATH     print the table rows of a result JSON without provisioning the host
  --write-table PATH   rewrite the generated regions of field_reload.rs from --out/table.json
  --repo-root DIR      repository root (default: auto-detected)
  --pack DIR           runtime-pack directory (default: <repo-root>/runtime-pack)
  --core PATH          libretro core path relative to repo root (default: oracle/core/genesis_plus_gx_libretro.so)
  --rom PATH           ROM path relative to repo root (default: Phantasy Star IV (USA).md)
  --ram-map PATH       RAM map TSV path relative to repo root (default: oracle/ram_map.tsv)
  --tape PATH          source tape path relative to repo root (default: oracle/tapes/35_ship_destination_menu.tape)
  -h, --help           show this help text";

/// Paths and defaults for a reload measurement run.
#[derive(Clone, Debug)]
pub struct ReloadConfig {
    pub repo_root: PathBuf,
    pub pack_dir: PathBuf,
    pub core_rel: PathBuf,
    pub rom_rel: PathBuf,
    pub ram_map_rel: PathBuf,
    pub source_tape_rel: PathBuf,
}

/// Join `rel` onto `base` component-by-component so verbatim Windows paths
/// (`\\?\...`) never inherit `/` separators or unresolved `..` segments.
pub(crate) fn join_rel(base: &Path, rel: impl AsRef<Path>) -> PathBuf {
    let rel = rel.as_ref();
    if rel.is_absolute() {
        return rel.to_path_buf();
    }
    let mut out = base.to_path_buf();
    for component in rel.components() {
        match component {
            Component::Normal(part) => out.push(part),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::RootDir | Component::Prefix(_) => return rel.to_path_buf(),
        }
    }
    out
}

impl ReloadConfig {
    /// Default configuration rooted at `root`.
    #[must_use]
    pub fn for_repo(root: impl AsRef<Path>) -> Self {
        let root = root.as_ref().to_path_buf();
        Self {
            pack_dir: join_rel(&root, DEFAULT_PACK_REL),
            core_rel: PathBuf::from(DEFAULT_CORE_REL),
            rom_rel: PathBuf::from(DEFAULT_ROM_NAME),
            ram_map_rel: PathBuf::from(DEFAULT_RAM_MAP_REL),
            source_tape_rel: PathBuf::from(SHIP_MENU_TAPE_REL),
            repo_root: root,
        }
    }
}

/// Output captured from one oracle host invocation.
#[derive(Clone, Debug)]
pub struct CommandOutput {
    pub status_code: i32,
    pub stdout: Vec<u8>,
}

/// Abstraction for executing the oracle host (swappable in tests).
pub trait CommandRunner: Sync {
    fn run(&self, program: &Path, args: &[String], cwd: &Path) -> Result<CommandOutput, String>;
}

/// Default runner spawning `std::process::Command` with combined stdout/stderr.
pub struct ProcessRunner;

impl CommandRunner for ProcessRunner {
    fn run(&self, program: &Path, args: &[String], cwd: &Path) -> Result<CommandOutput, String> {
        let output = Command::new(program)
            .args(args)
            .current_dir(cwd)
            .output()
            .map_err(|err| format!("spawning {}: {err}", program.display()))?;
        let mut combined = output.stdout;
        combined.extend_from_slice(&output.stderr);
        let status_code = output.status.code().unwrap_or(-1);
        Ok(CommandOutput {
            status_code,
            stdout: combined,
        })
    }
}

/// Resolved host executable and build id returned once on the main thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedHost {
    pub path: PathBuf,
    pub build_id: String,
}

impl From<HostBinary> for ResolvedHost {
    fn from(host: HostBinary) -> Self {
        Self {
            path: host.path().to_path_buf(),
            build_id: host.build_id().as_str().to_owned(),
        }
    }
}

/// Abstraction for provisioning the oracle host on the main thread.
pub trait HostProvider {
    fn ensure(&self, repo_root: &Path) -> Result<ResolvedHost, String>;
}

/// Default host provider calling [`ensure`] with [`HostConfig::for_repo`].
pub struct DefaultHostProvider;

impl HostProvider for DefaultHostProvider {
    fn ensure(&self, repo_root: &Path) -> Result<ResolvedHost, String> {
        ensure(&HostConfig::for_repo(repo_root))
            .map(ResolvedHost::from)
            .map_err(|err| err.to_string())
    }
}

/// Cache SHA-256 digests keyed by `(canonical_path, size, mtime_nanos)`.
#[derive(Default)]
pub struct HashCache {
    entries: Mutex<HashMap<(PathBuf, u64, u128), String>>,
}

impl HashCache {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn sha256(&self, path: &Path) -> Result<String, String> {
        let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let meta = fs::metadata(path).map_err(|err| format!("stat {}: {err}", path.display()))?;
        let size = meta.len();
        let mtime_ns = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos());
        let key = (canonical, size, mtime_ns);
        {
            let guard = self
                .entries
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(cached) = guard.get(&key) {
                return Ok(cached.clone());
            }
        }
        let bytes = fs::read(path).map_err(|err| format!("reading {}: {err}", path.display()))?;
        let digest = Sha256::digest(&bytes);
        let mut hex = String::with_capacity(64);
        for byte in digest {
            hex.push_str(&format!("{byte:02x}"));
        }
        let mut guard = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.insert(key, hex.clone());
        Ok(hex)
    }
}

/// Parameters for one forced reload attempt.
#[derive(Clone, Debug)]
pub struct RunOneParams<'a> {
    pub map_id: u16,
    pub saved: u8,
    pub tape: &'a Path,
    pub out: &'a Path,
    pub bits: u8,
    pub at: Option<(i32, i32)>,
    pub first_load: bool,
    pub host: &'a Path,
}

pub(crate) fn organic_music_taken(map_id: u16) -> Option<u16> {
    ORGANIC_MUSIC_TAKEN
        .iter()
        .find(|&&(id, _)| id == map_id)
        .map(|&(_, rows)| rows)
}

/// Write tape 35 without its closing Speak and flight, plus idle frames.
pub fn reload_tape(config: &ReloadConfig, directory: &Path) -> Result<PathBuf, String> {
    let source = join_rel(&config.repo_root, &config.source_tape_rel);
    let text = fs::read_to_string(&source)
        .map_err(|err| format!("reading {}: {err}", source.display()))?;
    let mut kept: Vec<String> = text
        .lines()
        .filter(|line| !line.trim().is_empty() && !line.starts_with('#'))
        .map(str::to_owned)
        .collect();
    let keep_len = kept.len().saturating_sub(TAPE_TAIL_LINES);
    kept.truncate(keep_len);
    kept.push(format!("{EXTRA_FRAMES} . after"));
    let path = directory.join("reload.tape");
    let mut out = kept.join("\n");
    out.push('\n');
    fs::write(&path, out).map_err(|err| format!("writing {}: {err}", path.display()))?;
    Ok(path)
}

fn read_manifest(pack_dir: &Path) -> Result<Value, String> {
    let path = pack_dir.join("manifest.json");
    let text =
        fs::read_to_string(&path).map_err(|err| format!("reading {}: {err}", path.display()))?;
    serde_json::from_str(&text).map_err(|err| format!("parsing {}: {err}", path.display()))
}

/// Return the raw music id for `map_id` from `runtime-pack`.
pub fn raw_music(pack_dir: &Path, map_id: u16) -> Result<u8, String> {
    let manifest = read_manifest(pack_dir)?;
    let maps = manifest
        .get("maps")
        .and_then(Value::as_array)
        .ok_or_else(|| "manifest missing 'maps' array".to_owned())?;
    for entry in maps {
        if entry.get("id").and_then(Value::as_u64) == Some(u64::from(map_id)) {
            let rel = entry
                .get("json")
                .and_then(Value::as_str)
                .ok_or_else(|| format!("map {map_id:#x} missing json path"))?;
            let map_path = pack_dir.join(rel);
            let text = fs::read_to_string(&map_path)
                .map_err(|err| format!("reading {}: {err}", map_path.display()))?;
            let record: Value = serde_json::from_str(&text)
                .map_err(|err| format!("parsing {}: {err}", map_path.display()))?;
            let id = record
                .get("music")
                .and_then(|m| m.get("id"))
                .and_then(Value::as_u64)
                .ok_or_else(|| format!("map {map_id:#x} missing music.id"))?;
            return u8::try_from(id)
                .map_err(|_| format!("map {map_id:#x} music.id {id} out of u8 range"));
        }
    }
    Err(format!("map {map_id:#x} is not in the pack"))
}

/// Sorted list of every map id in `runtime-pack/manifest.json`.
pub fn pack_maps(pack_dir: &Path) -> Result<Vec<u16>, String> {
    let manifest = read_manifest(pack_dir)?;
    let maps = manifest
        .get("maps")
        .and_then(Value::as_array)
        .ok_or_else(|| "manifest missing 'maps' array".to_owned())?;
    let mut ids = Vec::with_capacity(maps.len());
    for entry in maps {
        let id = entry
            .get("id")
            .and_then(Value::as_u64)
            .ok_or_else(|| "manifest map entry missing numeric id".to_owned())?;
        ids.push(u16::try_from(id).map_err(|_| format!("map id {id} out of u16 range"))?);
    }
    ids.sort_unstable();
    Ok(ids)
}

/// Walkable cells spread over the map, to retry a load that fired an event.
pub fn candidate_cells(
    pack_dir: &Path,
    map_id: u16,
    count: usize,
) -> Result<Vec<(i32, i32)>, String> {
    let manifest = read_manifest(pack_dir)?;
    let maps = manifest
        .get("maps")
        .and_then(Value::as_array)
        .ok_or_else(|| "manifest missing 'maps' array".to_owned())?;
    let entry = maps
        .iter()
        .find(|e| e.get("id").and_then(Value::as_u64) == Some(u64::from(map_id)))
        .ok_or_else(|| format!("map {map_id:#x} is not in the pack"))?;
    let rel = entry
        .get("json")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("map {map_id:#x} missing json path"))?;
    let map_path = pack_dir.join(rel);
    let text = fs::read_to_string(&map_path)
        .map_err(|err| format!("reading {}: {err}", map_path.display()))?;
    let record: Value = serde_json::from_str(&text)
        .map_err(|err| format!("parsing {}: {err}", map_path.display()))?;
    let collision = record
        .get("collision")
        .ok_or_else(|| format!("map {map_id:#x} missing collision"))?;
    let grid = collision
        .get("grid")
        .or_else(|| collision.get("rows"))
        .and_then(Value::as_array)
        .ok_or_else(|| format!("map {map_id:#x} missing collision grid/rows"))?;
    let mut cells = Vec::new();
    for (y, row) in grid.iter().enumerate() {
        let Some(cols) = row.as_array() else {
            continue;
        };
        for (x, code) in cols.iter().enumerate() {
            if code.as_i64() == Some(0) {
                cells.push((x as i32, y as i32));
            }
        }
    }
    let step = (cells.len() / count.max(1)).max(1);
    Ok(cells.into_iter().step_by(step).take(count).collect())
}

/// Count rows spent in mode 8 starting from frame `since`.
pub fn reload_rows(log_rows: &[(u64, u16)], since: u64) -> Result<u16, String> {
    let mut rows: u16 = 0;
    for &(frame, game_mode) in log_rows {
        if frame < since {
            continue;
        }
        if game_mode == MODE_LOAD_FIELD_MAP {
            rows = rows.saturating_add(1);
        } else if rows > 0 {
            return Ok(rows);
        }
    }
    Err("the fixture never reached the reload, or never left it".to_owned())
}

/// Parse an oracle `frames.csv` log and count rows spent in mode 8 from `since`.
pub fn reload_rows_from_csv(csv_text: &str, since: u64) -> Result<u16, String> {
    let mut lines = csv_text.lines().filter(|line| !line.starts_with('#'));
    let header_line = lines
        .next()
        .ok_or_else(|| "frames.csv is missing a header row".to_owned())?;
    let headers: Vec<&str> = header_line.split(',').map(str::trim).collect();
    let frame_idx = headers
        .iter()
        .position(|&h| h == "frame")
        .ok_or_else(|| "frames.csv missing 'frame' column".to_owned())?;
    let mode_idx = headers
        .iter()
        .position(|&h| h == "game_mode")
        .ok_or_else(|| "frames.csv missing 'game_mode' column".to_owned())?;
    let mut rows = Vec::new();
    for line in lines {
        if line.trim().is_empty() {
            continue;
        }
        let cols: Vec<&str> = line.split(',').collect();
        let frame_str = cols
            .get(frame_idx)
            .ok_or_else(|| "frames.csv row missing frame column".to_owned())?
            .trim();
        let mode_str = cols
            .get(mode_idx)
            .ok_or_else(|| "frames.csv row missing game_mode column".to_owned())?
            .trim();
        let frame = frame_str
            .parse::<u64>()
            .map_err(|_| format!("invalid frame number {frame_str:?}"))?;
        let mode_hex = mode_str
            .strip_prefix("0x")
            .or_else(|| mode_str.strip_prefix("0X"))
            .unwrap_or(mode_str);
        let game_mode = u16::from_str_radix(mode_hex, 16)
            .map_err(|_| format!("invalid game_mode hex {mode_str:?}"))?;
        rows.push((frame, game_mode));
    }
    reload_rows(&rows, since)
}

fn attempt_dir(out_dir: &Path, stem: &str) -> Result<PathBuf, String> {
    let base = fs::canonicalize(out_dir)
        .unwrap_or_else(|_| std::path::absolute(out_dir).unwrap_or_else(|_| out_dir.to_path_buf()));
    for suffix in 0u32..1000 {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let name = if suffix == 0 {
            format!("{stem}_{nanos}")
        } else {
            format!("{stem}_{nanos}_{suffix}")
        };
        let candidate = base.join(name);
        match fs::create_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(format!(
                    "creating attempt directory {}: {err}",
                    candidate.display()
                ));
            }
        }
    }
    Err(format!(
        "could not allocate unique attempt directory under {}",
        base.display()
    ))
}

fn last_n_chars(s: &str, max_chars: usize) -> &str {
    if s.len() <= max_chars {
        return s;
    }
    let mut start = s.len() - max_chars;
    while !s.is_char_boundary(start) {
        start += 1;
    }
    &s[start..]
}

/// Errors produced by [`run_one`] distinguishing missing CSV / host failure / missing reload.
#[derive(Clone, Debug)]
pub enum RunOneError {
    NoReload(String),
    Io(String),
    HostFailed(String),
}

impl std::fmt::Display for RunOneError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoReload(msg) | Self::Io(msg) | Self::HostFailed(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for RunOneError {}

/// Run one reload measurement, retaining its tape, CSV, stdout, and receipt.
pub fn run_one(
    config: &ReloadConfig,
    params: &RunOneParams<'_>,
    runner: &dyn CommandRunner,
    cache: &HashCache,
) -> Result<u16, RunOneError> {
    let host = fs::canonicalize(params.host).map_err(|e| RunOneError::Io(e.to_string()))?;
    let cell = match params.at {
        None => "default".to_owned(),
        Some((x, y)) => format!("x{x}_y{y}"),
    };
    let kind = if params.first_load { "first" } else { "reload" };
    let stem = format!(
        "m{:03X}_s{:02X}_b{:02X}_{cell}_{kind}",
        params.map_id, params.saved, params.bits
    );
    let attempt = attempt_dir(params.out, &stem).map_err(RunOneError::Io)?;
    let log = attempt.join("frames.csv");
    let retained_tape = attempt.join("input.tape");
    let tape_bytes = fs::read(params.tape)
        .map_err(|err| RunOneError::Io(format!("reading {}: {err}", params.tape.display())))?;
    fs::write(&retained_tape, tape_bytes)
        .map_err(|err| RunOneError::Io(format!("writing {}: {err}", retained_tape.display())))?;

    let mut patches = vec![
        format!("{LOAD_FRAME}:FFFFEC28:{:04X}", params.map_id),
        format!("{LOAD_FRAME}:FFFFEC2A:0000"),
        format!("{LOAD_FRAME}:FFFFEC4E:02"),
        format!("{LOAD_FRAME}:FFFFEF00:0008"),
        format!("{LOAD_FRAME}:FFFFF101:80"),
        format!("{}:{SAVED_SOUND}:{:02X}", CUTSCENE_FRAME - 1, params.saved),
        format!("{CUTSCENE_FRAME}:FFFFECA8:8000"),
        format!("{CUTSCENE_FRAME}:FFFFEC20:000C"),
    ];
    if params.first_load {
        patches.push(format!(
            "{}:{SAVED_SOUND}:{:02X}",
            LOAD_FRAME - 1,
            params.saved
        ));
    }
    if let Some((x, y)) = params.at {
        patches.push(format!("{LOAD_FRAME}:FFFFF406:{:04X}", (x * 16) as u16));
        patches.push(format!("{LOAD_FRAME}:FFFFF408:{:04X}", (y * 16) as u16));
    }
    if params.bits != 0 {
        patches.push(format!(
            "{}:FFFFEC4E:{:02X}",
            CUTSCENE_FRAME - 1,
            params.bits
        ));
    }

    let mut args = vec![
        "--core".to_owned(),
        config.core_rel.to_string_lossy().into_owned(),
        "--rom".to_owned(),
        config.rom_rel.to_string_lossy().into_owned(),
        "--map".to_owned(),
        config.ram_map_rel.to_string_lossy().into_owned(),
        "--tape".to_owned(),
        retained_tape.to_string_lossy().into_owned(),
        "--groups".to_owned(),
        "core".to_owned(),
        "--out".to_owned(),
        log.to_string_lossy().into_owned(),
    ];
    for patch in &patches {
        args.push("--ram-patch".to_owned());
        args.push(patch.clone());
    }

    let mut full_command = Vec::with_capacity(args.len() + 1);
    full_command.push(host.to_string_lossy().into_owned());
    full_command.extend(args.iter().cloned());

    let inputs = [
        ("rom", join_rel(&config.repo_root, &config.rom_rel)),
        ("core", join_rel(&config.repo_root, &config.core_rel)),
        ("pack_manifest", config.pack_dir.join("manifest.json")),
        ("tape", retained_tape.clone()),
        ("ram_map", join_rel(&config.repo_root, &config.ram_map_rel)),
        ("host", host.clone()),
    ];
    let mut hashes = serde_json::Map::new();
    for (name, path) in inputs {
        let digest = cache.sha256(&path).map_err(RunOneError::Io)?;
        hashes.insert(name.to_owned(), Value::String(digest));
    }

    let started = Instant::now();
    let done = runner
        .run(&host, &args, &config.repo_root)
        .map_err(RunOneError::HostFailed)?;
    let elapsed = started.elapsed().as_secs_f64();

    fs::write(attempt.join("stdout.log"), &done.stdout)
        .map_err(|err| RunOneError::Io(format!("writing stdout.log: {err}")))?;
    let receipt = json!({
        "command": full_command,
        "cwd": config.repo_root.to_string_lossy(),
        "input_sha256": Value::Object(hashes),
        "exit_status": done.status_code,
        "elapsed_seconds": elapsed,
        "measurement": if params.first_load { "forced_first_load_proxy" } else { "forced_cutscene_return" },
    });
    let mut receipt_text =
        serde_json::to_string_pretty(&receipt).map_err(|err| RunOneError::Io(err.to_string()))?;
    receipt_text.push('\n');
    fs::write(attempt.join("receipt.json"), receipt_text)
        .map_err(|err| RunOneError::Io(format!("writing receipt.json: {err}")))?;

    if done.status_code != 0 {
        let decoded = String::from_utf8_lossy(&done.stdout);
        return Err(RunOneError::HostFailed(format!(
            "oracle exited {}: {}",
            done.status_code,
            last_n_chars(&decoded, 400)
        )));
    }

    let csv_text = fs::read_to_string(&log)
        .map_err(|err| RunOneError::Io(format!("reading {}: {err}", log.display())))?;
    let since = if params.first_load {
        LOAD_FRAME
    } else {
        CUTSCENE_FRAME
    };
    reload_rows_from_csv(&csv_text, since).map_err(RunOneError::NoReload)
}

/// Measure one map (trying default position, walkable cells, then first-load proxy).
pub fn measure_map(
    config: &ReloadConfig,
    map_id: u16,
    tape: &Path,
    out: &Path,
    host: &Path,
    runner: &dyn CommandRunner,
    cache: &HashCache,
) -> Result<Value, String> {
    let music = raw_music(&config.pack_dir, map_id)?;
    let mut tried: Vec<Option<(i32, i32)>> = vec![None];
    tried.extend(
        candidate_cells(&config.pack_dir, map_id, 12)?
            .into_iter()
            .map(Some),
    );
    for at in tried {
        let a = match run_one(
            config,
            &RunOneParams {
                map_id,
                saved: music,
                tape,
                out,
                bits: 0,
                at,
                first_load: false,
                host,
            },
            runner,
            cache,
        ) {
            Ok(v) => v,
            Err(RunOneError::NoReload(_)) => continue,
            Err(err) => return Err(err.to_string()),
        };
        let b = match run_one(
            config,
            &RunOneParams {
                map_id,
                saved: music.wrapping_add(1),
                tape,
                out,
                bits: 0,
                at,
                first_load: false,
                host,
            },
            runner,
            cache,
        ) {
            Ok(v) => v,
            Err(RunOneError::NoReload(_)) => continue,
            Err(err) => return Err(err.to_string()),
        };
        let mut row = json!({
            "map": map_id,
            "music": music,
            "rows": a,
            "rows_music_written": b,
        });
        if let Some((x, y)) = at {
            row.as_object_mut()
                .expect("row is object")
                .insert("cell".to_owned(), json!([x, y]));
        }
        return Ok(row);
    }

    let a = match run_one(
        config,
        &RunOneParams {
            map_id,
            saved: music,
            tape,
            out,
            bits: 0,
            at: None,
            first_load: true,
            host,
        },
        runner,
        cache,
    ) {
        Ok(v) => v,
        Err(RunOneError::NoReload(_)) => {
            return Err(format!("map {map_id:#x}: no load reached the reload"));
        }
        Err(err) => return Err(err.to_string()),
    };
    let b = match run_one(
        config,
        &RunOneParams {
            map_id,
            saved: music.wrapping_add(1),
            tape,
            out,
            bits: 0,
            at: None,
            first_load: true,
            host,
        },
        runner,
        cache,
    ) {
        Ok(v) => v,
        Err(RunOneError::NoReload(_)) => {
            return Err(format!("map {map_id:#x}: no load reached the reload"));
        }
        Err(err) => return Err(err.to_string()),
    };
    Ok(json!({
        "map": map_id,
        "music": music,
        "rows": a,
        "rows_music_written": b,
        "via": "first_load",
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn join_rel_normalizes_separators_dots_and_preserves_absolute_paths() {
        let base = Path::new("repo").join("root");
        assert_eq!(
            join_rel(&base, "oracle/ram_map.tsv"),
            base.join("oracle").join("ram_map.tsv")
        );
        assert_eq!(
            join_rel(&base, "oracle/./unused/../ram_map.tsv"),
            base.join("oracle").join("ram_map.tsv")
        );
        let abs = std::path::absolute(Path::new("psiv-abs-target")).unwrap();
        assert_eq!(join_rel(&base, &abs), abs);
    }
}
