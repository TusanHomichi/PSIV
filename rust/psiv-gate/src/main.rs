//! CLI entrypoint for PSIV gate tooling (`psiv-gate`).

#![forbid(unsafe_code)]

#[cfg(target_os = "linux")]
mod gate;

use std::env;
use std::io;
use std::process::ExitCode;

fn usage(program: &str) -> String {
    format!(
        "usage: {program} <command> [options]\n\
         commands: tree-rss"
    )
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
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
        "run-admitted" => gate::run_admitted(&args[2..]),
        "tree-rss" => {
            let mut stdout = io::stdout().lock();
            let mut stderr = io::stderr().lock();
            let code = psiv_gate::tree_rss::run_cli(&args[2..], &mut stdout, &mut stderr);
            ExitCode::from((code & 0xff) as u8)
        }
        other => {
            eprintln!("psiv-gate: unknown subcommand {other}");
            eprintln!("{}", usage(program));
            ExitCode::from(2)
        }
    }
}
