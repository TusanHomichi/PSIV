//! Measure tape 35's two flight legs using the repository's oracle host.
//!
//! Ported from the retired Python `ship_flight` module.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use serde_json::{Map, Value, json};

use crate::checks::{Row, load as read_trace};
use crate::host_binary::{DEFAULT_CORE_REL, DEFAULT_RAM_MAP_REL, HostConfig, ensure, repo_root};
use crate::paths::join_rel;
use crate::priority_openings::sha;
use crate::scene_loads::{certification_recipes, read_csv_json, run_compare_tool};

pub const CONFIRM_FRAME: i64 = 7401;
pub const DEFAULT_OUT_REL: &str = "build/x77-evidence/oracle";

const USAGE: &str = "\
usage:
  psiv-oracle ship-flight [--out DIR] [--fades]";

/// Report map-write edges and the first field-control frame after landing.
///
/// Field control is `GameMode_Field` (`$0C`), routine `0`, not merely
/// `GameMode_LoadFieldMap` (`$08`) (`ps4.asm:120738-120768`).
pub fn measure(rows: &[Row], landing: i64) -> Result<Value, String> {
    let mut maps = Vec::new();
    let mut previous: Option<i64> = None;
    let mut landed = false;
    for row in rows {
        let frame = row
            .get("frame")
            .ok_or_else(|| "trace row missing 'frame'".to_owned())?
            .trim()
            .parse::<i64>()
            .map_err(|_| format!("invalid frame {:?}", row.get("frame")))?;
        if frame < CONFIRM_FRAME {
            continue;
        }
        let map_raw = row
            .get("map_index")
            .ok_or_else(|| "trace row missing 'map_index'".to_owned())?
            .trim();
        let map_id = i64::from_str_radix(map_raw, 16)
            .map_err(|_| format!("invalid map_index {map_raw:?}"))?;
        if previous != Some(map_id) {
            maps.push(json!({
                "frame": frame,
                "map": map_id,
                "offset": frame - CONFIRM_FRAME,
            }));
            previous = Some(map_id);
        }
        landed |= map_id == landing;
        let mode_raw = row
            .get("game_mode")
            .ok_or_else(|| "trace row missing 'game_mode'".to_owned())?
            .trim();
        let routine_raw = row
            .get("game_mode_routine")
            .ok_or_else(|| "trace row missing 'game_mode_routine'".to_owned())?
            .trim();
        let mode = i64::from_str_radix(mode_raw, 16)
            .map_err(|_| format!("invalid game_mode {mode_raw:?}"))?;
        let routine = i64::from_str_radix(routine_raw, 16)
            .map_err(|_| format!("invalid game_mode_routine {routine_raw:?}"))?;
        if landed && mode == 12 && routine == 0 {
            return Ok(json!({
                "confirm_frame": CONFIRM_FRAME,
                "map_edges": maps,
                "control_frame": frame,
                "frames_to_control": frame - CONFIRM_FRAME,
            }));
        }
    }
    Err("tape ended without field control after landing".to_owned())
}

fn fade_tool(
    root: &Path,
    arguments: &[String],
    output: &Path,
    name: &str,
) -> Result<Value, String> {
    run_compare_tool(root, "flight-fades", arguments, output, name)?;
    let stdout_path = output.join(format!("{name}.stdout"));
    let text = fs::read_to_string(&stdout_path)
        .map_err(|err| format!("reading {}: {err}", stdout_path.display()))?;
    serde_json::from_str(&text).map_err(|err| format!("parsing {}: {err}", stdout_path.display()))
}

/// Execute both tape-35 flight legs and write `receipt.json` into `output`.
pub fn run(output: &Path, fades: bool) -> Result<Value, String> {
    let root = repo_root();
    let (rom_rel, recipes) = certification_recipes(&root, &["ship-menu"])?;
    let ship = &recipes["ship-menu"];
    let ship_tape = ship["tape"]
        .as_str()
        .ok_or_else(|| "ship-menu recipe missing tape".to_owned())?;
    fs::create_dir_all(output).map_err(|err| format!("creating {}: {err}", output.display()))?;
    let out_dir = fs::canonicalize(output).unwrap_or_else(|_| output.to_path_buf());
    let host = ensure(&HostConfig::for_repo(&root)).map_err(|e| e.to_string())?;
    let binary = host.path().to_path_buf();
    let config = if fades {
        Some(fade_tool(
            &root,
            &["config".to_owned()],
            &out_dir,
            "fade-config",
        )?)
    } else {
        None
    };

    let map_path = out_dir.join("ram-map.tsv");
    let mut map_text = fs::read_to_string(join_rel(&root, DEFAULT_RAM_MAP_REL))
        .map_err(|err| format!("reading ram_map.tsv: {err}"))?;
    map_text.push_str(
        "vdp_reg1\tFFFFEF0A\t2\tflight\thex\n\
         window_mode\tFFFFEC9C\t1\tflight\thex\n\
         text_chars\tFFFFED5A\t1\tflight\t-\n",
    );
    if fades {
        for (bank, base) in [("live", 0xFFFF_FB00u32), ("saved", 0xFFFF_FB80u32)] {
            for word in 0..64u32 {
                map_text.push_str(&format!(
                    "{bank}_{word}\t{:08X}\t2\tflight\thex\n",
                    base + 2 * word
                ));
            }
        }
    }
    fs::write(&map_path, map_text)
        .map_err(|err| format!("writing {}: {err}", map_path.display()))?;

    let base_patches: Vec<String> = ship["patches"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();

    let mut results = Map::new();
    for (name, origin, world, landing) in [
        ("mota-zelan", 0xBFu16, 0u8, 0x18Di64),
        ("zelan-mota", 0x18Du16, 3u8, 0xBFi64),
    ] {
        let mut patches: Vec<String> = base_patches
            .iter()
            .map(|p| {
                if p.contains("FFFFEC28") {
                    format!("7000:FFFFEC28:{origin:04X}")
                } else {
                    p.clone()
                }
            })
            .collect();
        patches.push(format!("7000:FFFFF400:{world:02X}00"));

        let trace = out_dir.join(format!("{name}.csv"));
        let mut command = vec![
            binary.to_string_lossy().into_owned(),
            "--core".to_owned(),
            DEFAULT_CORE_REL.to_owned(),
            "--rom".to_owned(),
            rom_rel.clone(),
            "--map".to_owned(),
            map_path.to_string_lossy().into_owned(),
            "--tape".to_owned(),
            ship_tape.to_owned(),
            "--groups".to_owned(),
            "core,camera,window,rng,flight".to_owned(),
            "--cpu-trace".to_owned(),
            "--out".to_owned(),
            trace.to_string_lossy().into_owned(),
        ];
        if let Some(cfg) = &config {
            command.push("--pc-trace".to_owned());
            command.push(
                out_dir
                    .join(format!("{name}-pc.csv"))
                    .to_string_lossy()
                    .into_owned(),
            );
            command.push("--pc-trace-from".to_owned());
            command.push("7400".to_owned());
            if let Some(watches) = cfg["watches"].as_array() {
                for address in watches {
                    if let Some(val) = address.as_u64() {
                        command.push("--pc-watch".to_owned());
                        command.push(format!("{val:X}"));
                    }
                }
            }
        }
        for patch in &patches {
            command.push("--ram-patch".to_owned());
            command.push(patch.clone());
        }
        let log_file = File::create(out_dir.join(format!("{name}.log")))
            .map_err(|err| format!("creating {name}.log: {err}"))?;
        let stderr_file = log_file
            .try_clone()
            .map_err(|err| format!("cloning {name}.log: {err}"))?;
        let status = Command::new(&command[0])
            .args(&command[1..])
            .current_dir(&root)
            .stdout(Stdio::from(log_file))
            .stderr(Stdio::from(stderr_file))
            .status()
            .map_err(|err| format!("spawning oracle host for {name}: {err}"))?;
        let exit_code = status.code().unwrap_or(-1);
        if exit_code != 0 {
            return Err(format!("{name}: oracle exited {exit_code}"));
        }

        let rows = read_trace(&trace)?;
        let mut result = measure(&rows, landing)?;
        if fades {
            let analysis_path = out_dir.join(format!("{name}-fade-input.json"));
            let analysis_doc = json!({
                "route": name,
                "rows": read_csv_json(&trace)?,
                "calls": read_csv_json(&out_dir.join(format!("{name}-pc.csv")))?,
            });
            let mut text = serde_json::to_string(&analysis_doc).map_err(|e| e.to_string())?;
            text.push('\n');
            fs::write(&analysis_path, text)
                .map_err(|err| format!("writing {}: {err}", analysis_path.display()))?;
            let resolved = fs::canonicalize(&analysis_path).unwrap_or(analysis_path);
            let fade_res = fade_tool(
                &root,
                &[
                    "analyze".to_owned(),
                    resolved.to_string_lossy().into_owned(),
                ],
                &out_dir,
                &format!("{name}-fades"),
            )?;
            result
                .as_object_mut()
                .expect("measure returns object")
                .insert("fades".to_owned(), fade_res);
        }
        let obj = result.as_object_mut().expect("measure returns object");
        obj.insert("command".to_owned(), json!(command));
        obj.insert("exit_code".to_owned(), json!(exit_code));
        obj.insert("trace_sha256".to_owned(), json!(sha(&trace)?));
        results.insert(name.to_owned(), result);
    }

    let receipt = json!({
        "host_build_id": host.build_id().as_str(),
        "rom_sha256": sha(&join_rel(&root, &rom_rel))?,
        "tape_sha256": sha(&join_rel(&root, ship_tape))?,
        "legs": Value::Object(results),
    });
    let mut text = serde_json::to_string_pretty(&receipt).map_err(|e| e.to_string())?;
    text.push('\n');
    fs::write(out_dir.join("receipt.json"), text)
        .map_err(|err| format!("writing receipt.json: {err}"))?;
    Ok(receipt)
}

/// CLI handler for `psiv-oracle ship-flight`.
pub fn run_cli(args: &[String]) -> ExitCode {
    let mut out = PathBuf::from(DEFAULT_OUT_REL);
    let mut fades = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            "--out" => {
                if i + 1 >= args.len() {
                    eprintln!("psiv-oracle ship-flight: missing value for --out\n{USAGE}");
                    return ExitCode::from(2);
                }
                i += 1;
                out = PathBuf::from(&args[i]);
            }
            "--fades" => {
                fades = true;
            }
            other => {
                eprintln!("psiv-oracle ship-flight: unknown argument: {other}\n{USAGE}");
                return ExitCode::from(2);
            }
        }
        i += 1;
    }

    match run(&out, fades) {
        Ok(receipt) => {
            if let Some(legs) = receipt["legs"].as_object() {
                for (name, leg) in legs {
                    println!("{name} {} {}", leg["frames_to_control"], leg["map_edges"]);
                }
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("psiv-oracle ship-flight: {err}");
            ExitCode::FAILURE
        }
    }
}
