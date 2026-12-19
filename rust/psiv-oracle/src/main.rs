//! CLI entry point for managing the headless PSIV oracle host binary.
//!
//! Supports the explicit subcommands (`ensure`, `build`, `fingerprint`, `rpc`)
//! and the direct `--path` / `--build-id` flags.
#![forbid(unsafe_code)]

use std::env;
use std::io::{self, Read};
use std::path::PathBuf;
use std::process::ExitCode;

use psiv_oracle::host_binary::{
    DEFAULT_BINARY_REL, DEFAULT_CC, DEFAULT_HOST_DIR_REL, HostConfig, RebuildPolicy, build, ensure,
    repo_root,
};
use serde::Deserialize;
use serde_json::json;

const USAGE: &str = "\
usage:
  psiv-oracle [--path | --build-id] [--binary PATH] [--host-dir DIR] [--cc CC] [--repo-root DIR] [--no-rebuild]
  psiv-oracle ensure [--path | --build-id] [--binary PATH] [--host-dir DIR] [--cc CC] [--repo-root DIR] [--no-rebuild]
  psiv-oracle build [--binary PATH] [--host-dir DIR] [--cc CC] [--repo-root DIR]
  psiv-oracle fingerprint [--host-dir DIR] [--repo-root DIR]
  psiv-oracle gen-ram-map [--repo-root DIR]
  psiv-oracle fixture --trace PATH --log PATH --out PATH [options]
  psiv-oracle force (--formation ID | --event IDX) --out DIR [options]
  psiv-oracle decode-layout <STATE> --output PATH [--label LABEL] [--expect-text TEXT]... [--title] [--grand-cross N]
  psiv-oracle reload-frames [options]
  psiv-oracle rng-trace check <trace.csv> <ram-log.csv>
  psiv-oracle priority-openings <capture|analyze> [options]
  psiv-oracle route [--pack DIR] --from-map N --from-cell X,Y --to-map N [--out FILE]
  psiv-oracle scene-loads --out NEW_DIR [--scenes 46 43 ...]
  psiv-oracle ship-flight [--out DIR] [--fades]
  psiv-oracle sweep [subcommand | options]
  psiv-oracle analyze-battle <log.csv> [--actions]
  psiv-oracle analyze-rng <log.csv> [--phases]
  psiv-oracle anim-sweep
  psiv-oracle damage-census [--runs N]
  psiv-oracle find-battle --prelude PATH --out PATH [options]
  psiv-oracle navigate --prelude PATH --to-map N --out PATH [options]
  psiv-oracle sweep-encounter <tape> <mark> <lo> <hi> <step> [options]
  psiv-oracle verify-checks <findings|battle-findings> <out-dir> [--repo-root DIR]
  psiv-oracle rpc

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

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "kebab-case", deny_unknown_fields)]
enum RpcRequest {
    Ensure {
        binary: Option<PathBuf>,
        host_dir: Option<PathBuf>,
        cc: Option<PathBuf>,
        repo_root: Option<PathBuf>,
        #[serde(default)]
        no_rebuild: bool,
    },
    Build {
        binary: Option<PathBuf>,
        host_dir: Option<PathBuf>,
        cc: Option<PathBuf>,
        repo_root: Option<PathBuf>,
    },
    Fingerprint {
        host_dir: Option<PathBuf>,
        repo_root: Option<PathBuf>,
    },
}

fn config_from_parts(
    binary: Option<PathBuf>,
    host_dir: Option<PathBuf>,
    cc: Option<PathBuf>,
    repo_root_override: Option<PathBuf>,
    no_rebuild: bool,
) -> HostConfig {
    let root = repo_root_override.unwrap_or_else(repo_root);
    let binary = binary.unwrap_or_else(|| root.join(DEFAULT_BINARY_REL));
    let host_dir = host_dir.unwrap_or_else(|| root.join(DEFAULT_HOST_DIR_REL));
    let cc = cc.unwrap_or_else(|| PathBuf::from(DEFAULT_CC));
    let rebuild = if no_rebuild {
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

fn build_config(cli: &Cli) -> HostConfig {
    config_from_parts(
        cli.binary.clone(),
        cli.host_dir.clone(),
        cli.cc.clone(),
        cli.repo_root.clone(),
        cli.no_rebuild,
    )
}

fn run_rpc() -> ExitCode {
    let mut input = String::new();
    if let Err(err) = io::stdin().read_to_string(&mut input) {
        let message = format!("reading RPC request: {err}");
        eprintln!("psiv-oracle rpc: {message}");
        println!("{}", json!({ "error": message, "kind": "io" }));
        return ExitCode::from(2);
    }
    let request: RpcRequest = match serde_json::from_str(&input) {
        Ok(req) => req,
        Err(err) => {
            let message = format!("invalid RPC request JSON: {err}");
            eprintln!("psiv-oracle rpc: {message}");
            println!("{}", json!({ "error": message, "kind": "invalid_request" }));
            return ExitCode::from(2);
        }
    };
    match request {
        RpcRequest::Ensure {
            binary,
            host_dir,
            cc,
            repo_root,
            no_rebuild,
        } => {
            let config = config_from_parts(binary, host_dir, cc, repo_root, no_rebuild);
            match ensure(&config) {
                Ok(host) => {
                    println!(
                        "{}",
                        json!({
                            "path": host.path().to_string_lossy(),
                            "build_id": host.build_id().as_str(),
                        })
                    );
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    let message = err.to_string();
                    eprintln!("oracle: {message}");
                    println!("{}", json!({ "error": message, "kind": err.kind() }));
                    ExitCode::FAILURE
                }
            }
        }
        RpcRequest::Build {
            binary,
            host_dir,
            cc,
            repo_root,
        } => {
            let config = config_from_parts(binary, host_dir, cc, repo_root, false);
            match build(&config) {
                Ok(built) => {
                    let summary = built.summary(config.repo_root.as_deref());
                    println!(
                        "{}",
                        json!({
                            "binary": built.binary.to_string_lossy(),
                            "fingerprint": built.fingerprint.as_str(),
                            "source_count": built.source_count,
                            "summary": summary,
                        })
                    );
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    let message = err.to_string();
                    eprintln!("psiv-oracle build: {message}");
                    println!("{}", json!({ "error": message, "kind": err.kind() }));
                    ExitCode::FAILURE
                }
            }
        }
        RpcRequest::Fingerprint {
            host_dir,
            repo_root,
        } => {
            let config = config_from_parts(None, host_dir, None, repo_root, false);
            match config.source_fingerprint() {
                Ok(fingerprint) => {
                    println!("{}", json!({ "fingerprint": fingerprint.as_str() }));
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    let message = err.to_string();
                    eprintln!("oracle: {message}");
                    println!("{}", json!({ "error": message, "kind": err.kind() }));
                    ExitCode::FAILURE
                }
            }
        }
    }
}

fn run(args: &[String]) -> ExitCode {
    match args.first().map(String::as_str) {
        Some("rpc") => {
            if args.len() > 1 {
                let extra = &args[1];
                let message = format!("rpc takes no positional or flag arguments (got {extra})");
                eprintln!("psiv-oracle: {message}\n{USAGE}");
                println!("{}", json!({ "error": message, "kind": "invalid_request" }));
                return ExitCode::from(2);
            }
            return run_rpc();
        }
        Some("gen-ram-map") => return psiv_oracle::gen_ram_map::run_cli(&args[1..]),
        Some("fixture") => return psiv_oracle::fixture::run_cli(&args[1..]),
        Some("force") => return psiv_oracle::force::run_cli(&args[1..]),
        Some("decode-layout") => return psiv_oracle::decode_layout::run_cli(&args[1..]),
        Some("reload-frames") => return psiv_oracle::reload_frames::run_cli(&args[1..]),
        Some("rng-trace") => return psiv_oracle::rng_trace::run_cli(&args[1..]),
        Some("priority-openings") => return psiv_oracle::priority_openings::run_cli(&args[1..]),
        Some("route") => return psiv_oracle::route::run_cli(&args[1..]),
        Some("scene-loads") => return psiv_oracle::scene_loads::run_cli(&args[1..]),
        Some("ship-flight") => return psiv_oracle::ship_flight::run_cli(&args[1..]),
        Some("sweep") => return dispatch_sweep(&args[1..]),
        Some("analyze-battle") => return psiv_oracle::scripts::analyze_battle::run_cli(&args[1..]),
        Some("analyze-rng") => return psiv_oracle::scripts::analyze_rng::run_cli(&args[1..]),
        Some("anim-sweep") => return psiv_oracle::scripts::anim_sweep::run_cli(&args[1..]),
        Some("damage-census") => return psiv_oracle::scripts::damage_census::run_cli(&args[1..]),
        Some("find-battle") => return psiv_oracle::scripts::find_battle::run_cli(&args[1..]),
        Some("navigate") => return psiv_oracle::scripts::navigate::run_cli(&args[1..]),
        Some("sweep-encounter") => {
            return psiv_oracle::scripts::sweep_encounter::run_cli(&args[1..]);
        }
        Some("verify-checks") => return psiv_oracle::verify_checks::run_cli(&args[1..]),
        _ => {}
    }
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

fn dispatch_sweep(args: &[String]) -> ExitCode {
    match args.first().map(String::as_str) {
        Some("air-castle") => psiv_oracle::sweep::air_castle::run_cli(&args[1..]),
        Some("arc") => psiv_oracle::sweep::arc::run_cli(&args[1..]),
        Some("coverage") => psiv_oracle::sweep::coverage::run_cli(&args[1..]),
        Some("endgame") => psiv_oracle::sweep::endgame::run_cli(&args[1..]),
        Some("event-bosses") => psiv_oracle::sweep::event_bosses::run_cli(&args[1..]),
        Some("forced-cases") => psiv_oracle::sweep::forced_cases::run_cli(&args[1..]),
        Some("manifest") => psiv_oracle::sweep::manifest::run_cli(&args[1..]),
        Some("observed") => psiv_oracle::sweep::observed::run_cli(&args[1..]),
        Some("player-abilities") => psiv_oracle::sweep::player_abilities::run_cli(&args[1..]),
        Some("reextract") => psiv_oracle::sweep::reextract::run_cli(&args[1..]),
        Some("route-abilities") => psiv_oracle::sweep::route_abilities::run_cli(&args[1..]),
        Some("zelan") => psiv_oracle::sweep::zelan::run_cli(&args[1..]),
        _ => psiv_oracle::sweep::cli::run_cli(args),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    run(&args)
}
