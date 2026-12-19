//! The probe phase: force the group, measure the draw, plan `--durable`.
//!
//! Direct port of `probe_phase` and `event_probe` in `rust/psiv-oracle/src/force/phases/`.

use std::fs;
use std::path::Path;

use crate::checks::Row;
use crate::fixture::{Log, enemies_loaded};
use crate::force::capture::enemies_at;
use crate::force::draw::{Draw, find_draw};
use crate::force::durable::{self, Durable};
use crate::force::errors::ForceError;
use crate::force::pack::{FieldLayout, Pack, describe, to_fixture_map};
use crate::force::phases::PlanFacts;
use crate::force::runs::{
    GROUPS, OracleRequest, OracleRunner, battle_window, by_frame, read_rows, seed_of,
};
use crate::force::selectors::Selector;
use crate::tape::{PROBE_REPEATS, Step, compose, emit_tape, tape_frames};

/// Inputs to [`probe_phase`].
pub struct ProbeParams<'a> {
    pub plan: &'a PlanFacts,
    pub delay: i64,
    pub repeats: usize,
    pub policy: &'a str,
    pub durable: bool,
    pub selector: &'a Selector,
    pub pack: &'a Pack,
    pub base_steps: &'a [Step],
    pub layout: &'a FieldLayout,
    pub formation: i64,
    pub ram_map_tsv: &'a Path,
    pub runner: &'a dyn OracleRunner,
}

/// Run the probe and hand back the draw and optional durable plan.
pub fn probe_phase(params: &ProbeParams<'_>) -> Result<(Draw, Option<Durable>), ForceError> {
    let steps = compose(
        params.base_steps,
        params.plan.cut,
        params.delay,
        params.repeats.min(PROBE_REPEATS),
        params.policy,
    )?;
    let tape = params
        .plan
        .out
        .join(format!("{}.probe.tape", params.plan.stem));
    fs::write(&tape, emit_tape(&steps, &params.plan.header))
        .map_err(|err| ForceError(format!("writing {}: {err}", tape.display())))?;
    let request = OracleRequest {
        tape,
        out_dir: params.plan.out.join("probe"),
        stem: params.plan.stem.clone(),
        patches: params.plan.selector_specs.clone(),
        groups: GROUPS.to_owned(),
        ram_map: params.ram_map_tsv.to_path_buf(),
        dump_ram: None,
    };
    let run = params.runner.run(&request)?;
    if run.status != 0 {
        return Err(ForceError(format!(
            "the probe run failed (exit {}):\n{}",
            run.status,
            run.stderr.trim()
        )));
    }
    let rows = read_rows(&run.log)?;
    let Some(window) = battle_window(&rows) else {
        return Err(ForceError(
            "the probe never entered a battle: the forced group patch did not survive to the load"
                .to_owned(),
        ));
    };
    if params.selector.kind == "event" {
        return event_probe(
            &rows,
            window,
            params.durable,
            params.pack,
            params.layout,
            params.formation,
        );
    }
    let trace_rows = read_rows(&run.trace)?;
    let draw = find_draw(&trace_rows, &rows, params.plan.cut)?;
    let drawn = params.pack.group_entries(params.selector.group)?[draw.index as usize];
    println!(
        "probe: the formation is drawn at f{} ({} call(s) that frame), roll ${:04X} & 31 = {} -> formation {drawn}, K = {}",
        draw.frame, draw.rows_in_frame, draw.roll, draw.index, draw.k
    );
    if tape_frames(&steps) < draw.frame {
        return Err(ForceError(format!(
            "the probe tape ({} frames) does not reach the draw at f{}",
            tape_frames(&steps),
            draw.frame
        )));
    }
    let indexed = by_frame(&rows)?;
    let before = indexed.get(&draw.frame_before()).copied();
    let before_seed = before.map(seed_of).transpose()?;
    if before_seed != Some(draw.seed_before) {
        return Err(ForceError(format!(
            "the seed at the draw (${:08X}) is not the seed the probe log holds at f{} (${:08X}): \
             a one-frame-earlier patch would not fix the draw",
            draw.seed_before,
            draw.frame_before(),
            before_seed.unwrap_or(0)
        )));
    }
    for row in &trace_rows {
        let f = row
            .get("frame")
            .and_then(|v| v.trim().parse::<i64>().ok())
            .unwrap_or(-1);
        if f == draw.frame_before() {
            return Err(ForceError(format!(
                "f{} has an UpdateRNGSeed2 call of its own, so the seed patch would break the trace's chain",
                draw.frame_before()
            )));
        }
    }
    let log = Log::new(rows.clone(), to_fixture_map(params.layout))?;
    let start = enemies_loaded(&log, window.0, window.1)?;
    let built = enemies_at(&rows, start)?;
    let expected = params.pack.enemies_of(drawn);
    if built != expected {
        return Err(ForceError(format!(
            "the probe built {built:?}, but group {}[{}] is formation {drawn} = {expected:?}: \
             the forcing model does not explain this run",
            params.selector.group, draw.index
        )));
    }
    let durable_plan = if params.durable {
        let forced_start = durable::forced_start_frame(
            start,
            built.len(),
            params.pack.enemies_of(params.formation).len(),
        );
        let plan = durable::plan_patch(
            &log,
            params.layout,
            forced_start,
            params.selector.vehicle,
            durable::DURABLE_HP,
            Some(draw.frame + 1),
        )?;
        let who = if params.selector.vehicle != 0 {
            "the vehicle".to_owned()
        } else {
            let names: Vec<&str> = plan
                .cells
                .iter()
                .step_by(2)
                .map(|cell| cell.split("_hp").next().unwrap_or(cell))
                .collect();
            if names.is_empty() {
                "nobody".to_owned()
            } else {
                names.join(", ")
            }
        };
        let skipped = if plan.skipped.is_empty() {
            String::new()
        } else {
            format!("; left alone: {}", plan.skipped.join(", "))
        };
        println!(
            "durable: {} HP to {who} at f{forced_start} (the frame the start state is read from), {} cell(s){skipped}",
            plan.hp,
            plan.cells.len()
        );
        Some(plan)
    } else {
        None
    };
    Ok((draw, durable_plan))
}

/// The probe of an event battle: the forced battle itself (no draw, no seed).
pub fn event_probe(
    rows: &[Row],
    window: (i64, i64),
    want_durable: bool,
    pack: &Pack,
    layout: &FieldLayout,
    formation: i64,
) -> Result<(Draw, Option<Durable>), ForceError> {
    let log = Log::new(rows.to_vec(), to_fixture_map(layout))?;
    let start = enemies_loaded(&log, window.0, window.1)?;
    let built = enemies_at(rows, start)?;
    let expected = pack.enemies_of(formation);
    if built != expected {
        return Err(ForceError(format!(
            "the probe built {built:?}, but {} is {expected:?}: \
             writing Event_Battle_Index did not give the boss formation",
            describe(pack, formation)
        )));
    }
    let draw = Draw {
        frame: start - built.len() as i64,
        hv: 0,
        frame_count: 0,
        seed_before: 0,
        roll: 0,
        index: 0,
        k: 0,
        rows_in_frame: 0,
    };
    println!(
        "probe: the {} is built by f{start} (no draw: Event_Battle_Index names it)",
        describe(pack, formation)
    );
    let durable_plan = if want_durable {
        let plan = durable::plan_patch(
            &log,
            layout,
            start,
            0,
            durable::DURABLE_HP,
            Some(draw.frame + 1),
        )?;
        let names: Vec<&str> = plan
            .cells
            .iter()
            .step_by(2)
            .map(|cell| cell.split("_hp").next().unwrap_or(cell))
            .collect();
        let who = if names.is_empty() {
            "nobody".to_owned()
        } else {
            names.join(", ")
        };
        let skipped = if plan.skipped.is_empty() {
            String::new()
        } else {
            format!("; left alone: {}", plan.skipped.join(", "))
        };
        println!(
            "durable: {} HP to {who} at f{start} (the frame the start state is read from), {} cell(s){skipped}",
            plan.hp,
            plan.cells.len()
        );
        Some(plan)
    } else {
        None
    };
    Ok((draw, durable_plan))
}
