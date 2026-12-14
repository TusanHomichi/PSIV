//! CLI entry point for managing the headless PSIV oracle host binary.
//!
//! Supports both the explicit subcommands (`ensure`, `build`, `fingerprint`)
//! and the direct `--path` / `--build-id` flags matching `oracle/host_binary.py`.
#![forbid(unsafe_code)]

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use psiv_oracle::host_binary::{
    DEFAULT_BINARY_REL, DEFAULT_CC, DEFAULT_HOST_DIR_REL, HostConfig, RebuildPolicy, build, ensure,
    repo_root,
};

const USAGE: &str = "\
usage:
  psiv-oracle [--path | --build-id] [--binary PATH] [--host-dir DIR] [--cc CC] [--repo-root DIR] [--no-rebuild]
  psiv-oracle ensure [--path | --build-id] [--binary PATH] [--host-dir DIR] [--cc CC] [--repo-root DIR] [--no-rebuild]
  psiv-oracle build [--binary PATH] [--host-dir DIR] [--cc CC] [--repo-root DIR]
  psiv-oracle fingerprint [--host-dir DIR] [--repo-root DIR]

options:
  --path            print the ensured host binary path (default for ensure)
  --build-id        print the fingerprint the ensured host binary reports
  --binary PATH     target host executable (default: oracle/bin/psiv_oracle)
  --host-dir DIR    host C source directory (default: oracle/host)
  --cc CC           C compiler executable (default: gcc)
  --repo-root DIR   repository root for defaults and diagnostic paths
  --no-rebuild      refuse to rebuild a stale host (same as PSIV_ORACLE_NO_REBUILD=1)
  -h, --help        show this help text";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CommandKind {
    Ensure,
    Build,
    Fingerprint,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EnsureOutput {
    Path,
    BuildId,
}

struct Cli {
    command: CommandKind,
    output: EnsureOutput,
    binary: Option<PathBuf>,
    host_dir: Option<PathBuf>,
    cc: Option<PathBuf>,
    repo_root: Option<PathBuf>,
    no_rebuild: bool,
    help: bool,
}

fn require_value(args: &[String], index: &mut usize, flag: &str) -> Result<String, String> {
    if *index + 1 >= args.len() {
        return Err(format!("missing value for {flag}"));
    }
    *index += 1;
    Ok(args[*index].clone())
}

fn parse_args(args: &[String]) -> Result<Cli, String> {
    let mut index = 0;
    let command = match args.first().map(String::as_str) {
        Some("ensure") => {
            index = 1;
            CommandKind::Ensure
        }
        Some("build") => {
            index = 1;
            CommandKind::Build
        }
        Some("fingerprint") => {
            index = 1;
            CommandKind::Fingerprint
        }
        _ => CommandKind::Ensure,
    };

    let mut seen_path = false;
    let mut seen_build_id = false;
    let mut binary = None;
    let mut host_dir = None;
    let mut cc = None;
    let mut repo_root_override = None;
    let mut no_rebuild = false;
    let mut help = false;

    while index < args.len() {
        let arg = args[index].as_str();
        match arg {
            "-h" | "--help" => {
                help = true;
            }
            "--path" => {
                if command != CommandKind::Ensure {
                    return Err("--path is only valid with ensure".to_owned());
                }
                seen_path = true;
            }
            "--build-id" => {
                if command != CommandKind::Ensure {
                    return Err("--build-id is only valid with ensure".to_owned());
                }
                seen_build_id = true;
            }
            "--binary" => {
                if command == CommandKind::Fingerprint {
                    return Err("--binary is not valid with fingerprint".to_owned());
                }
                binary = Some(PathBuf::from(require_value(args, &mut index, "--binary")?));
            }
            "--host-dir" => {
                host_dir = Some(PathBuf::from(require_value(
                    args,
                    &mut index,
                    "--host-dir",
                )?));
            }
            "--cc" => {
                if command == CommandKind::Fingerprint {
                    return Err("--cc is not valid with fingerprint".to_owned());
                }
                cc = Some(PathBuf::from(require_value(args, &mut index, "--cc")?));
            }
            "--repo-root" => {
                repo_root_override = Some(PathBuf::from(require_value(
                    args,
                    &mut index,
                    "--repo-root",
                )?));
            }
            "--no-rebuild" => {
                if command != CommandKind::Ensure {
                    return Err("--no-rebuild is only valid with ensure".to_owned());
                }
                no_rebuild = true;
            }
            other => {
                return Err(format!("unknown argument: {other}"));
            }
        }
        index += 1;
    }

    if seen_path && seen_build_id {
        return Err("--path and --build-id are mutually exclusive".to_owned());
    }
    let output = if seen_build_id {
        EnsureOutput::BuildId
    } else {
        EnsureOutput::Path
    };

    Ok(Cli {
        command,
        output,
        binary,
        host_dir,
        cc,
        repo_root: repo_root_override,
        no_rebuild,
        help,
    })
}

fn build_config(cli: &Cli) -> HostConfig {
    let root = cli.repo_root.clone().unwrap_or_else(repo_root);
    let binary = cli
        .binary
        .clone()
        .unwrap_or_else(|| root.join(DEFAULT_BINARY_REL));
    let host_dir = cli
        .host_dir
        .clone()
        .unwrap_or_else(|| root.join(DEFAULT_HOST_DIR_REL));
    let cc = cli.cc.clone().unwrap_or_else(|| PathBuf::from(DEFAULT_CC));
    let rebuild = if cli.no_rebuild {
        RebuildPolicy::Refuse
    } else {
        RebuildPolicy::FromEnv
    };
    HostConfig {
        binary,
        host_dir,
        repo_root: Some(root),
        cc,
        rebuild,
    }
}

fn run(args: &[String]) -> ExitCode {
    let cli = match parse_args(args) {
        Ok(cli) => cli,
        Err(err) => {
            eprintln!("psiv-oracle: {err}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    if cli.help {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let config = build_config(&cli);
    match cli.command {
        CommandKind::Ensure => match ensure(&config) {
            Ok(host) => {
                match cli.output {
                    EnsureOutput::Path => println!("{}", host.path().display()),
                    EnsureOutput::BuildId => println!("{}", host.build_id()),
                }
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("oracle: {err}");
                ExitCode::FAILURE
            }
        },
        CommandKind::Build => match build(&config) {
            Ok(built) => {
                println!("{}", built.summary(config.repo_root.as_deref()));
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("psiv-oracle build: {err}");
                ExitCode::FAILURE
            }
        },
        CommandKind::Fingerprint => match config.source_fingerprint() {
            Ok(fingerprint) => {
                println!("{fingerprint}");
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("oracle: {err}");
                ExitCode::FAILURE
            }
        },
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    run(&args)
}
