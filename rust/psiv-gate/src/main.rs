//! CLI entrypoint for PSIV gate tooling (`psiv-gate`).

#![forbid(unsafe_code)]

#[cfg(target_os = "linux")]
mod gate;
#[cfg(target_os = "linux")]
mod lock_cli;
#[cfg(target_os = "linux")]
mod pr_gate;

use std::env;
use std::ffi::OsString;
use std::io;
use std::process::ExitCode;

fn usage(program: &str) -> String {
    format!(
        "usage: {program} <command> [options]\n\
         commands: tree-rss, worktree{}",
        if cfg!(target_os = "linux") {
            ", gate, helpers, lock, local-inputs, pr-gate"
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
        "pr-gate" => pr_gate::run_cli(&args[2..]),
        #[cfg(target_os = "linux")]
        "local-inputs" => supervised("local inputs", &args[2..], psiv_gate::local_inputs::run_cli),
        #[cfg(target_os = "linux")]
        "helpers" => supervised("helpers", &args[2..], psiv_gate::helpers::run_cli),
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

#[cfg(target_os = "linux")]
fn supervised(label: &str, args: &[String], run: fn(&[String]) -> u8) -> ExitCode {
    use psiv_gate::supervise;
    if let Err(err) = supervise::install().and_then(|()| supervise::protect_descriptors()) {
        eprintln!("{label}: cannot supervise commands: {err}");
        return ExitCode::from(126);
    }
    let code = run(args);
    supervise::stop_descendants();
    match supervise::stopped() {
        Ok(Some(signal)) => {
            eprintln!("{label}: stopped by signal {signal}");
            ExitCode::from(128 + signal)
        }
        Ok(None) => ExitCode::from(code),
        Err(err) => {
            eprintln!("{label}: cannot determine stop signal: {err}");
            ExitCode::from(126)
        }
    }
}
