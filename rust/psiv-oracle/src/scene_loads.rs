//! Capture scene-load observations for the Rust `psiv-scene-loads` analyzer.
//!
//! Ported from the retired Python `scene_loads` module.

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::Instant;

use serde_json::{Value, json};

use crate::checks::parse_csv_with_headers;
use crate::host_binary::{DEFAULT_CORE_REL, DEFAULT_RAM_MAP_REL, HostConfig, ensure, repo_root};
use crate::paths::join_rel;
use crate::priority_openings::sha;

const USAGE: &str = "\
usage:
  psiv-oracle scene-loads --out NEW_DIR [--scenes 46 43 ...]";

/// Locate `psiv-gate` from `PSIV_GATE_BINARY` or build it into `rust/target/psiv-gate`.
pub(crate) fn gate_binary(root: &Path) -> Result<PathBuf, String> {
    if let Ok(raw) = std::env::var("PSIV_GATE_BINARY") {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("PSIV_GATE_BINARY is set but empty".to_owned());
        }
        let path = PathBuf::from(trimmed);
        if !path.is_file() {
            return Err(format!(
                "PSIV_GATE_BINARY is not a file: {}",
                path.display()
            ));
        }
        return Ok(path);
    }
    let manifest = join_rel(root, "rust/Cargo.toml");
    let target_dir = join_rel(root, "rust/target/psiv-gate");
    let output = Command::new("cargo")
        .args([
            "build",
            "--manifest-path",
            &manifest.to_string_lossy(),
            "--target-dir",
            &target_dir.to_string_lossy(),
            "--locked",
            "-j1",
            "--quiet",
            "-p",
            "psiv-gate",
            "--bin",
            "psiv-gate",
        ])
        .current_dir(root)
        .output()
        .map_err(|err| format!("building psiv-gate: {err}"))?;
    if !output.status.success() {
        return Err(format!(
            "building psiv-gate failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    let bin_name = if cfg!(windows) {
        "psiv-gate.exe"
    } else {
        "psiv-gate"
    };
    let exe = target_dir.join("debug").join(bin_name);
    if !exe.is_file() {
        return Err(format!("built psiv-gate missing at {}", exe.display()));
    }
    Ok(exe)
}

/// Read selected certification recipes from `psiv-native-verify`'s JSON stdin bridge.
pub(crate) fn certification_recipes(
    root: &Path,
    names: &[&str],
) -> Result<(String, HashMap<String, Value>), String> {
    let request = serde_json::to_string(&json!({
        "operation": "certification-plan",
        "only": names,
    }))
    .map_err(|e| e.to_string())?;
    let mut cmd = if let Ok(raw) = std::env::var("PSIV_NATIVE_VERIFY_BINARY") {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("PSIV_NATIVE_VERIFY_BINARY is set but empty".to_owned());
        }
        Command::new(trimmed)
    } else {
        let mut c = Command::new("cargo");
        c.args([
            "run",
            "--locked",
            "--quiet",
            "--manifest-path",
            "rust/Cargo.toml",
            "-p",
            "psiv-native-verify",
            "--bin",
            "psiv-native-verify",
        ]);
        c
    };
    let mut child = cmd
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("spawning psiv-native-verify: {err}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(request.as_bytes())
            .map_err(|err| format!("writing request to psiv-native-verify: {err}"))?;
    }
    let output = child
        .wait_with_output()
        .map_err(|err| format!("waiting on psiv-native-verify: {err}"))?;
    if !output.status.success() {
        return Err(format!(
            "psiv-native-verify failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    let plan: Value = serde_json::from_slice(&output.stdout)
        .map_err(|err| format!("parsing psiv-native-verify JSON: {err}"))?;
    if let Some(err) = plan.get("error").and_then(Value::as_str) {
        return Err(format!("psiv-native-verify error: {err}"));
    }
    let rom = plan
        .get("rom")
        .and_then(Value::as_str)
        .ok_or_else(|| "certification-plan missing 'rom'".to_owned())?
        .to_owned();
    let mut recipes = HashMap::new();
    if let Some(pairs) = plan.get("pairs").and_then(Value::as_array) {
        for pair in pairs {
            if let (Some(name), Some(recipe)) = (
                pair.get("name").and_then(Value::as_str),
                pair.get("recipe").filter(|v| !v.is_null()),
            ) {
                recipes.insert(name.to_owned(), recipe.clone());
            }
        }
    }
    if recipes.len() != names.len() || names.iter().any(|n| !recipes.contains_key(*n)) {
        return Err(format!("missing certification recipe for {names:?}"));
    }
    Ok((rom, recipes))
}

/// Run a `psiv-compare` binary under `psiv-gate lock run --class build` and save its receipt.
pub(crate) fn run_compare_tool(
    root: &Path,
    bin: &str,
    arguments: &[String],
    out: &Path,
    name: &str,
) -> Result<(), String> {
    let gate = gate_binary(root)?;
    let mut command = vec![
        gate.to_string_lossy().into_owned(),
        "lock".to_owned(),
        "run".to_owned(),
        "--class".to_owned(),
        "build".to_owned(),
        "--".to_owned(),
        "cargo".to_owned(),
        "run".to_owned(),
        "--quiet".to_owned(),
        "--manifest-path".to_owned(),
        "rust/Cargo.toml".to_owned(),
        "-p".to_owned(),
        "psiv-compare".to_owned(),
        "--bin".to_owned(),
        bin.to_owned(),
        "--".to_owned(),
    ];
    command.extend(arguments.iter().cloned());
    let stderr_path = out.join(format!("{name}.stderr"));
    let stdout_path = out.join(format!("{name}.stdout"));
    eprintln!("{name}: progress in {}", stderr_path.display());
    let stdout_file = File::create(&stdout_path)
        .map_err(|err| format!("creating {}: {err}", stdout_path.display()))?;
    let stderr_file = File::create(&stderr_path)
        .map_err(|err| format!("creating {}: {err}", stderr_path.display()))?;
    let started = Instant::now();
    let status = Command::new(&command[0])
        .args(&command[1..])
        .current_dir(root)
        .stdout(Stdio::from(stdout_file))
        .stderr(Stdio::from(stderr_file))
        .status()
        .map_err(|err| format!("spawning {name}: {err}"))?;
    let exit_status = status.code().unwrap_or(-1);
    let receipt = json!({
        "command": command,
        "exit_status": exit_status,
        "elapsed_seconds": started.elapsed().as_secs_f64(),
    });
    let mut receipt_text = serde_json::to_string_pretty(&receipt).map_err(|e| e.to_string())?;
    receipt_text.push('\n');
    fs::write(out.join(format!("{name}-receipt.json")), receipt_text)
        .map_err(|err| format!("writing {name}-receipt.json: {err}"))?;
    if exit_status != 0 {
        return Err(format!(
            "{name} exited {exit_status}; see {}",
            stderr_path.display()
        ));
    }
    Ok(())
}

/// Read a CSV file into a JSON array of row objects (skipping `#` comment lines).
pub(crate) fn read_csv_json(path: &Path) -> Result<Value, String> {
    let text =
        fs::read_to_string(path).map_err(|err| format!("reading {}: {err}", path.display()))?;
    let parsed = parse_csv_with_headers(&text)?;
    let rows: Vec<Value> = parsed
        .rows
        .into_iter()
        .map(|row| {
            let map = row
                .into_iter()
                .map(|(k, v)| (k, Value::String(v)))
                .collect();
            Value::Object(map)
        })
        .collect();
    Ok(Value::Array(rows))
}

fn collect_rs_recursive(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    if !dir.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(dir).map_err(|err| format!("reading {}: {err}", dir.display()))? {
        let path = entry.map_err(|err| err.to_string())?.path();
        if path.is_dir() {
            collect_rs_recursive(&path, out)?;
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path);
        }
    }
    Ok(())
}

fn git_stdout(root: &Path, args: &[&str]) -> String {
    Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

fn capture_scene(
    root: &Path,
    scene: u32,
    recipe: &Value,
    out: &Path,
    config: &Value,
    rom: &Path,
) -> Result<(), String> {
    let core = join_rel(root, DEFAULT_CORE_REL);
    let directory = out.join(format!("tape-{scene}"));
    fs::create_dir(&directory).map_err(|err| format!("creating {}: {err}", directory.display()))?;
    let tape_rel = recipe["tape"]
        .as_str()
        .ok_or_else(|| format!("scene {scene} recipe missing tape"))?;
    let tape = directory.join("input.tape");
    let tape_bytes =
        fs::read(join_rel(root, tape_rel)).map_err(|err| format!("reading {tape_rel}: {err}"))?;
    fs::write(&tape, tape_bytes).map_err(|err| format!("writing {}: {err}", tape.display()))?;

    let ram_map = directory.join("ram_map.tsv");
    let ram_map_src = join_rel(root, DEFAULT_RAM_MAP_REL);
    let mut ram_map_text = fs::read_to_string(&ram_map_src)
        .map_err(|err| format!("reading {}: {err}", ram_map_src.display()))?;
    ram_map_text.push_str("\npanel_index\tFFFFED00\t2\tscene_load\thex\n");
    fs::write(&ram_map, ram_map_text)
        .map_err(|err| format!("writing {}: {err}", ram_map.display()))?;

    let trace = directory.join("pc.csv");
    let frames = directory.join("frames.csv");
    let host = ensure(&HostConfig::for_repo(root)).map_err(|e| e.to_string())?;
    let host_path = host.path().to_path_buf();

    let mut command = vec![
        host_path.to_string_lossy().into_owned(),
        "--core".to_owned(),
        core.to_string_lossy().into_owned(),
        "--rom".to_owned(),
        rom.to_string_lossy().into_owned(),
        "--map".to_owned(),
        ram_map.to_string_lossy().into_owned(),
        "--tape".to_owned(),
        tape.to_string_lossy().into_owned(),
        "--groups".to_owned(),
        "core,rng,scene_load".to_owned(),
        "--out".to_owned(),
        frames.to_string_lossy().into_owned(),
        "--pc-trace".to_owned(),
        trace.to_string_lossy().into_owned(),
        "--pc-trace-from".to_owned(),
        "7200".to_owned(),
    ];
    if let Some(watches) = config["watches"].as_array() {
        for pc in watches {
            if let Some(val) = pc.as_u64() {
                command.push("--pc-watch".to_owned());
                command.push(format!("{val:06X}"));
            }
        }
    }
    if let Some(patches) = recipe["patches"].as_array() {
        for patch in patches {
            if let Some(s) = patch.as_str() {
                command.push("--ram-patch".to_owned());
                command.push(s.to_owned());
            }
        }
    }

    let input_sha256 = json!({
        "rom": sha(rom)?,
        "core": sha(&core)?,
        "host": sha(&host_path)?,
        "ram_map": sha(&ram_map)?,
        "tape": sha(&tape)?,
        "certify_recipes": sha(&join_rel(root, "rust/psiv-native-verify/src/certification/recipes.rs"))?,
    });

    let mut sources = vec![
        join_rel(root, "rust/psiv-oracle/src/scene_loads.rs"),
        join_rel(root, "rust/psiv-pack/src/presentation/load_work.rs"),
        join_rel(root, "rust/psiv-pack/src/decode/nemesis.rs"),
        join_rel(root, "rust/psiv-pack/src/decode/enigma.rs"),
    ];
    let mut compare_sources = Vec::new();
    collect_rs_recursive(
        &join_rel(root, "rust/psiv-compare/src/scene_loads"),
        &mut compare_sources,
    )?;
    compare_sources.sort();
    sources.extend(compare_sources);
    sources.push(join_rel(
        root,
        "rust/psiv-compare/src/bin/psiv-scene-loads.rs",
    ));

    let mut measurement_source_sha256 = BTreeMap::new();
    for path in sources {
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        measurement_source_sha256.insert(rel, sha(&path)?);
    }

    let mut receipt = config.as_object().cloned().unwrap_or_default();
    receipt.insert("command".to_owned(), json!(command));
    receipt.insert("cwd".to_owned(), json!(root.to_string_lossy()));
    receipt.insert("input_sha256".to_owned(), input_sha256);
    receipt.insert(
        "source_revision".to_owned(),
        json!(git_stdout(root, &["rev-parse", "HEAD"]).trim()),
    );
    receipt.insert(
        "source_status".to_owned(),
        json!(git_stdout(root, &["status", "--porcelain"])),
    );
    receipt.insert(
        "measurement_source_sha256".to_owned(),
        json!(measurement_source_sha256),
    );
    receipt.insert("measurement".to_owned(), json!("explicit_scene_fixture"));

    let stdout_file = File::create(directory.join("stdout.log"))
        .map_err(|err| format!("creating stdout.log: {err}"))?;
    let stderr_file = stdout_file
        .try_clone()
        .map_err(|err| format!("cloning stdout.log: {err}"))?;
    let started = Instant::now();
    let status = Command::new(&command[0])
        .args(&command[1..])
        .current_dir(root)
        .stdout(Stdio::from(stdout_file))
        .stderr(Stdio::from(stderr_file))
        .status()
        .map_err(|err| format!("spawning oracle host: {err}"))?;
    let exit_status = status.code().unwrap_or(-1);
    receipt.insert("exit_status".to_owned(), json!(exit_status));
    receipt.insert(
        "elapsed_seconds".to_owned(),
        json!(started.elapsed().as_secs_f64()),
    );
    let mut receipt_text =
        serde_json::to_string_pretty(&Value::Object(receipt)).map_err(|e| e.to_string())?;
    receipt_text.push('\n');
    fs::write(directory.join("receipt.json"), receipt_text)
        .map_err(|err| format!("writing receipt.json: {err}"))?;
    if exit_status != 0 {
        return Err(format!(
            "oracle exited {exit_status}; see {}",
            directory.join("stdout.log").display()
        ));
    }

    let analysis_input = json!({
        "scene": scene,
        "trace": read_csv_json(&trace)?,
        "frames": read_csv_json(&frames)?,
    });
    let mut text = serde_json::to_string(&analysis_input).map_err(|e| e.to_string())?;
    text.push('\n');
    fs::write(directory.join("analysis-input.json"), text)
        .map_err(|err| format!("writing analysis-input.json: {err}"))?;
    Ok(())
}

/// CLI handler for `psiv-oracle scene-loads`.
pub fn run_cli(args: &[String]) -> ExitCode {
    let mut out: Option<PathBuf> = None;
    let mut scenes: Vec<u32> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            "--out" => {
                if i + 1 >= args.len() {
                    eprintln!("psiv-oracle scene-loads: missing value for --out\n{USAGE}");
                    return ExitCode::from(2);
                }
                i += 1;
                out = Some(PathBuf::from(&args[i]));
            }
            "--scenes" => {
                while i + 1 < args.len() && !args[i + 1].starts_with('-') {
                    i += 1;
                    match args[i].parse::<u32>() {
                        Ok(s @ (38 | 43 | 46)) => scenes.push(s),
                        _ => {
                            eprintln!(
                                "psiv-oracle scene-loads: invalid scene {:?} (expected 38, 43, or 46)",
                                args[i]
                            );
                            return ExitCode::from(2);
                        }
                    }
                }
            }
            other => {
                eprintln!("psiv-oracle scene-loads: unknown argument: {other}\n{USAGE}");
                return ExitCode::from(2);
            }
        }
        i += 1;
    }
    let Some(out) = out else {
        eprintln!("psiv-oracle scene-loads: --out is required\n{USAGE}");
        return ExitCode::from(2);
    };
    if scenes.is_empty() {
        scenes = vec![46, 43];
    }

    let root = repo_root();
    let names = [
        "ending-elsydeon",
        "rykros-palette-cycle",
        "eclipse-torch-white",
    ];
    let (cartridge, recipes) = match certification_recipes(&root, &names) {
        Ok(res) => res,
        Err(err) => {
            eprintln!("psiv-oracle scene-loads: {err}");
            return ExitCode::FAILURE;
        }
    };
    let rom = join_rel(&root, &cartridge);
    let out_abs = std::path::absolute(&out).unwrap_or(out);
    if out_abs.exists() {
        eprintln!(
            "psiv-oracle scene-loads: output directory already exists: {}",
            out_abs.display()
        );
        return ExitCode::FAILURE;
    }
    if let Err(err) = fs::create_dir_all(&out_abs) {
        eprintln!(
            "psiv-oracle scene-loads: creating {}: {err}",
            out_abs.display()
        );
        return ExitCode::FAILURE;
    }
    let out_dir = fs::canonicalize(&out_abs).unwrap_or(out_abs);

    if let Err(err) = run_compare_tool(
        &root,
        "psiv-scene-loads",
        &["verify".to_owned(), rom.to_string_lossy().into_owned()],
        &out_dir,
        "verify",
    ) {
        eprintln!("psiv-oracle scene-loads: {err}");
        return ExitCode::FAILURE;
    }
    let config: Value = match fs::read_to_string(out_dir.join("verify.stdout"))
        .map_err(|e| e.to_string())
        .and_then(|s| serde_json::from_str(&s).map_err(|e| e.to_string()))
    {
        Ok(v) => v,
        Err(err) => {
            eprintln!("psiv-oracle scene-loads: parsing verify.stdout: {err}");
            return ExitCode::FAILURE;
        }
    };
    for &scene in &scenes {
        let recipe_name = match scene {
            38 => "ending-elsydeon",
            43 => "rykros-palette-cycle",
            46 => "eclipse-torch-white",
            _ => unreachable!(),
        };
        if let Err(err) =
            capture_scene(&root, scene, &recipes[recipe_name], &out_dir, &config, &rom)
        {
            eprintln!("psiv-oracle scene-loads: {err}");
            return ExitCode::FAILURE;
        }
    }
    let mut analyze_args = vec![
        "analyze".to_owned(),
        rom.to_string_lossy().into_owned(),
        out_dir.to_string_lossy().into_owned(),
    ];
    for s in &scenes {
        analyze_args.push(s.to_string());
    }
    if let Err(err) = run_compare_tool(
        &root,
        "psiv-scene-loads",
        &analyze_args,
        &out_dir,
        "analysis",
    ) {
        eprintln!("psiv-oracle scene-loads: {err}");
        return ExitCode::FAILURE;
    }
    match fs::read_to_string(out_dir.join("analysis.stdout")) {
        Ok(text) => {
            print!("{text}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("psiv-oracle scene-loads: reading analysis.stdout: {err}");
            ExitCode::FAILURE
        }
    }
}
