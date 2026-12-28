//! `psiv-pack <rom> <pack>`: see the library's documentation for the
//! interface the setup screen reads.

mod mods_cli;
mod verify_cli;

use std::io::Write as _;
use std::path::Path;
use std::process::ExitCode;

use psiv_pack::{PackError, Rom, SECTIONS, build_pack, claims, default_workers, diff, install};

const USAGE: &str = "usage: psiv-pack <rom> <pack> | psiv-pack sandbox <out-dir> | psiv-pack verify <pack-dir> | psiv-pack --claims | psiv-pack diff [-q|--quiet] [--max-diffs N] <pack-a> <pack-b> | psiv-pack mod <init|diff|check|test|inspect|validate|scaffold|map-export|map-import|schema> ...";

fn run_diff(args: &[String]) -> Result<ExitCode, PackError> {
    let mut quiet = false;
    let mut max_diffs: usize = 20;
    let mut packs: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "-q" || arg == "--quiet" {
            quiet = true;
        } else if let Some(val) = arg.strip_prefix("--max-diffs=") {
            max_diffs = val
                .parse::<usize>()
                .map_err(|_| PackError(format!("invalid --max-diffs value: {val}")))?;
        } else if arg == "--max-diffs" {
            i += 1;
            let val = args
                .get(i)
                .ok_or_else(|| PackError("--max-diffs requires a value".into()))?;
            max_diffs = val
                .parse::<usize>()
                .map_err(|_| PackError(format!("invalid --max-diffs value: {val}")))?;
        } else if arg.starts_with('-') {
            return Err(PackError(format!(
                "unknown option for diff: {arg}\n{USAGE}"
            )));
        } else {
            packs.push(arg.clone());
        }
        i += 1;
    }
    let [pack_a, pack_b] = packs.as_slice() else {
        return Err(PackError(USAGE.into()));
    };
    let result = diff::compare_packs(Path::new(pack_a), Path::new(pack_b))?;
    print!("{}", diff::format_report(&result, quiet, max_diffs));
    Ok(if result.has_differences() {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    })
}

fn run(args: &[String]) -> Result<ExitCode, PackError> {
    if let Some((first, rest)) = args.split_first() {
        if first == "mod" {
            return mods_cli::run_mod(rest);
        }
        if first == "verify" {
            return verify_cli::run_verify(rest);
        }
        if first == "diff" {
            return run_diff(rest);
        }
    }
    match args {
        [flag] if flag == "--help" || flag == "-h" => {
            println!("{USAGE}");
            Ok(ExitCode::SUCCESS)
        }
        [cmd, out_dir] if cmd == "sandbox" => {
            psiv_pack::sandbox::build_sandbox_pack(Path::new(out_dir))?;
            println!("generated sandbox pack at {out_dir}");
            Ok(ExitCode::SUCCESS)
        }
        [flag] if flag == "--claims" => {
            println!("{}", psiv_pack::json::dumps(&claims(SECTIONS), true));
            Ok(ExitCode::SUCCESS)
        }
        [rom, pack] if !rom.starts_with("--") && !pack.starts_with("--") => {
            let rom = Rom::read(Path::new(rom))?;
            let stdout = std::io::stdout();
            let installed = install::install_atomically(Path::new(pack), |root| {
                build_pack(
                    &rom,
                    root,
                    SECTIONS,
                    default_workers(),
                    |done, total, name| {
                        let mut out = stdout.lock();
                        let _ = writeln!(out, "progress {done}/{total} {name}");
                        let _ = out.flush();
                    },
                )
            })?;
            for warning in installed.warnings {
                eprintln!("psiv-pack: warning: {warning}");
            }
            println!("installed {pack}");
            Ok(ExitCode::SUCCESS)
        }
        _ => Err(PackError(USAGE.into())),
    }
}

fn main() -> ExitCode {
    let os_args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    let is_mod = os_args
        .first()
        .is_some_and(|a| a == std::ffi::OsStr::new("mod"));
    let want_json = os_args.iter().any(|a| a == std::ffi::OsStr::new("--json"));
    let mut args = Vec::with_capacity(os_args.len());
    for raw in os_args {
        match raw.into_string() {
            Ok(s) => args.push(s),
            Err(bad) => {
                let msg = format!(
                    "non-UTF-8 command-line argument: `{}`",
                    bad.to_string_lossy()
                );
                if is_mod && want_json {
                    let payload = serde_json::json!({ "ok": false, "error": msg });
                    if let Ok(text) = serde_json::to_string_pretty(&payload) {
                        println!("{text}");
                    }
                } else {
                    eprintln!("psiv-pack: error: {msg}");
                }
                return ExitCode::from(2);
            }
        }
    }
    match run(&args) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("psiv-pack: error: {error}");
            ExitCode::from(2)
        }
    }
}
