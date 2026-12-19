//! Observe menus through a read-only pilot, then freeze an ordinary-input tape.
//!
//! Direct port of `oracle/force/script_capture.py`.

use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

use super::errors::ForceError;
use super::phases::PlanFacts;
use super::runs::{
    DEFAULT_RAM_MAP_TSV_REL, GROUPS, OracleRequest, OracleRunner, RunOptions, sha256,
};
use super::scout::{ScoutFacts, ScriptStateSnapshot, write_scout_cache};
use super::script::{Script, definitions, party_state, patch_state};
use super::script_menu::{
    READY, command_buttons, confirmation_ready, horizontal, presses, verify_commands, write_map,
};
use crate::checks::Row;
use crate::host_binary::{
    DEFAULT_CC, DEFAULT_CORE_REL, DEFAULT_HOST_DIR_REL, DEFAULT_ROM_NAME, HostConfig,
    RebuildPolicy, build as build_host, repo_root,
};
use crate::paths::join_rel;
use crate::tape::{Step, emit_tape, tape_frames, trim_tape};

/// One menu decision recorded by the pilot run into `script-inputs.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptReceiptEntry {
    pub frame: i64,
    pub routine: i64,
    pub player_round: i64,
    pub fighter: i64,
    pub buttons: Vec<String>,
}

/// Cache the base tape's actual party/inventory RAM at the encounter seam.
pub fn prepare(
    out_dir: &Path,
    scout_override: Option<&Path>,
    facts: &mut ScoutFacts,
    base_steps: &[Step],
    ram_map_tsv: &Path,
    runner: &dyn OracleRunner,
) -> Result<(), ForceError> {
    fs::create_dir_all(out_dir)
        .map_err(|err| ForceError(format!("creating {}: {err}", out_dir.display())))?;
    let frame = facts.battle_first;
    let tape = out_dir.join("script-state.tape");
    fs::write(&tape, emit_tape(&trim_tape(base_steps, frame), ""))
        .map_err(|err| ForceError(format!("writing {}: {err}", tape.display())))?;
    let state_raw = out_dir.join("script-state.bin");
    let state = std::path::absolute(&state_raw)
        .map_err(|err| ForceError(format!("resolving {}: {err}", state_raw.display())))?;
    let request = OracleRequest {
        tape,
        out_dir: out_dir.join("script-state"),
        stem: "script-state".to_owned(),
        patches: Vec::new(),
        groups: GROUPS.to_owned(),
        ram_map: ram_map_tsv.to_path_buf(),
        dump_ram: Some((frame, state.clone())),
    };
    let run = runner.run(&request)?;
    if run.status != 0 {
        return Err(ForceError(format!(
            "script-state observation failed: {}",
            run.stderr
        )));
    }
    let bytes = fs::read(&state)
        .map_err(|err| ForceError(format!("reading {}: {err}", state.display())))?;
    let party = party_state(&bytes)?;
    let party_json = serde_json::to_value(&party)
        .map_err(|err| ForceError(format!("serializing party state: {err}")))?;
    facts.script_state = Some(ScriptStateSnapshot {
        path: state.to_string_lossy().into_owned(),
        sha256: sha256(&state)?,
        frame,
        party: Some(party_json),
    });
    let cache = scout_override
        .map(Path::to_path_buf)
        .unwrap_or_else(|| out_dir.join("scout.json"));
    write_scout_cache(&cache, facts)?;
    let slots: Vec<i64> = party.keys().copied().collect();
    println!(
        "script state: f{frame}, fighters {slots:?}, {}",
        state.display()
    );
    for (slot, member) in &party {
        println!(
            "  fighter {slot}: tech {:?}, skill {:?}",
            member.technique, member.skill
        );
    }
    Ok(())
}

fn button_mask(button: &str) -> Result<u8, ForceError> {
    match button {
        "." => Ok(0),
        "U" => Ok(1),
        "D" => Ok(2),
        "L" => Ok(4),
        "R" => Ok(8),
        "C" => Ok(64),
        other => Err(ForceError(format!("unknown pilot button {other:?}"))),
    }
}

fn decode_hex_bytes(hex: &str) -> Result<Vec<u8>, ForceError> {
    let trimmed = hex.trim();
    if !trimmed.len().is_multiple_of(2) {
        return Err(ForceError("pilot RAM line has odd hex length".to_owned()));
    }
    let mut out = Vec::with_capacity(trimmed.len() / 2);
    for i in (0..trimmed.len()).step_by(2) {
        let byte = u8::from_str_radix(&trimmed[i..i + 2], 16)
            .map_err(|err| ForceError(format!("invalid pilot RAM hex: {err}")))?;
        out.push(byte);
    }
    Ok(out)
}

fn read_be_u64(slice: &[u8]) -> u64 {
    let mut val = 0_u64;
    for &b in slice {
        val = (val << 8) | u64::from(b);
    }
    val
}

fn parse_map_layout(ram_map: &Path) -> Result<Vec<(String, usize, usize, bool)>, ForceError> {
    let text = fs::read_to_string(ram_map)
        .map_err(|err| ForceError(format!("reading {}: {err}", ram_map.display())))?;
    let mut layout = Vec::new();
    for line in text.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 5 {
            return Err(ForceError(format!("malformed RAM map line: {line:?}")));
        }
        let addr = (u32::from_str_radix(cols[1], 16)
            .map_err(|err| ForceError(format!("invalid address {:?}: {err}", cols[1])))?
            & 0xFFFF) as usize;
        let size = cols[2]
            .parse::<usize>()
            .map_err(|err| ForceError(format!("invalid size {:?}: {err}", cols[2])))?;
        let is_hex = cols[4].trim() == "hex";
        layout.push((cols[0].to_owned(), addr, size, is_hex));
    }
    Ok(layout)
}

/// Parameters for building and running the read-only script pilot host.
pub struct PilotParams<'a> {
    pub plan: &'a mut PlanFacts,
    pub scout_override: Option<&'a Path>,
    pub ram_patches: &'a [String],
    pub runtime_pack: &'a Path,
    pub repeats: usize,
    pub max_rounds: i64,
    pub specs: &'a [String],
    pub script: &'a Script,
    pub script_start: i64,
    pub repo_root_override: Option<&'a Path>,
}

/// Compile the stock host plus `pilot_host.c`, drive live menus, and freeze the tape.
pub fn build(params: PilotParams<'_>) -> Result<(), ForceError> {
    let root = params
        .repo_root_override
        .map(Path::to_path_buf)
        .unwrap_or_else(repo_root);
    let out = params.plan.out.join("script-pilot");
    let sources = out.join("host");
    fs::create_dir_all(&sources)
        .map_err(|err| ForceError(format!("creating {}: {err}", sources.display())))?;
    let host_dir = join_rel(&root, DEFAULT_HOST_DIR_REL);
    let entries = fs::read_dir(&host_dir)
        .map_err(|err| ForceError(format!("reading {}: {err}", host_dir.display())))?;
    for entry in entries {
        let entry =
            entry.map_err(|err| ForceError(format!("reading {}: {err}", host_dir.display())))?;
        let path = entry.path();
        let ext = path.extension().and_then(|e| e.to_str());
        if matches!(ext, Some("c" | "h")) {
            let file_name = entry.file_name();
            let dest_name = if file_name == "psiv_oracle.c" {
                "stock_host.c".to_owned()
            } else {
                file_name.to_string_lossy().into_owned()
            };
            fs::copy(&path, sources.join(dest_name))
                .map_err(|err| ForceError(format!("copying {}: {err}", path.display())))?;
        }
    }
    let pilot_src = join_rel(&root, "oracle/force/pilot_host.c");
    fs::copy(&pilot_src, sources.join("psiv_oracle.c"))
        .map_err(|err| ForceError(format!("copying {}: {err}", pilot_src.display())))?;
    let binary = out.join(if cfg!(windows) {
        "pilot-host.exe"
    } else {
        "pilot-host"
    });
    let host_cfg = HostConfig {
        binary: binary.clone(),
        host_dir: sources,
        repo_root: Some(root.clone()),
        cc: PathBuf::from(DEFAULT_CC),
        rebuild: RebuildPolicy::FromEnv,
    };
    let built = build_host(&host_cfg)
        .map_err(|err| ForceError(format!("pilot host build failed: {err}")))?;
    fs::write(
        out.join("host-build.txt"),
        format!("{}\n", built.summary(Some(&root))),
    )
    .map_err(|err| ForceError(format!("writing host-build.txt: {err}")))?;

    let cache = params
        .scout_override
        .map(Path::to_path_buf)
        .unwrap_or_else(|| params.plan.out.join("scout.json"));
    let cache_text = fs::read_to_string(&cache)
        .map_err(|err| ForceError(format!("reading {}: {err}", cache.display())))?;
    let facts: ScoutFacts = serde_json::from_str(&cache_text)
        .map_err(|err| ForceError(format!("parsing {}: {err}", cache.display())))?;
    let snapshot = facts
        .script_state
        .as_ref()
        .ok_or_else(|| ForceError("missing script_state in scout cache".to_owned()))?;
    let observed = fs::read(&snapshot.path)
        .map_err(|err| ForceError(format!("reading {}: {err}", snapshot.path)))?;
    let party = party_state(&patch_state(
        &observed,
        params.ram_patches,
        facts.battle_first + 1,
    )?)?;
    let base_map = join_rel(&root, DEFAULT_RAM_MAP_TSV_REL);
    let ram_map = write_map(
        &base_map,
        &params.plan.out.join("script-map.tsv"),
        Some(&party),
    )?;
    params.plan.run_options = RunOptions {
        ram_map: Some(ram_map.clone()),
        groups: Some(format!("{GROUPS},menu")),
        dump_ram: None,
    };
    let mut steps = trim_tape(&params.plan.steps, params.script_start);
    let start = tape_frames(&steps);
    let budget = (params.repeats as i64) * 16;
    let pilot_tape = out.join("pilot.tape");
    let mut pilot_steps = steps.clone();
    pilot_steps.push(Step::new(budget, ".", ""));
    fs::write(&pilot_tape, emit_tape(&pilot_steps, &params.plan.header))
        .map_err(|err| ForceError(format!("writing {}: {err}", pilot_tape.display())))?;

    let stderr_file = File::create(out.join("pilot-stderr.txt"))
        .map_err(|err| ForceError(format!("creating pilot-stderr.txt: {err}")))?;
    let mut cmd = Command::new(&binary);
    cmd.arg("--core")
        .arg(join_rel(&root, DEFAULT_CORE_REL))
        .arg("--rom")
        .arg(join_rel(&root, DEFAULT_ROM_NAME))
        .arg("--map")
        .arg(&ram_map)
        .arg("--tape")
        .arg(&pilot_tape)
        .arg("--groups")
        .arg(format!("{GROUPS},menu"))
        .arg("--out")
        .arg(out.join("pilot.csv"))
        .env("PSIV_FORCE_START_FRAME", start.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::from(stderr_file));
    for spec in params.specs {
        cmd.arg("--ram-patch").arg(spec);
    }
    let mut child = cmd
        .spawn()
        .map_err(|err| ForceError(format!("spawning pilot host: {err}")))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| ForceError("pilot host stdin missing".to_owned()))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| ForceError("pilot host stdout missing".to_owned()))?;
    let mut reader = BufReader::new(stdout);
    let map_layout = parse_map_layout(&ram_map)?;
    let records = definitions(params.runtime_pack)?;

    let mut receipt: Vec<ScriptReceiptEntry> = Vec::new();
    let mut round_count = 0_i64;
    let mut player_round = -1_i64;
    let mut queue: Option<Vec<String>> = None;
    let mut new_phase = true;
    let mut last_frame = start;
    let mut last_row: Row = Row::new();
    let mut line = String::new();

    let loop_result: Result<(), ForceError> = (|| {
        loop {
            line.clear();
            let read = reader
                .read_line(&mut line)
                .map_err(|err| ForceError(format!("reading pilot stdout: {err}")))?;
            if read == 0 {
                let status = child
                    .wait()
                    .map_err(|err| ForceError(format!("waiting for pilot host: {err}")))?;
                let code = status.code().unwrap_or(-1);
                let routine = last_row
                    .get("battle_routine_2")
                    .map(String::as_str)
                    .unwrap_or("?");
                let cmd_s = last_row
                    .get("current_command")
                    .map(String::as_str)
                    .unwrap_or("?");
                return Err(ForceError(format!(
                    "pilot host stopped before script boundary: {code}; f{last_frame}, \
                     {round_count} queue(s), routine ${routine}, command ${cmd_s}; \
                     inspect pilot.csv and pilot-stderr.txt for a stalled animation/menu"
                )));
            }
            let mut parts = line.split_whitespace();
            let (Some(frame_s), Some(raw_hex)) = (parts.next(), parts.next()) else {
                return Err(ForceError(format!("malformed pilot output: {line:?}")));
            };
            let frame = frame_s
                .parse::<i64>()
                .map_err(|err| ForceError(format!("invalid pilot frame {frame_s:?}: {err}")))?;
            let raw = decode_hex_bytes(raw_hex)?;
            let mut row = Row::with_capacity(map_layout.len());
            for (name, addr, size, is_hex) in &map_layout {
                let end = addr.saturating_add(*size);
                let val = if end <= raw.len() {
                    read_be_u64(&raw[*addr..end])
                } else {
                    0
                };
                let formatted = if *is_hex {
                    format!("{val:0width$X}", width = size * 2)
                } else {
                    val.to_string()
                };
                row.insert(name.clone(), formatted);
            }
            last_frame = frame;
            last_row = row.clone();
            let current_queue: Vec<String> = (0..18)
                .map(|i| {
                    row.get(&format!("turn_{i:02}"))
                        .cloned()
                        .unwrap_or_default()
                })
                .collect();
            let ids: Vec<i64> = current_queue
                .iter()
                .step_by(2)
                .filter_map(|v| i64::from_str_radix(v.trim(), 16).ok())
                .collect();
            if ids.len() == 9
                && ids.iter().any(|&v| v != 0)
                && ids.iter().all(|&v| (0..=9).contains(&v))
            {
                if queue.as_deref() != Some(current_queue.as_slice()) {
                    round_count += 1;
                    if (params.max_rounds == 0 || round_count <= params.max_rounds)
                        && ids.iter().any(|&f| (1..=5).contains(&f))
                    {
                        verify_commands(&raw, params.script.round(player_round)?, &records, &ids)?;
                    }
                }
                queue = Some(current_queue);
            }
            let game_mode = row.get("game_mode").map(String::as_str).unwrap_or("");
            if (params.max_rounds > 0 && round_count > params.max_rounds)
                || (game_mode != "0010" && game_mode != "0014")
            {
                writeln!(stdin, "0 0")
                    .and_then(|()| stdin.flush())
                    .map_err(|err| ForceError(format!("writing pilot stop: {err}")))?;
                break;
            }
            if frame - start >= budget {
                return Err(ForceError(
                    "script frame budget exhausted; increase --repeats".to_owned(),
                ));
            }
            let routine = i64::from_str_radix(
                row.get("battle_routine_2")
                    .map(String::as_str)
                    .unwrap_or("0")
                    .trim(),
                16,
            )
            .unwrap_or(0);
            let buttons = if routine == 2 {
                new_phase = true;
                let cur = row
                    .get("battle_main_option")
                    .and_then(|v| v.trim().parse::<i64>().ok())
                    .unwrap_or(0);
                let mut b: Vec<String> = horizontal(cur, 0, 3)
                    .into_iter()
                    .map(|dir| if dir == "R" { "D" } else { "U" }.to_owned())
                    .collect();
                b.push("C".to_owned());
                b
            } else if matches!(routine, 5 | 8 | 0x11 | 0x17 | 0x0C | 0x0D) {
                if new_phase {
                    if routine != 5 {
                        return Err(ForceError(
                            "script reached a list/target before a character menu".to_owned(),
                        ));
                    }
                    player_round += 1;
                    new_phase = false;
                }
                let fighter = row
                    .get("battle_total_comd")
                    .and_then(|v| v.trim().parse::<i64>().ok())
                    .unwrap_or(0)
                    + 1;
                let cmd =
                    params
                        .script
                        .command(fighter, player_round, round_count, params.max_rounds)?;
                command_buttons(&row, &cmd)?
            } else if READY.contains(&routine) || confirmation_ready(routine) {
                vec!["C".to_owned()]
            } else {
                Vec::new()
            };
            if !buttons.is_empty() {
                let fighter = row
                    .get("battle_total_comd")
                    .and_then(|v| v.trim().parse::<i64>().ok())
                    .unwrap_or(0)
                    + 1;
                println!(
                    "script: f{frame} menu ${routine:02X} player-round {}: {}",
                    player_round + 1,
                    buttons.join(" ")
                );
                receipt.push(ScriptReceiptEntry {
                    frame,
                    routine,
                    player_round: player_round + 1,
                    fighter,
                    buttons: buttons.clone(),
                });
            }
            let block = if buttons.is_empty() {
                vec![Step::new(4, ".", "")]
            } else {
                presses(&buttons)
            };
            for (index, step) in block.iter().enumerate() {
                let mask = button_mask(&step.buttons)?;
                writeln!(stdin, "{} {mask}", step.frames)
                    .and_then(|()| stdin.flush())
                    .map_err(|err| ForceError(format!("writing pilot step: {err}")))?;
                steps.push(step.clone());
                if index + 1 < block.len() {
                    line.clear();
                    let ack = reader
                        .read_line(&mut line)
                        .map_err(|err| ForceError(format!("reading pilot ack: {err}")))?;
                    if ack == 0 {
                        return Err(ForceError("pilot stopped inside an input block".to_owned()));
                    }
                }
            }
        }
        let status = child
            .wait()
            .map_err(|err| ForceError(format!("waiting for pilot host: {err}")))?;
        if !status.success() {
            return Err(ForceError(format!(
                "pilot host failed (exit {})",
                status.code().unwrap_or(-1)
            )));
        }
        Ok(())
    })();

    if loop_result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    let mut receipt_text = serde_json::to_string_pretty(&receipt)
        .map_err(|err| ForceError(format!("serializing script receipt: {err}")))?;
    receipt_text.push('\n');
    let _ = fs::write(params.plan.out.join("script-inputs.json"), receipt_text);
    loop_result?;

    params.plan.steps = steps.clone();
    fs::write(
        &params.plan.full_tape,
        emit_tape(&steps, &params.plan.header),
    )
    .map_err(|err| {
        ForceError(format!(
            "writing {}: {err}",
            params.plan.full_tape.display()
        ))
    })?;
    println!(
        "script frozen: {} menu decisions, {} frames",
        receipt.len(),
        tape_frames(&steps)
    );
    Ok(())
}
