//! Rust table emission, receipt merging, and CLI runner for `reload-frames`.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use serde_json::{Value, json};

use crate::host_binary::repo_root;

use super::{
    BEGIN_GENERATED_PROXY, BEGIN_GENERATED_ROWS, CommandRunner, DEFAULT_OUT_REL,
    DefaultHostProvider, END_GENERATED_PROXY, END_GENERATED_ROWS, HashCache, HostProvider,
    ProcessRunner, ReloadConfig, USAGE, measure_map, organic_music_taken, pack_maps, reload_tape,
};

/// Format the rows of `field_reload.rs`'s `ROWS`: `(map, rows, rows_music_written)`.
pub fn emit_rust(maps: &[Value]) -> Result<String, String> {
    let mut rows: Vec<(u64, u64, u64)> = Vec::with_capacity(maps.len());
    for entry in maps {
        let map_id = entry
            .get("map")
            .and_then(Value::as_u64)
            .ok_or_else(|| "table row missing numeric 'map'".to_owned())?;
        let plain = entry
            .get("rows")
            .and_then(Value::as_u64)
            .ok_or_else(|| format!("map {map_id:#x} missing numeric 'rows'"))?;
        let music = entry
            .get("rows_music_written")
            .and_then(Value::as_u64)
            .ok_or_else(|| format!("map {map_id:#x} missing numeric 'rows_music_written'"))?;
        rows.push((map_id, plain, music));
    }
    rows.sort_by_key(|&(id, _, _)| id);
    let lines: Vec<String> = rows
        .into_iter()
        .map(|(id, plain, music)| format!("    ({id:#05x}, {plain}, {music}),"))
        .collect();
    Ok(lines.join("\n"))
}

/// Fill the two generated regions of `field_reload.rs` from a receipt.
pub fn write_table(receipt: &Value, path: &Path) -> Result<(), String> {
    let mut text =
        fs::read_to_string(path).map_err(|err| format!("reading {}: {err}", path.display()))?;
    let maps = receipt
        .get("maps")
        .and_then(Value::as_array)
        .ok_or_else(|| "receipt missing 'maps' array".to_owned())?;

    let mut proxies: Vec<u16> = Vec::new();
    let mut overridden: Vec<Value> = Vec::with_capacity(maps.len());
    for entry in maps {
        let map_id = entry
            .get("map")
            .and_then(Value::as_u64)
            .ok_or_else(|| "table row missing numeric 'map'".to_owned())?;
        let map_u16 = u16::try_from(map_id).map_err(|_| format!("map id {map_id} out of u16"))?;
        if entry
            .get("via")
            .is_some_and(|v| !v.is_null() && v.as_str() != Some("") && v.as_bool() != Some(false))
        {
            proxies.push(map_u16);
        }
        let mut copy = entry.clone();
        if let Some(pin) = organic_music_taken(map_u16)
            && let Some(obj) = copy.as_object_mut()
        {
            obj.insert("rows_music_written".to_owned(), json!(pin));
        }
        overridden.push(copy);
    }
    proxies.sort_unstable();

    let rows_body = emit_rust(&overridden)?;
    let proxy_body = proxies
        .into_iter()
        .map(|m| format!("    {m:#05x},"))
        .collect::<Vec<_>>()
        .join("\n");

    for (begin, end, body) in [
        (BEGIN_GENERATED_ROWS, END_GENERATED_ROWS, rows_body),
        (BEGIN_GENERATED_PROXY, END_GENERATED_PROXY, proxy_body),
    ] {
        let (head, rest) = text
            .split_once(begin)
            .ok_or_else(|| format!("missing marker {begin:?} in {}", path.display()))?;
        let (marker, after_marker) = if begin.ends_with('\n') {
            ("", rest)
        } else {
            let nl = rest
                .find('\n')
                .ok_or_else(|| format!("missing newline after {begin:?}"))?;
            (&rest[..=nl], &rest[nl + 1..])
        };
        let end_pos = after_marker
            .find(end)
            .ok_or_else(|| format!("missing end marker {end:?} in {}", path.display()))?;
        let tail = &after_marker[end_pos..];
        text = format!("{head}{begin}{marker}{body}\n    {tail}");
    }

    fs::write(path, text).map_err(|err| format!("writing {}: {err}", path.display()))
}

/// Merge a partial rerun's results and failures into a previous receipt.
#[must_use]
pub fn merge_receipts(
    previous: &Value,
    mut results: Vec<Value>,
    mut failures: Vec<Value>,
) -> (Vec<Value>, Vec<Value>) {
    let mut ran: BTreeSet<u64> = BTreeSet::new();
    for row in results.iter().chain(failures.iter()) {
        if let Some(id) = row.get("map").and_then(Value::as_u64) {
            ran.insert(id);
        }
    }
    let mut merged_maps: Vec<Value> = previous
        .get("maps")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter(|r| {
                    !r.get("map")
                        .and_then(Value::as_u64)
                        .is_some_and(|id| ran.contains(&id))
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    merged_maps.append(&mut results);

    let mut merged_failures: Vec<Value> = previous
        .get("failures")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter(|r| {
                    !r.get("map")
                        .and_then(Value::as_u64)
                        .is_some_and(|id| ran.contains(&id))
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    merged_failures.append(&mut failures);

    (merged_maps, merged_failures)
}

fn parse_map_id(raw: &str) -> Result<u16, String> {
    let trimmed = raw.trim();
    let parsed = if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        u16::from_str_radix(hex, 16)
    } else if let Some(oct) = trimmed
        .strip_prefix("0o")
        .or_else(|| trimmed.strip_prefix("0O"))
    {
        u16::from_str_radix(oct, 8)
    } else if let Some(bin) = trimmed
        .strip_prefix("0b")
        .or_else(|| trimmed.strip_prefix("0B"))
    {
        u16::from_str_radix(bin, 2)
    } else {
        trimmed.parse::<u16>()
    };
    parsed.map_err(|_| format!("invalid map id: {raw:?}"))
}

fn require_value(args: &[String], index: &mut usize, flag: &str) -> Result<String, String> {
    if *index + 1 >= args.len() {
        return Err(format!("missing value for {flag}"));
    }
    *index += 1;
    Ok(args[*index].clone())
}

/// Parsed CLI options for `psiv-oracle reload-frames`.
#[derive(Clone, Debug)]
pub struct ReloadCli {
    pub maps: Option<Vec<u16>>,
    pub out: Option<PathBuf>,
    pub jobs: usize,
    pub retry_failures: bool,
    pub emit_rust: Option<PathBuf>,
    pub write_table: Option<PathBuf>,
    pub repo_root: Option<PathBuf>,
    pub pack: Option<PathBuf>,
    pub core: Option<PathBuf>,
    pub rom: Option<PathBuf>,
    pub ram_map: Option<PathBuf>,
    pub tape: Option<PathBuf>,
    pub help: bool,
}

pub fn parse_args(args: &[String]) -> Result<ReloadCli, String> {
    let mut maps: Option<Vec<u16>> = None;
    let mut out = None;
    let mut jobs = 2usize;
    let mut retry_failures = false;
    let mut emit_rust = None;
    let mut write_table = None;
    let mut repo_root_override = None;
    let mut pack = None;
    let mut core = None;
    let mut rom = None;
    let mut ram_map = None;
    let mut tape = None;
    let mut help = false;

    let mut index = 0;
    while index < args.len() {
        let arg = args[index].as_str();
        match arg {
            "-h" | "--help" => {
                help = true;
            }
            "--maps" => {
                let mut list = Vec::new();
                while index + 1 < args.len() && !args[index + 1].starts_with('-') {
                    index += 1;
                    list.push(parse_map_id(&args[index])?);
                }
                maps = Some(list);
            }
            "--out" => {
                out = Some(PathBuf::from(require_value(args, &mut index, arg)?));
            }
            "--jobs" => {
                let raw = require_value(args, &mut index, arg)?;
                jobs = raw
                    .parse::<usize>()
                    .ok()
                    .filter(|&n| n >= 1)
                    .ok_or_else(|| format!("invalid --jobs value: {raw:?}"))?;
            }
            "--retry-failures" => {
                retry_failures = true;
            }
            "--emit-rust" => {
                emit_rust = Some(PathBuf::from(require_value(args, &mut index, arg)?));
            }
            "--write-table" => {
                write_table = Some(PathBuf::from(require_value(args, &mut index, arg)?));
            }
            "--repo-root" => {
                repo_root_override = Some(PathBuf::from(require_value(args, &mut index, arg)?));
            }
            "--pack" => {
                pack = Some(PathBuf::from(require_value(args, &mut index, arg)?));
            }
            "--core" => {
                core = Some(PathBuf::from(require_value(args, &mut index, arg)?));
            }
            "--rom" => {
                rom = Some(PathBuf::from(require_value(args, &mut index, arg)?));
            }
            "--ram-map" => {
                ram_map = Some(PathBuf::from(require_value(args, &mut index, arg)?));
            }
            "--tape" => {
                tape = Some(PathBuf::from(require_value(args, &mut index, arg)?));
            }
            other => {
                return Err(format!("unknown argument: {other}"));
            }
        }
        index += 1;
    }

    Ok(ReloadCli {
        maps,
        out,
        jobs,
        retry_failures,
        emit_rust,
        write_table,
        repo_root: repo_root_override,
        pack,
        core,
        rom,
        ram_map,
        tape,
        help,
    })
}

/// Run the reload-frames workflow with injected host provider and command runner.
pub fn run_with(
    cli: &ReloadCli,
    host_provider: &dyn HostProvider,
    runner: &dyn CommandRunner,
    stdout: &mut dyn std::io::Write,
) -> Result<i32, String> {
    let root = cli.repo_root.clone().unwrap_or_else(repo_root);
    let mut config = ReloadConfig::for_repo(&root);
    if let Some(pack) = &cli.pack {
        config.pack_dir = pack.clone();
    }
    if let Some(core) = &cli.core {
        config.core_rel = core.clone();
    }
    if let Some(rom) = &cli.rom {
        config.rom_rel = rom.clone();
    }
    if let Some(ram_map) = &cli.ram_map {
        config.ram_map_rel = ram_map.clone();
    }
    if let Some(tape) = &cli.tape {
        config.source_tape_rel = tape.clone();
    }
    let out_dir = cli
        .out
        .clone()
        .unwrap_or_else(|| crate::paths::join_rel(&root, DEFAULT_OUT_REL));

    if let Some(target) = &cli.write_table {
        let table_path = out_dir.join("table.json");
        let text = fs::read_to_string(&table_path)
            .map_err(|err| format!("reading {}: {err}", table_path.display()))?;
        let receipt: Value = serde_json::from_str(&text)
            .map_err(|err| format!("parsing {}: {err}", table_path.display()))?;
        write_table(&receipt, target)?;
        return Ok(0);
    }

    if let Some(result_path) = &cli.emit_rust {
        let text = fs::read_to_string(result_path)
            .map_err(|err| format!("reading {}: {err}", result_path.display()))?;
        let doc: Value = serde_json::from_str(&text)
            .map_err(|err| format!("parsing {}: {err}", result_path.display()))?;
        let maps = doc
            .get("maps")
            .and_then(Value::as_array)
            .ok_or_else(|| format!("{} missing 'maps' array", result_path.display()))?;
        let rendered = emit_rust(maps)?;
        writeln!(stdout, "{rendered}").map_err(|err| format!("writing stdout: {err}"))?;
        return Ok(0);
    }

    let table_path = out_dir.join("table.json");
    let previous: Value = if table_path.is_file() {
        let text = fs::read_to_string(&table_path)
            .map_err(|err| format!("reading {}: {err}", table_path.display()))?;
        serde_json::from_str(&text)
            .map_err(|err| format!("parsing {}: {err}", table_path.display()))?
    } else {
        json!({})
    };

    let maps: Vec<u16> = if cli.retry_failures {
        previous
            .get("failures")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|row| row.get("map").and_then(Value::as_u64))
                    .filter_map(|id| u16::try_from(id).ok())
                    .collect()
            })
            .unwrap_or_default()
    } else if let Some(explicit) = &cli.maps {
        if explicit.is_empty() {
            pack_maps(&config.pack_dir)?
        } else {
            explicit.clone()
        }
    } else {
        pack_maps(&config.pack_dir)?
    };

    // Provision the host once on the main thread before workers start.
    let resolved = host_provider.ensure(&config.repo_root)?;
    let host = fs::canonicalize(&resolved.path)
        .map_err(|err| format!("resolving host {}: {err}", resolved.path.display()))?;

    fs::create_dir_all(&out_dir).map_err(|err| format!("creating {}: {err}", out_dir.display()))?;
    let tape = reload_tape(&config, &out_dir)?;

    let cache = HashCache::new();
    let next_index = AtomicUsize::new(0);
    let slots: Vec<Mutex<Option<Value>>> = (0..maps.len()).map(|_| Mutex::new(None)).collect();
    let worker_count = cli.jobs.max(1).min(maps.len().max(1));

    thread::scope(|scope| {
        let mut handles = Vec::with_capacity(worker_count);
        for _ in 0..worker_count {
            handles.push(scope.spawn(|| {
                loop {
                    let idx = next_index.fetch_add(1, Ordering::Relaxed);
                    if idx >= maps.len() {
                        break;
                    }
                    let map_id = maps[idx];
                    let row = match measure_map(
                        &config, map_id, &tape, &out_dir, &host, runner, &cache,
                    ) {
                        Ok(row) => row,
                        Err(error) => json!({ "map": map_id, "error": error }),
                    };
                    *slots[idx]
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(row);
                }
            }));
        }
        for handle in handles {
            let _ = handle.join();
        }
    });

    let mut results = Vec::new();
    let mut failures = Vec::new();
    for slot in slots {
        let row = slot
            .into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .expect("every map slot populated");
        let _ = writeln!(stdout, "{row}");
        let _ = stdout.flush();
        if row.get("error").is_some() {
            failures.push(row);
        } else {
            results.push(row);
        }
    }

    let partial = cli.retry_failures || cli.maps.as_ref().is_some_and(|m| !m.is_empty());
    let (merged_maps, merged_failures) = if partial {
        merge_receipts(&previous, results, failures)
    } else {
        (results, failures)
    };
    let has_failures = !merged_failures.is_empty();
    let receipt = json!({
        "host_build_id": resolved.build_id,
        "tape": config.source_tape_rel.to_string_lossy(),
        "maps": merged_maps,
        "failures": merged_failures,
    });
    let mut text = serde_json::to_string_pretty(&receipt)
        .map_err(|err| format!("serializing receipt: {err}"))?;
    text.push('\n');
    fs::write(&table_path, text)
        .map_err(|err| format!("writing {}: {err}", table_path.display()))?;
    Ok(if has_failures { 1 } else { 0 })
}

/// CLI handler for `psiv-oracle reload-frames`.
pub fn run_cli(args: &[String]) -> ExitCode {
    let cli = match parse_args(args) {
        Ok(cli) => cli,
        Err(err) => {
            eprintln!("psiv-oracle reload-frames: {err}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    if cli.help {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let mut stdout = std::io::stdout();
    match run_with(&cli, &DefaultHostProvider, &ProcessRunner, &mut stdout) {
        Ok(0) => ExitCode::SUCCESS,
        Ok(code) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
        Err(err) => {
            eprintln!("psiv-oracle reload-frames: {err}");
            ExitCode::FAILURE
        }
    }
}
