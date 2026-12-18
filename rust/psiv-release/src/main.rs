//! CLI entrypoint for PSIV release packaging (`psiv-release`).

use std::env;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use psiv_release::{
    ReleaseError, assemble, bevy, build, godot, linux_runtime, notices, platform_by_name,
    prune::{self, PruneOptions},
    smoke::{self, SmokeOptions},
    system_run,
};

fn usage(program: &str) -> String {
    format!(
        "usage: {program} <command> [options]\n\
         commands: build, install-godot, export, notices, assemble, check, smoke, linux-runtime, prune-receipts, bevy-build, bevy-notices, bevy-assemble, bevy-check, bevy-smoke"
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

fn default_godot_cache_dir() -> PathBuf {
    let base = env::var_os("TMPDIR")
        .or_else(|| env::var_os("TEMP"))
        .or_else(|| env::var_os("TMP"))
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let tmp = psiv_testkit::scratch_dir("godot-cache");
            tmp.path()
                .parent()
                .map_or_else(|| PathBuf::from("/tmp"), Path::to_path_buf)
        });
    base.join("psiv-godot")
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
            let platform = platform_by_name(
                plat.as_deref()
                    .ok_or_else(|| ReleaseError("missing --platform".to_owned()))?,
            )?;
            let out_dir = out.ok_or_else(|| ReleaseError("missing --out".to_owned()))?;
            let paths = build::build(platform, &out_dir)?;
            if platform.name == "linux" {
                let mut runner = system_run;
                let (debug_paths, manifest_path) =
                    build::preserve_linux_symbols(&paths, Some(&out_dir), &mut runner)?;
                build::check_glibc(&paths, &mut runner)?;
                for p in debug_paths {
                    eprintln!("release: wrote symbols {}", p.display());
                }
                eprintln!("release: wrote symbols {}", manifest_path.display());
            }
            for p in paths {
                eprintln!("release: built {}", p.display());
            }
            Ok(0)
        }
        "install-godot" => {
            let mut dir = None;
            let mut cache = default_godot_cache_dir();
            let mut i = 0;
            while i < args.len() {
                match args[i].as_str() {
                    "--dir" => {
                        dir = Some(PathBuf::from(
                            require_value(args, &mut i, "--dir")
                                .map_err(|_| ReleaseError("missing --dir".to_owned()))?,
                        ))
                    }
                    "--cache" => {
                        cache = PathBuf::from(
                            require_value(args, &mut i, "--cache")
                                .map_err(|_| ReleaseError("missing --cache".to_owned()))?,
                        )
                    }
                    other => {
                        return Err(ReleaseError(format!(
                            "unknown argument for install-godot: {other}"
                        )));
                    }
                }
                i += 1;
            }
            let dir = dir.ok_or_else(|| ReleaseError("missing --dir".to_owned()))?;
            let editor = godot::install_godot(&dir, &cache)?;
            println!("{}", editor.display());
            Ok(0)
        }
        "export" => {
            let mut libraries = None;
            let mut out = None;
            let mut failure_dir = None;
            let mut keep_on_failure = true;
            let mut i = 0;
            while i < args.len() {
                match args[i].as_str() {
                    "--libraries" => {
                        libraries = Some(PathBuf::from(
                            require_value(args, &mut i, "--libraries")
                                .map_err(|_| ReleaseError("missing --libraries".to_owned()))?,
                        ))
                    }
                    "--out" => {
                        out = Some(PathBuf::from(
                            require_value(args, &mut i, "--out")
                                .map_err(|_| ReleaseError("missing --out".to_owned()))?,
                        ))
                    }
                    "--failure-dir" => {
                        failure_dir = Some(PathBuf::from(
                            require_value(args, &mut i, "--failure-dir")
                                .map_err(|_| ReleaseError("missing --failure-dir".to_owned()))?,
                        ))
                    }
                    "--no-keep-on-failure" => keep_on_failure = false,
                    other => {
                        return Err(ReleaseError(format!(
                            "unknown argument for export: {other}"
                        )));
                    }
                }
                i += 1;
            }
            let libraries =
                libraries.ok_or_else(|| ReleaseError("missing --libraries".to_owned()))?;
            let out = out.ok_or_else(|| ReleaseError("missing --out".to_owned()))?;
            for (name, path) in
                build::export(&libraries, &out, failure_dir.as_deref(), keep_on_failure)?
            {
                eprintln!("release: exported {name} to {}", path.display());
            }
            Ok(0)
        }
        "notices" => {
            let mut godot_json = None;
            let mut out = None;
            let mut i = 0;
            while i < args.len() {
                match args[i].as_str() {
                    "--godot" => {
                        godot_json = Some(PathBuf::from(
                            require_value(args, &mut i, "--godot")
                                .map_err(|_| ReleaseError("missing --godot".to_owned()))?,
                        ))
                    }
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
            let godot_json =
                godot_json.ok_or_else(|| ReleaseError("missing --godot".to_owned()))?;
            let out = out.ok_or_else(|| ReleaseError("missing --out".to_owned()))?;
            for path in notices::notices_cmd(&godot_json, &out)? {
                eprintln!("release: wrote {}", path.display());
            }
            Ok(0)
        }
        "assemble" => {
            let mut plat = None;
            let mut export_dir = None;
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
                    "--export" => {
                        export_dir = Some(PathBuf::from(
                            require_value(args, &mut i, "--export")
                                .map_err(|_| ReleaseError("missing --export".to_owned()))?,
                        ))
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
            let platform = platform_by_name(
                plat.as_deref()
                    .ok_or_else(|| ReleaseError("missing --platform".to_owned()))?,
            )?;
            let archive = assemble::assemble(
                platform,
                &export_dir.ok_or_else(|| ReleaseError("missing --export".to_owned()))?,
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
            let platform = platform_by_name(
                plat.as_deref()
                    .ok_or_else(|| ReleaseError("missing --platform".to_owned()))?,
            )?;
            let problems = assemble::check(&archive, platform)?;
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
            let mut opts = SmokeOptions::default();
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
                    "--rendering-driver" => {
                        opts.rendering_driver =
                            Some(require_value(args, &mut i, "--rendering-driver").map_err(
                                |_| ReleaseError("missing --rendering-driver".to_owned()),
                            )?)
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
            let platform = platform_by_name(
                plat.as_deref()
                    .ok_or_else(|| ReleaseError("missing --platform".to_owned()))?,
            )?;
            let name = archive
                .file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            for line in smoke::smoke(&archive, platform, &opts)? {
                eprintln!("release: {line}");
            }
            eprintln!("release: {name} starts and runs its pack builder");
            Ok(0)
        }
        "bevy-build" => {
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
                        return Err(ReleaseError(format!(
                            "unknown argument for bevy-build: {other}"
                        )));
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
        "bevy-notices" => {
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
                            "unknown argument for bevy-notices: {other}"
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
        "bevy-assemble" => {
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
                            "unknown argument for bevy-assemble: {other}"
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
        "bevy-check" => {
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
                        return Err(ReleaseError(format!(
                            "unknown argument for bevy-check: {val}"
                        )));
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
            eprintln!("release: {name} holds exactly the Bevy release");
            Ok(0)
        }
        "bevy-smoke" => {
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
                        return Err(ReleaseError(format!(
                            "unknown argument for bevy-smoke: {val}"
                        )));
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
            eprintln!("release: {name} passes the Bevy smoke checks");
            Ok(0)
        }
        "linux-runtime" => Ok(linux_runtime::run_exec(args)),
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
