//! The five runs a capture is: plan, probe, preview, capture, verify.
//!
//! Direct port of `oracle/force/phases.py`, split into `mod.rs`, `probe.rs`,
//! and `capture.rs` so every file stays concise and modular.

mod capture;
mod probe;

pub use capture::{CaptureParams, capture_phase};
pub use probe::{ProbeParams, event_probe, probe_phase};

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::force::capture::Capture;
use crate::force::cli::ForceArgs;
use crate::force::draw::{Draw, patch_specs};
use crate::force::durable::Durable;
use crate::force::errors::ForceError;
use crate::force::pack::{
    EVENT_BASE, FieldLayout, Pack, describe, field_layout, parse_event, parse_formation,
};
use crate::force::runs::{OracleRunner, ProcessOracleRunner, RunOptions, read_text_lf, sha256};
use crate::force::scout::{ScoutFacts, scout_with};
use crate::force::script::preflight;
use crate::force::script_capture;
use crate::force::selectors::{Selector, choose_selector, event_selector};
use crate::paths::join_rel;
use crate::rng_trace;
use crate::tape::{Step, compose, emit_tape, expand_tape, tape_frames};

/// Output of the `plan` step passed through probe, pilot, and capture phases.
#[derive(Clone, Debug)]
pub struct PlanFacts {
    pub cut: i64,
    pub stem: String,
    pub header: String,
    pub steps: Vec<Step>,
    pub out: PathBuf,
    pub tape: PathBuf,
    pub full_tape: PathBuf,
    pub selector_specs: Vec<String>,
    pub run_options: RunOptions,
}

/// Compose the tape, its header, and the selector-only patch list.
pub fn plan(
    args: &ForceArgs,
    pack: &Pack,
    layout: &FieldLayout,
    selector: &Selector,
    formation: i64,
    facts: &ScoutFacts,
    base_steps: &[Step],
) -> Result<PlanFacts, ForceError> {
    let cut = facts.battle_first;
    let name = if selector.kind == "event" {
        format!("event{:02X}", formation - EVENT_BASE)
    } else {
        format!("{formation:02X}")
    };
    let policy_label = if args.party_script.is_some() {
        "script"
    } else {
        args.policy.as_str()
    };
    let delay_suffix = if args.delay != 0 {
        format!("_d{}", args.delay)
    } else {
        String::new()
    };
    let vehicle_suffix = match args.vehicle {
        Some(v) if v != 0 => format!("_v{v}"),
        _ => String::new(),
    };
    let stem = format!("forced_{name}_{policy_label}{delay_suffix}{vehicle_suffix}");
    let delay_line = if args.delay != 0 {
        format!(", delay {} idle frames at the seam", args.delay)
    } else {
        String::new()
    };
    let header = format!(
        "# Forced battle capture written by psiv-oracle force\n\
         # {}\n\
         # group {} ({}) forced via {}\n\
         # base tape {}, frames 1..{cut}: its encounter fires at f{cut}, the formation is drawn a few frames later\n\
         # policy {policy_label}{delay_line}, {} block(s)\n",
        describe(pack, formation),
        selector.group,
        selector.kind,
        selector.label,
        args.base_tape.display(),
        args.repeats
    );
    let steps = compose(
        base_steps,
        cut,
        args.delay,
        args.repeats as usize,
        &args.policy,
    )
    .map_err(ForceError)?;
    let out = args.out.clone();
    fs::create_dir_all(&out)
        .map_err(|err| ForceError(format!("creating {}: {err}", out.display())))?;
    let tape = out.join(format!("{stem}.tape"));
    let full_tape = out.join(format!("{stem}.full.tape"));
    fs::write(&full_tape, emit_tape(&steps, &header))
        .map_err(|err| ForceError(format!("writing {}: {err}", full_tape.display())))?;
    let selector_specs = patch_specs(selector, cut, &facts.cells, layout, None, None)?;
    Ok(PlanFacts {
        cut,
        stem,
        header,
        steps,
        out,
        tape,
        full_tape,
        selector_specs,
        run_options: RunOptions::default(),
    })
}

/// Build the final `report.json` document.
#[expect(
    clippy::too_many_arguments,
    reason = "direct port of oracle/force/phases.py build_report"
)]
pub fn build_report(
    args: &ForceArgs,
    pack: &Pack,
    selector: &Selector,
    formation: i64,
    forced_index: i64,
    facts: &ScoutFacts,
    plan_facts: &PlanFacts,
    draw: &Draw,
    specs: &[String],
    final_cap: &Capture,
    preview_status: i32,
    cut: i64,
    missing: &[String],
    durable: Option<&Durable>,
) -> Result<Value, ForceError> {
    let entries = pack.entries_for(formation);
    let form_enemies = pack.enemies_of(formation);
    let mut ability_ids = BTreeSet::new();
    for entry in &form_enemies {
        for id in pack.ability_ids(entry.id) {
            ability_ids.insert(id);
        }
    }
    let party_script_str = args
        .party_script
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned());
    let party_script_sha = match &args.party_script {
        Some(p) => Some(sha256(p)?),
        None => None,
    };
    let script_ram_map = if args.party_script.is_some() {
        Some(
            plan_facts
                .out
                .join("script-map.json")
                .to_string_lossy()
                .into_owned(),
        )
    } else {
        None
    };
    let (start_ram, start_ram_sha) = if args.party_script.is_some() {
        let p = plan_facts.out.join("capture").join("start-state.bin");
        let sha = sha256(&p)?;
        (Some(p.to_string_lossy().into_owned()), Some(sha))
    } else {
        (None, None)
    };
    let vehicle_val = if selector.vehicle != 0 {
        json!({
            "index": selector.vehicle,
            "name": selector.vehicle_name(),
            "table": selector.group,
            "fighter_hp_at_end": final_cap.vehicle_hp,
        })
    } else {
        Value::Null
    };
    let tape_text = read_text_lf(&plan_facts.tape)?;
    let tape_len = tape_frames(&expand_tape(&tape_text).map_err(ForceError)?);
    let rerun_log = final_cap
        .log_path
        .parent()
        .and_then(Path::parent)
        .map(|p| {
            p.join("verify")
                .join(final_cap.log_path.file_name().unwrap_or_default())
        })
        .unwrap_or_default();
    let selector_entries: Vec<usize> = entries.get(&selector.group).cloned().unwrap_or_default();
    let require_ability_strs: Vec<String> = args
        .require_ability
        .iter()
        .map(|v| format!("0x{v:02X}"))
        .collect();
    let rounds_captured = if final_cap.truncated() {
        final_cap.rounds_captured.unwrap_or(0)
    } else {
        final_cap.rounds()
    };
    let cells_json: Vec<Value> = selector
        .cells
        .iter()
        .map(|(name, value)| json!([name, value]))
        .collect();
    let event_battle = if selector.kind == "event" {
        json!(formation - EVENT_BASE)
    } else {
        Value::Null
    };

    let mut map = serde_json::Map::new();
    map.insert("formation".to_owned(), json!(formation));
    map.insert(
        "formation_hex".to_owned(),
        json!(format!("0x{formation:02X}")),
    );
    map.insert("event_battle".to_owned(), event_battle);
    map.insert("formation_enemies".to_owned(), json!(form_enemies));
    map.insert(
        "formation_ability_ids".to_owned(),
        json!(ability_ids.into_iter().collect::<Vec<_>>()),
    );
    map.insert("action".to_owned(), json!(describe(pack, formation)));
    map.insert(
        "policy".to_owned(),
        json!(if args.party_script.is_some() {
            "script"
        } else {
            args.policy.as_str()
        }),
    );
    map.insert("prefix_policy".to_owned(), json!(args.policy));
    map.insert("party_script".to_owned(), json!(party_script_str));
    map.insert("party_script_sha256".to_owned(), json!(party_script_sha));
    map.insert("script_ram_map".to_owned(), json!(script_ram_map));
    map.insert("delay".to_owned(), json!(args.delay));
    map.insert("repeats".to_owned(), json!(args.repeats));
    map.insert(
        "base_tape".to_owned(),
        json!(args.base_tape.to_string_lossy()),
    );
    map.insert("base_battle_first".to_owned(), json!(cut));
    map.insert(
        "selector".to_owned(),
        json!({
            "group": selector.group,
            "kind": selector.kind,
            "label": selector.label,
            "entry": forced_index,
            "entries": selector_entries,
            "cells": cells_json,
            "restore": selector.restore,
            "cells_before": facts.cells,
        }),
    );
    map.insert("vehicle".to_owned(), vehicle_val);
    map.insert(
        "draw".to_owned(),
        json!({
            "frame": draw.frame,
            "hv": format!("0x{:04X}", draw.hv),
            "frame_count": draw.frame_count,
            "seed_before": format!("0x{:08X}", draw.seed_before),
            "roll": format!("0x{:04X}", draw.roll),
            "index_before": draw.index,
            "index_forced": forced_index,
            "k": draw.k,
        }),
    );
    map.insert("patches".to_owned(), json!(specs));
    map.insert("tape".to_owned(), json!(plan_facts.tape.to_string_lossy()));
    map.insert("tape_frames".to_owned(), json!(tape_len));
    map.insert("battle_first".to_owned(), json!(final_cap.window.0));
    map.insert("battle_last".to_owned(), json!(final_cap.window.1));
    map.insert("start_frame".to_owned(), json!(final_cap.start_frame));
    map.insert("start_ram".to_owned(), json!(start_ram));
    map.insert("start_ram_sha256".to_owned(), json!(start_ram_sha));
    map.insert("max_rounds".to_owned(), json!(args.max_rounds));
    map.insert("truncated".to_owned(), json!(final_cap.truncated()));
    map.insert("cut_frame".to_owned(), json!(final_cap.cut_frame));
    map.insert("rounds_captured".to_owned(), json!(rounds_captured));
    map.insert("durable".to_owned(), json!(durable.map(Durable::report)));
    map.insert("outcome".to_owned(), json!(final_cap.outcome));
    map.insert("enemies".to_owned(), json!(final_cap.enemies));
    map.insert("party".to_owned(), json!(final_cap.party));
    map.insert("vehicle_fighter_hp".to_owned(), json!(final_cap.vehicle_hp));
    map.insert("abilities".to_owned(), json!(final_cap.abilities));
    map.insert("rewards".to_owned(), json!(final_cap.rewards));
    map.insert(
        "trace".to_owned(),
        json!(final_cap.trace_path.to_string_lossy()),
    );
    map.insert("trace_sha256".to_owned(), json!(final_cap.trace_sha256));
    map.insert(
        "log".to_owned(),
        json!(final_cap.log_path.to_string_lossy()),
    );
    map.insert("log_sha256".to_owned(), json!(final_cap.log_sha256));
    map.insert("rerun_log".to_owned(), json!(rerun_log.to_string_lossy()));
    map.insert("rerun_log_sha256".to_owned(), json!(final_cap.log_sha256));
    map.insert("preview_status".to_owned(), json!(preview_status));
    map.insert("rng_trace_check".to_owned(), json!("passed"));
    map.insert("require_ability".to_owned(), json!(require_ability_strs));
    map.insert("require_ability_met".to_owned(), json!(missing.is_empty()));
    Ok(Value::Object(map))
}

/// Run the whole capture pipeline using the real [`ProcessOracleRunner`].
pub fn run(args: &ForceArgs) -> Result<i32, ForceError> {
    let runner = ProcessOracleRunner::new(None);
    run_with(args, &runner, None)
}

/// Run the whole capture pipeline with an injectable [`OracleRunner`].
pub fn run_with(
    args: &ForceArgs,
    runner: &dyn OracleRunner,
    repo_root_override: Option<&Path>,
) -> Result<i32, ForceError> {
    let out = args.out.clone();
    let layout = field_layout(&args.ram_map)?;
    let pack = Pack::load(&args.data_dir)?;
    let (formation, selector) = if let Some(ref event) = args.event {
        let f = parse_event(event, &pack)?;
        (f, event_selector(f - EVENT_BASE))
    } else {
        let form_str = args.formation.as_deref().ok_or_else(|| {
            ForceError("exactly one of --formation and --event is required".to_owned())
        })?;
        let f = parse_formation(form_str, &pack)?;
        let sel = choose_selector(&pack, f, args.vehicle)?;
        (f, sel)
    };
    if args.party_script.is_some() && selector.kind == "vehicle" {
        return Err(ForceError(
            "party scripts need an on-foot formation; this selector seats only the vehicle"
                .to_owned(),
        ));
    }
    if args.delay < 0 || args.repeats < 1 {
        return Err(ForceError(
            "--delay must be >= 0 and --repeats >= 1".to_owned(),
        ));
    }
    if args.max_rounds < 0 {
        return Err(ForceError(
            "--max-rounds must be >= 0 (0 = capture the whole battle)".to_owned(),
        ));
    }
    if !args.ram_patch.is_empty() && args.party_script.is_none() {
        return Err(ForceError(
            "--ram-patch fixtures require a validated --party-script".to_owned(),
        ));
    }
    let base_text = read_text_lf(&args.base_tape)?;
    let base_steps = expand_tape(&base_text).map_err(ForceError)?;
    let forced_index = if selector.kind == "event" {
        0
    } else {
        pack.entries_for(formation)
            .get(&selector.group)
            .and_then(|v| v.first())
            .copied()
            .unwrap_or(0) as i64
    };
    let cache = args.scout.clone().unwrap_or_else(|| out.join("scout.json"));
    let ram_map_tsv = match repo_root_override {
        Some(root) => join_rel(root, crate::force::runs::DEFAULT_RAM_MAP_TSV_REL),
        None => join_rel(
            &crate::host_binary::repo_root(),
            crate::force::runs::DEFAULT_RAM_MAP_TSV_REL,
        ),
    };
    let mut facts = scout_with(
        &args.base_tape,
        &base_text,
        &out,
        &cache,
        &ram_map_tsv,
        args.refresh_scout,
        args.dry_run || args.party_script.is_some(),
        &layout,
        runner,
    )?;
    let script = match &args.party_script {
        Some(path) => Some(preflight(
            path,
            &args.ram_patch,
            &args.runtime_pack,
            &facts,
        )?),
        None => None,
    };
    if args.prepare_script {
        script_capture::prepare(
            &out,
            args.scout.as_deref(),
            &mut facts,
            &base_steps,
            &ram_map_tsv,
            runner,
        )?;
        return Ok(0);
    }
    let mut plan_facts = plan(
        args,
        &pack,
        &layout,
        &selector,
        formation,
        &facts,
        &base_steps,
    )?;

    println!("{}", describe(&pack, formation));
    if selector.kind == "event" {
        println!("forced via {}", selector.label);
    } else {
        let group_len = pack.group_entries(selector.group)?.len();
        println!(
            "group {} via {}; entry {forced_index} of {group_len}",
            selector.group, selector.label
        );
    }
    let delay_note = if args.delay != 0 {
        format!(", delay {}", args.delay)
    } else {
        String::new()
    };
    println!(
        "base tape {}: first battle at f{}, so the tape is {} frames ({}{delay_note})",
        args.base_tape.display(),
        plan_facts.cut,
        tape_frames(&plan_facts.steps),
        args.policy
    );
    if selector.kind == "vehicle" {
        println!(
            "note: the vehicle tables are only reachable with Vehicle_Index set, so the vehicle \
             fights this battle alone (loc_78EE, ps4.asm:11408)"
        );
    }
    let stem = plan_facts.stem.clone();
    if args.dry_run {
        let patches_path = plan_facts.out.join(format!("{stem}.patches.txt"));
        let content = format!(
            "# selector patches only: --dry-run stops before the probe that measures\n\
             the draw frame the seed patch is placed against\n{}\n",
            plan_facts.selector_specs.join("\n")
        );
        fs::write(&patches_path, content)
            .map_err(|err| ForceError(format!("writing {}: {err}", patches_path.display())))?;
        println!(
            "dry run: wrote {} and {}",
            plan_facts.full_tape.display(),
            patches_path.display()
        );
        println!(
            "  selector patches: {}",
            plan_facts.selector_specs.join(" ")
        );
        return Ok(0);
    }

    let (draw, mut durable) = probe_phase(&ProbeParams {
        plan: &plan_facts,
        delay: args.delay,
        repeats: args.repeats as usize,
        policy: &args.policy,
        durable: args.durable,
        selector: &selector,
        pack: &pack,
        base_steps: &base_steps,
        layout: &layout,
        formation,
        ram_map_tsv: &ram_map_tsv,
        runner,
    })?;
    let (mut specs, mut lines) = if selector.kind == "event" {
        let s = patch_specs(
            &selector,
            facts.battle_first,
            &facts.cells,
            &layout,
            None,
            None,
        )?;
        let l = vec![
            format!("# --ram-patch list for {stem}"),
            format!(
                "# f{}: Event_Battle_Index, one frame after the encounter fires; it stays set for the whole battle",
                facts.battle_first + 1
            ),
        ];
        (s, l)
    } else {
        let s = patch_specs(
            &selector,
            facts.battle_first,
            &facts.cells,
            &layout,
            Some(&draw),
            Some(forced_index),
        )?;
        let l = vec![
            format!("# --ram-patch list for {stem}"),
            format!(
                "# f{}: the group selector, one frame after the encounter fires",
                facts.battle_first + 1
            ),
            format!(
                "# f{}: RNG_Seed's high word, one frame before the formation draw (K = {}, entry {forced_index})",
                draw.frame_before(),
                draw.k
            ),
            format!("# f{}: the selector cells written back", draw.frame + 1),
        ];
        (s, l)
    };
    if let Some(ref d) = durable {
        specs.extend(d.specs(&layout)?);
        let skipped = if d.skipped.is_empty() {
            String::new()
        } else {
            format!("; left alone: {}", d.skipped.join(", "))
        };
        lines.push(format!(
            "# f{}: the durable party patch, {} HP to {} - the frame the extractor reads the \
             battle's start state from{skipped}",
            d.frame,
            d.hp,
            d.cells.join(", ")
        ));
    }
    specs.extend(args.ram_patch.iter().cloned());
    let patch_file = plan_facts.out.join(format!("{stem}.patches.txt"));
    let patch_content = format!("{}\n{}\n", lines.join("\n"), specs.join("\n"));
    fs::write(&patch_file, &patch_content)
        .map_err(|err| ForceError(format!("writing {}: {err}", patch_file.display())))?;
    println!("patches: {}", specs.join("  "));

    let estimated_frame = durable.as_ref().map(|d| d.frame);
    if let Some(ref script) = script {
        let script_start = draw.frame + 1;
        script_capture::build(script_capture::PilotParams {
            plan: &mut plan_facts,
            scout_override: args.scout.as_deref(),
            ram_patches: &args.ram_patch,
            runtime_pack: &args.runtime_pack,
            repeats: args.repeats as usize,
            max_rounds: args.max_rounds,
            specs: &specs,
            script,
            script_start,
            repo_root_override,
        })?;
    }
    let (final_cap, preview_status) = capture_phase(CaptureParams {
        plan: &plan_facts,
        specs: &mut specs,
        draw: &draw,
        pack: &pack,
        selector: &selector,
        formation,
        max_rounds: args.max_rounds,
        has_party_script: args.party_script.is_some(),
        layout: &layout,
        durable: durable.as_mut(),
        ram_map_tsv: &ram_map_tsv,
        runner,
    })?;
    if let (Some(d), Some(est)) = (durable.as_ref(), estimated_frame)
        && d.frame != est
    {
        let est_file = plan_facts.out.join(format!("{stem}.estimated.patches.txt"));
        fs::write(&est_file, &patch_content)
            .map_err(|err| ForceError(format!("writing {}: {err}", est_file.display())))?;
        if let Some(last_line) = lines.last_mut() {
            *last_line = format!(
                "# f{}: the durable party patch, {} HP to {} - measured from the forced preview",
                d.frame,
                d.hp,
                d.cells.join(", ")
            );
        }
        let updated = format!("{}\n{}\n", lines.join("\n"), specs.join("\n"));
        fs::write(&patch_file, updated)
            .map_err(|err| ForceError(format!("writing {}: {err}", patch_file.display())))?;
    }

    let mut check_out = Vec::new();
    let check_status = rng_trace::check(&final_cap.trace_path, &final_cap.log_path, &mut check_out);
    print!("{}", String::from_utf8_lossy(&check_out));
    if check_status != 0 {
        eprintln!("force_battle: rng_trace check failed");
        return Ok(1);
    }

    let missing: Vec<String> = args
        .require_ability
        .iter()
        .filter(|&&val| {
            let suffix = format!("=0x{val:02X}");
            !final_cap.abilities.keys().any(|k| k.ends_with(&suffix))
        })
        .map(|&val| format!("0x{val:02X}"))
        .collect();
    let report = build_report(
        args,
        &pack,
        &selector,
        formation,
        forced_index,
        &facts,
        &plan_facts,
        &draw,
        &specs,
        &final_cap,
        preview_status,
        plan_facts.cut,
        &missing,
        durable.as_ref(),
    )?;
    let report_path = plan_facts.out.join("report.json");
    let mut report_text = serde_json::to_string_pretty(&report)
        .map_err(|err| ForceError(format!("serializing report: {err}")))?;
    report_text.push('\n');
    fs::write(&report_path, report_text)
        .map_err(|err| ForceError(format!("writing {}: {err}", report_path.display())))?;
    println!(
        "capture: f{}-{}, outcome {}, {} tape frames, two runs byte-identical",
        final_cap.window.0, final_cap.window.1, final_cap.outcome, report["tape_frames"]
    );
    println!("  trace {}", final_cap.trace_sha256);
    println!("  log   {}", final_cap.log_sha256);
    println!("  report {}", report_path.display());
    if !missing.is_empty() {
        let noun = if missing.len() == 1 { "y" } else { "ies" };
        eprintln!(
            "force_battle: required abilit{noun} {} never fired; try another --delay",
            missing.join(", ")
        );
        return Ok(1);
    }
    Ok(0)
}
