//! An argv-only compiler stand-in for the host manager. Both binaries
//! are linked by child processes. Parallel test forks can never inherit a
//! writable file handle on either executable from the test process.
#![forbid(unsafe_code)]

#[cfg(not(test))]
use std::fs::{self, OpenOptions};
#[cfg(not(test))]
use std::io::Write;
use std::path::Path;
#[cfg(test)]
use std::path::PathBuf;
#[cfg(not(test))]
use std::process::Command;

#[cfg(test)]
pub(super) enum FakeCcBehavior {
    Normal,
    Fail,
    IgnoreBuildId,
}

#[cfg(test)]
pub(super) fn fake_cc(
    dir: &Path,
    name: &str,
    counter: Option<&Path>,
    argv_log: Option<&Path>,
    behavior: FakeCcBehavior,
) -> PathBuf {
    let binary = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    let mut command = super::rustc(&super::source("compiler.rs"), &binary);
    for key in ["COUNT_BUILDS", "RECORD_ARGV", "COMPILER_ERROR", "IGNORE_ID"] {
        command.env_remove(key);
    }
    command.env("PROBE_SOURCE", super::program::source());
    if let Some(path) = counter {
        command.env("COUNT_BUILDS", path);
    }
    if let Some(path) = argv_log {
        command.env("RECORD_ARGV", path);
    }
    match behavior {
        FakeCcBehavior::Normal => {}
        FakeCcBehavior::Fail => {
            command.env("COMPILER_ERROR", "syntax error at synthetic line 1");
        }
        FakeCcBehavior::IgnoreBuildId => {
            command.env("IGNORE_ID", "1");
        }
    }
    let status = command.status().expect("compile the probe compiler");
    assert!(status.success());
    binary
}

#[cfg(not(test))]
fn main() {
    if let Some(path) = option_env!("COUNT_BUILDS") {
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        writeln!(file, "1").unwrap();
    }
    let args: Vec<_> = std::env::args().skip(1).collect();
    if let Some(path) = option_env!("RECORD_ARGV") {
        fs::write(path, args.join("\n")).unwrap();
    }
    if let Some(message) = option_env!("COMPILER_ERROR") {
        eprintln!("{message}");
        std::process::exit(7);
    }
    let out = args.windows(2).find(|arg| arg[0] == "-o").expect("output");
    let id = args
        .iter()
        .find_map(|arg| {
            arg.strip_prefix("-DPSIV_ORACLE_BUILD_ID=\"")?
                .strip_suffix('"')
        })
        .expect("missing or malformed build id");
    let id = if option_env!("IGNORE_ID").is_some() {
        "unknown"
    } else {
        id
    };
    let status = Command::new("rustc")
        // A missing lock must show up as duplicate invocations. Give
        // each linker its own intermediate names even under that fault.
        .arg(format!("-Cmetadata=probe{}", std::process::id()))
        .args(["--edition=2024", "-o", &out[1]])
        .arg(Path::new(env!("PROBE_SOURCE")))
        .env("SYNTHETIC_HOST_ID", id)
        .status()
        .expect("compile the stand-in host");
    assert!(status.success(), "rustc failed to link the host probe");
}
