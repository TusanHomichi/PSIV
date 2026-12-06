//! `psiv-pack <rom> <pack>`: see the library's documentation for the
//! interface the setup screen reads.

mod mods_cli;

use std::io::Write as _;
use std::path::Path;
use std::process::ExitCode;

use psiv_pack::{PackError, Rom, SECTIONS, build_pack, claims, default_workers, install};

const USAGE: &str = "usage: psiv-pack <rom> <pack> | psiv-pack sandbox <out-dir> | psiv-pack --claims | psiv-pack mod <init|diff|check|schema> ...";

fn run(args: &[String]) -> Result<(), PackError> {
    if let Some((first, rest)) = args.split_first()
        && first == "mod"
    {
        return mods_cli::run_mod(rest);
    }
    match args {
        [cmd, out_dir] if cmd == "sandbox" => {
            psiv_pack::sandbox::build_sandbox_pack(Path::new(out_dir))?;
            println!("generated sandbox pack at {out_dir}");
            Ok(())
        }
        [flag] if flag == "--claims" => {
            println!("{}", psiv_pack::json::dumps(&claims(SECTIONS), true));
            Ok(())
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
            Ok(())
        }
        _ => Err(PackError(USAGE.into())),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("psiv-pack: error: {error}");
            ExitCode::from(2)
        }
    }
}
