//! CLI entrypoint for PSIV release packaging (`psiv-release`).

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use psiv_release::{
    ReleaseError, bevy,
    prune::{self, PruneOptions},
};

fn usage(program: &str) -> String {
    format!(
        "usage: {program} <command> [options]\n\
         commands: build, notices, assemble, check, smoke, prune-receipts"
    )
}

fn require_value(args: &[String], i: &mut usize, flag: &str) -> Result<String, i32> {
    if *i + 1 >= args.len() {
        eprintln!("release: missing value for {flag}");
        return Err(2);
    }
    *i += 1;
    Ok(args[*i].clone())
}

fn missing_arg(flag: &str) -> i32 {
    eprintln!("release: missing required argument {flag}");
    2
}

fn dispatch(sub: &str, args: &[String]) -> Result<i32, ReleaseError> {
    match sub {
        "build" => {
            let mut plat = None;
            let mut out = None;
            let mut i = 0;
            while i < args.len() {
                match args[i].as_str() {
                    "--platform" => {
                        plat = Some(
                            require_value(args, &mut i, "--platform")
                                .map_err(|_| ReleaseError("missing --platform".to_owned()))?,
                        )
                    }
                    "--out" => {
                        out = Some(PathBuf::from(
                            require_value(args, &mut i, "--out")
                                .map_err(|_| ReleaseError("missing --out".to_owned()))?,
                        ))
                    }
                    other => {
                        return Err(ReleaseError(format!("unknown argument for build: {other}")));
                    }
                }
                i += 1;
            }
            let platform = bevy::platform_by_name(
                plat.as_deref()
                    .ok_or_else(|| ReleaseError("missing --platform".to_owned()))?,
            )?;
            let out_dir = out.ok_or_else(|| ReleaseError("missing --out".to_owned()))?;
            let built = bevy::build(platform, &out_dir)?;
            for path in built.symbols {
                eprintln!("release: wrote symbols {}", path.display());
            }
            for path in built.binaries {
                eprintln!("release: built {}", path.display());
            }
            Ok(0)
        }
        "notices" => {
            let mut out = None;
            let mut i = 0;
            while i < args.len() {
                match args[i].as_str() {
                    "--out" => {
                        out = Some(PathBuf::from(
                            require_value(args, &mut i, "--out")
                                .map_err(|_| ReleaseError("missing --out".to_owned()))?,
                        ))
                    }
                    other => {
                        return Err(ReleaseError(format!(
                            "unknown argument for notices: {other}"
                        )));
                    }
                }
                i += 1;
            }
            let out = out.ok_or_else(|| ReleaseError("missing --out".to_owned()))?;
            for path in bevy::notices_cmd(&out)? {
                eprintln!("release: wrote {}", path.display());
            }
            Ok(0)
        }
        "assemble" => {
            let mut plat = None;
            let mut build_dir = None;
            let mut notices_dir = None;
            let mut version = None;
            let mut out = None;
            let mut i = 0;
            while i < args.len() {
                match args[i].as_str() {
                    "--platform" => {
                        plat = Some(
                            require_value(args, &mut i, "--platform")
                                .map_err(|_| ReleaseError("missing --platform".to_owned()))?,
                        )
                    }
                    "--build" => {
                        build_dir = Some(PathBuf::from(
                            require_value(args, &mut i, "--build")
                                .map_err(|_| ReleaseError("missing --build".to_owned()))?,
                        ))
                    }
                    "--notices" => {
                        notices_dir = Some(PathBuf::from(
                            require_value(args, &mut i, "--notices")
                                .map_err(|_| ReleaseError("missing --notices".to_owned()))?,
                        ))
                    }
                    "--version" => {
                        version = Some(
                            require_value(args, &mut i, "--version")
                                .map_err(|_| ReleaseError("missing --version".to_owned()))?,
                        )
                    }
                    "--out" => {
                        out = Some(PathBuf::from(
                            require_value(args, &mut i, "--out")
                                .map_err(|_| ReleaseError("missing --out".to_owned()))?,
                        ))
                    }
                    other => {
                        return Err(ReleaseError(format!(
                            "unknown argument for assemble: {other}"
                        )));
                    }
                }
                i += 1;
            }
            let platform = bevy::platform_by_name(
                plat.as_deref()
                    .ok_or_else(|| ReleaseError("missing --platform".to_owned()))?,
            )?;
            let archive = bevy::assemble(
                platform,
                &build_dir.ok_or_else(|| ReleaseError("missing --build".to_owned()))?,
                &notices_dir.ok_or_else(|| ReleaseError("missing --notices".to_owned()))?,
                &version.ok_or_else(|| ReleaseError("missing --version".to_owned()))?,
                &out.ok_or_else(|| ReleaseError("missing --out".to_owned()))?,
            )?;
            println!("{}", archive.display());
            Ok(0)
        }
        "check" => {
            let mut archive_path = None;
            let mut plat = None;
            let mut i = 0;
            while i < args.len() {
                match args[i].as_str() {
                    "--platform" => {
                        plat = Some(
                            require_value(args, &mut i, "--platform")
                                .map_err(|_| ReleaseError("missing --platform".to_owned()))?,
                        )
                    }
                    val if val.starts_with("--") => {
                        return Err(ReleaseError(format!("unknown argument for check: {val}")));
                    }
                    val => {
                        if archive_path.is_some() {
                            return Err(ReleaseError(format!(
                                "unexpected positional argument: {val}"
                            )));
                        }
                        archive_path = Some(PathBuf::from(val));
                    }
                }
                i += 1;
            }
            let archive =
                archive_path.ok_or_else(|| ReleaseError("missing archive path".to_owned()))?;
            let platform = bevy::platform_by_name(
                plat.as_deref()
                    .ok_or_else(|| ReleaseError("missing --platform".to_owned()))?,
            )?;
            let problems = bevy::check(&archive, platform)?;
            let name = archive
                .file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            for problem in &problems {
                eprintln!("release: {name}: {problem}");
            }
            if !problems.is_empty() {
                return Ok(1);
            }
            eprintln!("release: {name} holds exactly the release");
            Ok(0)
        }
        "smoke" => {
            let mut archive_path = None;
            let mut plat = None;
            let mut opts = bevy::BevySmokeOptions::default();
            let mut i = 0;
            while i < args.len() {
                match args[i].as_str() {
                    "--platform" => {
                        plat = Some(
                            require_value(args, &mut i, "--platform")
                                .map_err(|_| ReleaseError("missing --platform".to_owned()))?,
                        )
                    }
                    "--symbols" => {
                        opts.symbols_dir = Some(PathBuf::from(
                            require_value(args, &mut i, "--symbols")
                                .map_err(|_| ReleaseError("missing --symbols".to_owned()))?,
                        ))
                    }
                    "--failure-dir" => {
                        opts.failure_dir = Some(PathBuf::from(
                            require_value(args, &mut i, "--failure-dir")
                                .map_err(|_| ReleaseError("missing --failure-dir".to_owned()))?,
                        ))
                    }
                    "--no-keep-on-failure" => opts.keep_on_failure = false,
                    "--display" => {
                        opts.display = require_value(args, &mut i, "--display")
                            .map_err(|_| ReleaseError("missing --display".to_owned()))?
                    }
                    val if val.starts_with("--") => {
                        return Err(ReleaseError(format!("unknown argument for smoke: {val}")));
                    }
                    val => {
                        if archive_path.is_some() {
                            return Err(ReleaseError(format!(
                                "unexpected positional argument: {val}"
                            )));
                        }
                        archive_path = Some(PathBuf::from(val));
                    }
                }
                i += 1;
            }
            let archive =
                archive_path.ok_or_else(|| ReleaseError("missing archive path".to_owned()))?;
            let platform = bevy::platform_by_name(
                plat.as_deref()
                    .ok_or_else(|| ReleaseError("missing --platform".to_owned()))?,
            )?;
            let name = archive
                .file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            for line in bevy::smoke(&archive, platform, &opts)? {
                eprintln!("release: {line}");
            }
            eprintln!("release: {name} passes the smoke checks");
            Ok(0)
        }
        "prune-receipts" => {
            let mut opts = PruneOptions::default();
            let mut i = 0;
            while i < args.len() {
                match args[i].as_str() {
                    "--build-dir" => {
                        opts.build_dir = PathBuf::from(
                            require_value(args, &mut i, "--build-dir")
                                .map_err(|_| ReleaseError("missing --build-dir".to_owned()))?,
                        );
                    }
                    "--keep-last" => {
                        let raw = require_value(args, &mut i, "--keep-last")
                            .map_err(|_| ReleaseError("missing --keep-last".to_owned()))?;
                        opts.keep_last = raw.parse::<usize>().map_err(|_| {
                            ReleaseError(format!("invalid --keep-last value: {raw}"))
                        })?;
                    }
                    "--max-age-days" => {
                        let raw = require_value(args, &mut i, "--max-age-days")
                            .map_err(|_| ReleaseError("missing --max-age-days".to_owned()))?;
                        opts.max_age_days = raw.parse::<u64>().map_err(|_| {
                            ReleaseError(format!("invalid --max-age-days value: {raw}"))
                        })?;
                    }
                    "--dry-run" => opts.dry_run = true,
                    other => {
                        return Err(ReleaseError(format!(
                            "unknown argument for prune-receipts: {other}"
                        )));
                    }
                }
                i += 1;
            }
            let report = prune::prune_receipts(&opts)?;
            for item in &report.candidates {
                if report.dry_run {
                    println!("would prune {} ({} bytes)", item.path.display(), item.bytes);
                } else {
                    println!("pruned {} ({} bytes)", item.path.display(), item.bytes);
                }
            }
            if report.dry_run {
                println!(
                    "dry-run: {} receipt(s), {} bytes would be freed",
                    report.candidates.len(),
                    report.total_bytes
                );
            } else {
                println!(
                    "pruned {} receipt(s), {} bytes freed",
                    report.candidates.len(),
                    report.total_bytes
                );
            }
            Ok(0)
        }
        other => {
            eprintln!("release: unknown subcommand {other}");
            Ok(2)
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    let program = args.first().map_or("psiv-release", String::as_str);
    if args.len() < 2 || matches!(args[1].as_str(), "-h" | "--help") {
        eprintln!("{}", usage(program));
        return if args.len() < 2 {
            ExitCode::from(missing_arg("<command>") as u8)
        } else {
            ExitCode::SUCCESS
        };
    }
    match dispatch(&args[1], &args[2..]) {
        Ok(code) => ExitCode::from(code as u8),
        Err(err) => {
            eprintln!("release: {err}");
            ExitCode::from(1)
        }
    }
}
