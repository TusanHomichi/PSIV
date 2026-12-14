//! CLI entrypoint for PSIV gate tooling (`psiv-gate`).

#![forbid(unsafe_code)]

#[cfg(target_os = "linux")]
mod gate;
#[cfg(target_os = "linux")]
mod lock_cli;

use std::env;
use std::ffi::OsString;
use std::io;
use std::process::ExitCode;

fn usage(program: &str) -> String {
    format!(
        "usage: {program} <command> [options]\n\
         commands: tree-rss, worktree{}",
        if cfg!(target_os = "linux") {
            ", gate, lock, local-inputs"
        } else {
            ""
        }
    )
}

fn main() -> ExitCode {
    #[cfg(target_os = "linux")]
    if env::args_os().nth(1).is_some_and(|s| s == "lock") {
        return lock_cli::main(&env::args_os().skip(2).collect::<Vec<_>>());
    }
    let Ok(args) = env::args_os()
        .map(OsString::into_string)
        .collect::<Result<Vec<_>, _>>()
    else {
        eprintln!("psiv-gate: arguments to this command must be valid UTF-8");
        return ExitCode::from(2);
    };
    let program = args.first().map_or("psiv-gate", String::as_str);
    if args.len() < 2 {
        eprintln!("psiv-gate: missing required argument <command>");
        eprintln!("{}", usage(program));
        return ExitCode::from(2);
    }
    match args[1].as_str() {
        "-h" | "--help" => {
            println!("{}", usage(program));
            ExitCode::SUCCESS
        }
        #[cfg(target_os = "linux")]
        "gate" => gate::run_cli(&args[2..]),
        #[cfg(target_os = "linux")]
        "local-inputs" => ExitCode::from(psiv_gate::local_inputs::run_cli(&args[2..])),
        "tree-rss" => {
            let mut stdout = io::stdout().lock();
            let mut stderr = io::stderr().lock();
            let code = psiv_gate::tree_rss::run_cli(&args[2..], &mut stdout, &mut stderr);
            ExitCode::from((code & 0xff) as u8)
        }
        "worktree" => {
            let mut stdout = io::stdout().lock();
            let mut stderr = io::stderr().lock();
            let code = psiv_gate::worktree::run_cli(&args[2..], &mut stdout, &mut stderr);
            ExitCode::from((code & 0xff) as u8)
        }
        other => {
            eprintln!("psiv-gate: unknown subcommand {other}");
            eprintln!("{}", usage(program));
            ExitCode::from(2)
        }
    }
}
