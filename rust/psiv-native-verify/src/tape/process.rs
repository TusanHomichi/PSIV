//! Observe the extension mapped by the supervised replay process.
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use super::evidence::{MappedExtension, format_utc_iso};
use super::runner::{TapeError, TapeRunConfig};
use crate::driver::DriverRun;
use crate::godot::GodotCommand;

pub(super) struct SupervisedReplay {
    pub(super) exit_code: i32,
    pub(super) elapsed_s: f64,
    pub(super) started_at_utc: String,
    pub(super) ended_at_utc: String,
    pub(super) mapped: Option<MappedExtension>,
    pub(super) interrupted: Option<String>,
}

pub(super) fn run_godot_supervised<F>(
    godot_cmd: &GodotCommand,
    config: &TapeRunConfig,
    env: &BTreeMap<String, String>,
    run_log: &Path,
    timeout: Duration,
    canonical_library: &Path,
    probe_mapped: &mut F,
) -> Result<SupervisedReplay, TapeError>
where
    F: FnMut(u32, &Path) -> Option<MappedExtension>,
{
    let mut mapped = None;
    let exec = DriverRun {
        root: &config.repo_root,
        pdeathsig_self_exe: config.pdeathsig_self_exe.as_deref(),
        cancel: config.cancel.as_deref(),
        timeout,
        timeout_grace: config.timeout_grace,
        cancel_grace: config.cancel_grace,
    }
    .run(godot_cmd, env, run_log, |pid| {
        if mapped.is_none() {
            mapped = probe_mapped(pid, canonical_library);
        }
    })
    .map_err(TapeError::Runtime)?;
    Ok(SupervisedReplay {
        exit_code: exec.exit_code(),
        elapsed_s: exec.elapsed.as_secs_f64(),
        started_at_utc: format_utc_iso(exec.started_at),
        ended_at_utc: format_utc_iso(exec.ended_at),
        mapped,
        interrupted: exec.interrupted,
    })
}
