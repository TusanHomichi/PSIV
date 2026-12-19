//! Running `psiv_oracle`, and reading what its two CSVs hold.
//!
//! Direct port of `oracle/force/runs.py`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use sha2::{Digest, Sha256};

use super::errors::ForceError;
use crate::checks::{Row, load};
use crate::host_binary::{
    DEFAULT_CORE_REL, DEFAULT_RAM_MAP_REL, DEFAULT_ROM_NAME, HostConfig, ensure, repo_root,
};
use crate::paths::join_rel;

/// Repository-relative default path of the first-battle base tape.
pub const DEFAULT_TAPE_REL: &str = "oracle/tapes/07_first_battle.tape";
/// Repository-relative default path of the runtime pack directory.
pub const DEFAULT_DATA_DIR_REL: &str = "runtime-pack";
/// Repository-relative default path of `oracle/ram_map.json`.
pub const DEFAULT_RAM_MAP_JSON_REL: &str = "oracle/ram_map.json";
/// Repository-relative default path of `oracle/ram_map.tsv`.
pub const DEFAULT_RAM_MAP_TSV_REL: &str = DEFAULT_RAM_MAP_REL;

/// The groups every capture logs (`core,battle,bhit,enemy,chars,rng,vehicle,bcmd`).
pub const GROUPS: &str = "core,battle,bhit,enemy,chars,rng,vehicle,bcmd";

/// Result of one oracle host invocation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    pub log: PathBuf,
    pub trace: PathBuf,
    pub stderr: String,
    pub status: i32,
}

/// Optional per-run overrides (`--map`, `--groups`, `--dump-ram`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunOptions {
    pub ram_map: Option<PathBuf>,
    pub groups: Option<String>,
    pub dump_ram: Option<(i64, PathBuf)>,
}

/// Parameters for one oracle host run.
#[derive(Clone, Debug)]
pub struct OracleRequest {
    pub tape: PathBuf,
    pub out_dir: PathBuf,
    pub stem: String,
    pub patches: Vec<String>,
    pub groups: String,
    pub ram_map: PathBuf,
    pub dump_ram: Option<(i64, PathBuf)>,
}

/// Abstraction for executing `psiv_oracle` (swappable in tests).
pub trait OracleRunner: Sync {
    fn run(&self, request: &OracleRequest) -> Result<Run, ForceError>;
}

/// Default runner that ensures the host binary and executes it directly.
#[derive(Clone, Debug, Default)]
pub struct ProcessOracleRunner {
    pub repo_root: Option<PathBuf>,
}

impl ProcessOracleRunner {
    #[must_use]
    pub fn new(repo_root: Option<PathBuf>) -> Self {
        Self { repo_root }
    }
}

impl OracleRunner for ProcessOracleRunner {
    fn run(&self, request: &OracleRequest) -> Result<Run, ForceError> {
        fs::create_dir_all(&request.out_dir).map_err(|err| {
            ForceError(format!(
                "creating output directory {}: {err}",
                request.out_dir.display()
            ))
        })?;
        let root = self.repo_root.clone().unwrap_or_else(repo_root);
        let config = HostConfig::for_repo(&root);
        let host = ensure(&config).map_err(|err| ForceError(err.to_string()))?;
        let core = join_rel(&root, DEFAULT_CORE_REL);
        let rom = join_rel(&root, DEFAULT_ROM_NAME);
        let log = request.out_dir.join(format!("{}.csv", request.stem));
        let trace = request.out_dir.join(format!("{}_rolls.csv", request.stem));

        let mut cmd = Command::new(host.path());
        cmd.arg("--core")
            .arg(&core)
            .arg("--rom")
            .arg(&rom)
            .arg("--map")
            .arg(&request.ram_map)
            .arg("--tape")
            .arg(&request.tape)
            .arg("--groups")
            .arg(&request.groups)
            .arg("--rng-trace")
            .arg(&trace)
            .arg("--out")
            .arg(&log);
        for spec in &request.patches {
            cmd.arg("--ram-patch").arg(spec);
        }
        if let Some((frame, ref path)) = request.dump_ram {
            cmd.arg("--dump-ram")
                .arg(format!("{frame}:{}", path.display()));
        }
        let output = cmd
            .output()
            .map_err(|err| ForceError(format!("running {}: {err}", host.path().display())))?;
        Ok(Run {
            log,
            trace,
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            status: output.status.code().unwrap_or(-1),
        })
    }
}

/// Lowercase hex SHA-256 of raw bytes.
#[must_use]
pub fn sha256_bytes(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Lowercase hex SHA-256 of a file's bytes.
pub fn sha256(path: &Path) -> Result<String, ForceError> {
    let bytes =
        fs::read(path).map_err(|err| ForceError(format!("reading {}: {err}", path.display())))?;
    Ok(sha256_bytes(&bytes))
}

/// Read UTF-8 text normalizing CRLF to LF for portable hashes and diffs.
pub fn read_text_lf(path: &Path) -> Result<String, ForceError> {
    let text = fs::read_to_string(path)
        .map_err(|err| ForceError(format!("reading {}: {err}", path.display())))?;
    Ok(if text.contains("\r\n") {
        text.replace("\r\n", "\n")
    } else {
        text
    })
}

/// Read a CSV file skipping `#` comment lines.
pub fn read_rows(path: &Path) -> Result<Vec<Row>, ForceError> {
    load(path).map_err(ForceError)
}

/// Index rows by decimal `frame`.
pub fn by_frame(rows: &[Row]) -> Result<BTreeMap<i64, &Row>, ForceError> {
    let mut out = BTreeMap::new();
    for row in rows {
        let raw = row
            .get("frame")
            .ok_or_else(|| ForceError("CSV row missing 'frame' column".to_owned()))?;
        let frame = raw
            .trim()
            .parse::<i64>()
            .map_err(|err| ForceError(format!("invalid frame number {raw:?}: {err}")))?;
        out.insert(frame, row);
    }
    Ok(out)
}

/// The first contiguous run of `Game_Mode_Index` `$10`/`$14` frames.
#[must_use]
pub fn battle_window(rows: &[Row]) -> Option<(i64, i64)> {
    let mut first: Option<i64> = None;
    let mut end: i64 = 0;
    for row in rows {
        let mode = row.get("game_mode").map(String::as_str).unwrap_or("");
        if mode != "0010" && mode != "0014" {
            continue;
        }
        let Ok(frame) = row
            .get("frame")
            .map(String::as_str)
            .unwrap_or("")
            .trim()
            .parse::<i64>()
        else {
            continue;
        };
        match first {
            None => {
                first = Some(frame);
                end = frame;
            }
            Some(_) if frame == end + 1 => {
                end = frame;
            }
            Some(start) => return Some((start, end)),
        }
    }
    first.map(|start| (start, end))
}

/// Parse `rng_seed` column as hexadecimal `u32`.
pub fn seed_of(row: &Row) -> Result<u32, ForceError> {
    let raw = row
        .get("rng_seed")
        .ok_or_else(|| ForceError("missing column 'rng_seed'".to_owned()))?;
    let trimmed = raw.trim();
    let digits = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    u32::from_str_radix(digits, 16)
        .map_err(|err| ForceError(format!("invalid hex rng_seed value {raw:?}: {err}")))
}

/// One fighter's HP as the cartridge stores it: a signed 16-bit word.
pub fn hp_of(row: &Row, column: &str) -> Result<i64, ForceError> {
    let raw = row
        .get(column)
        .ok_or_else(|| ForceError(format!("missing column {column:?}")))?;
    let value = raw
        .trim()
        .parse::<i64>()
        .map_err(|err| ForceError(format!("invalid integer {column} value {raw:?}: {err}")))?;
    Ok(if value > 0x7FFF {
        value - 0x1_0000
    } else {
        value
    })
}
