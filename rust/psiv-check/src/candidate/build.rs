//! Build the release tools once and check what Cargo actually produced.

use std::{
    fs::{self, File},
    io::Write,
    path::Path,
    process::Stdio,
};

use psiv_gate::{
    cargo_artifacts::{self, Product},
    reservation::{Request, Reservation},
};

use super::{
    Config, StepSpec, direct_step_command, heavy_lock_path,
    steps::{product_dir, release_binary},
};

fn products(config: &Config, target: &Path) -> Vec<Product> {
    let binary = |name| {
        let path = release_binary(Some(target), name);
        Product::binary(name, config.root.join(path))
    };
    let mut list = vec![binary("psiv-campaign")];
    if config.native_verify_binary.is_none() {
        list.push(binary("psiv-native-verify"));
    }
    if config.gate_binary.is_none() {
        list.push(binary("psiv-gate"));
    }
    list
}

pub(super) fn run(
    config: &Config,
    step: &StepSpec,
    class: &str,
    log_rel: &Path,
    stderr: &mut dyn Write,
) -> Result<i32, String> {
    let request = Request {
        class,
        priority: false,
        slots: 1,
    };
    let lock_path = heavy_lock_path(config)?;
    let target = product_dir(
        log_rel.parent().ok_or("missing run directory")?,
        config.target_dir.as_deref(),
    );
    let absolute = config.root.join(&target);
    // Claim just the last component exclusively. If two checkouts share a
    // timestamp, short SHA and target directory, neither can replace the other.
    fs::create_dir_all(absolute.parent().ok_or("missing target parent")?)
        .and_then(|()| fs::create_dir(&absolute))
        .map_err(|e| format!("cannot reserve {}: {e}", absolute.display()))?;
    let mut command = direct_step_command(&config.root, step);
    let report = cargo_artifacts::capture(&config.root, &mut command)
        .map_err(|e| format!("cannot capture build products: {e}"))?;
    let path = config.root.join(log_rel);
    let mut log =
        File::create_new(&path).map_err(|e| format!("cannot create {}: {e}", path.display()))?;
    command
        .stdin(Stdio::null())
        .stderr(log.try_clone().map_err(|e| e.to_string())?);
    let status =
        Reservation::run_configured_command(&lock_path, request, &mut command, None, stderr);
    let code = match status {
        Ok(code) => code,
        Err(message) => {
            // Refused admission never ran Cargo. Keep the build log absent.
            fs::remove_file(&path)
                .map_err(|e| format!("{message}; cannot remove {}: {e}", path.display()))?;
            return Err(message);
        }
    };
    if code == 0
        && let Err(error) =
            cargo_artifacts::verify(report, &config.root, &products(config, &target))
    {
        let _ = writeln!(log, "{error}");
        return Err(error);
    }
    Ok(i32::from(code))
}
