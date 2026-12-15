#![forbid(unsafe_code)]

use std::ffi::OsString;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use psiv_native_verify::certification::{HandoffMode, PDEATHSIG_SUBCOMMAND};
use psiv_native_verify::order::OrderPaths;
use serde_json::{Value, json};

const USAGE: &str = "\
usage: psiv-native-verify
       psiv-native-verify alarm <DIRECTORY>
       psiv-native-verify certify [OPTIONS]
       psiv-native-verify ending <staff|credits> [OPTIONS]
       psiv-native-verify flash-attack [OPTIONS]
       psiv-native-verify godot [OPTIONS] [check | prepare | pin | run | exit-leaks]
       psiv-native-verify order --source <FILE> --ordered <FILE> --route <FILE> --oracle-ram <FILE> --oracle-frames <DIR> --out <FILE>
       psiv-native-verify route [OPTIONS]
       psiv-native-verify tape [OPTIONS]
       psiv-native-verify zema <DIRECTORY> --pack <DIR>";

fn read_stdin() -> Result<String, String> {
    let mut text = String::new();
    io::stdin()
        .read_to_string(&mut text)
        .map_err(|error| error.to_string())?;
    Ok(text)
}

fn run_native() -> ExitCode {
    let result = read_stdin()
        .and_then(|text| serde_json::from_str::<Value>(&text).map_err(|e| e.to_string()))
        .and_then(|request| {
            if request["operation"] == "identity" {
                Ok(psiv_native_verify::identity::build_inputs())
            } else {
                psiv_native_verify::exchange(&request)
            }
        });
    match result {
        Ok(value) => {
            println!("{value}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            println!("{}", json!({"error": error}));
            ExitCode::FAILURE
        }
    }
}

fn usage_error(message: Option<&str>) -> ExitCode {
    if let Some(message) = message {
        eprintln!("psiv-native-verify: {message}");
    }
    eprintln!("{USAGE}");
    ExitCode::from(2)
}

fn take_flag_value(
    args: &[String],
    index: &mut usize,
    flag: &str,
    inline: Option<&str>,
    slot: &mut Option<PathBuf>,
) -> Result<(), String> {
    if slot.is_some() {
        return Err(format!("duplicate option {flag}"));
    }
    let value = match inline {
        Some(value) => value,
        None => {
            *index += 1;
            args.get(*index)
                .map(String::as_str)
                .ok_or_else(|| format!("{flag} requires a value"))?
        }
    };
    *slot = Some(PathBuf::from(value));
    Ok(())
}

fn run_alarm(args: &[String]) -> ExitCode {
    let directory = match args {
        [flag] if flag == "-h" || flag == "--help" => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        [sep, dir] if sep == "--" => Path::new(dir),
        [dir] if !dir.starts_with('-') => Path::new(dir),
        _ => return usage_error(Some("alarm expects <DIRECTORY>")),
    };
    match psiv_native_verify::alarm::run_directory(directory) {
        Ok((verdict, output)) => {
            let status = if verdict.complete { "PASS" } else { "FAIL" };
            println!("Alarm pixels and cadence: {status} ({})", output.display());
            if verdict.complete {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(error) => {
            eprintln!("psiv-native-verify alarm: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run_zema(args: &[String]) -> ExitCode {
    if args.iter().any(|arg| arg == "-h" || arg == "--help") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let mut directory: Option<PathBuf> = None;
    let mut pack: Option<PathBuf> = None;
    let mut positional_only = false;
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if !positional_only && arg == "--" {
            positional_only = true;
            index += 1;
            continue;
        }
        if !positional_only && arg == "--pack" {
            if let Err(error) = take_flag_value(args, &mut index, "--pack", None, &mut pack) {
                return usage_error(Some(&error));
            }
        } else if !positional_only && let Some(value) = arg.strip_prefix("--pack=") {
            if let Err(error) = take_flag_value(args, &mut index, "--pack", Some(value), &mut pack)
            {
                return usage_error(Some(&error));
            }
        } else if !positional_only && arg.starts_with('-') {
            return usage_error(Some(&format!("unknown option {arg}")));
        } else if directory.is_none() {
            directory = Some(PathBuf::from(arg));
        } else {
            return usage_error(Some(&format!("unexpected argument {arg}")));
        }
        index += 1;
    }
    let (Some(directory), Some(pack)) = (directory, pack) else {
        return usage_error(Some("zema requires <DIRECTORY> and --pack <DIR>"));
    };
    match psiv_native_verify::zema::run_directory(&directory, &pack) {
        Ok((report, output)) => {
            let status = if report.passed() { "PASS" } else { "FAIL" };
            println!(
                "Zema pages, entrance and resident palette: {status} ({})",
                output.display()
            );
            if report.passed() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(error) => {
            eprintln!("psiv-native-verify zema: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run_order(args: &[String]) -> ExitCode {
    if args.iter().any(|arg| arg == "-h" || arg == "--help") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let mut source = None;
    let mut ordered = None;
    let mut route = None;
    let mut oracle_ram = None;
    let mut oracle_frames = None;
    let mut out = None;
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        let (flag, inline) = match arg.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (arg.as_str(), None),
        };
        let slot = match flag {
            "--source" => &mut source,
            "--ordered" => &mut ordered,
            "--route" => &mut route,
            "--oracle-ram" => &mut oracle_ram,
            "--oracle-frames" => &mut oracle_frames,
            "--out" => &mut out,
            _ => return usage_error(Some(&format!("unknown option {arg}"))),
        };
        if let Err(error) = take_flag_value(args, &mut index, flag, inline, slot) {
            return usage_error(Some(&error));
        }
        index += 1;
    }
    let (
        Some(source),
        Some(ordered),
        Some(route),
        Some(oracle_ram),
        Some(oracle_frames),
        Some(out),
    ) = (source, ordered, route, oracle_ram, oracle_frames, out)
    else {
        return usage_error(Some(
            "order requires --source, --ordered, --route, --oracle-ram, --oracle-frames and --out",
        ));
    };
    let paths = OrderPaths {
        source,
        ordered,
        route,
        oracle_ram,
        oracle_frames,
    };
    match psiv_native_verify::order::run(&paths, &out) {
        Ok(verdict) => match serde_json::to_string(&verdict) {
            Ok(line) => {
                println!("{line}");
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("psiv-native-verify order: {error}");
                ExitCode::FAILURE
            }
        },
        Err(error) => {
            eprintln!("psiv-native-verify order: {error}");
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    let raw_args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if let Some((first, rest)) = raw_args.split_first()
        && first == PDEATHSIG_SUBCOMMAND
    {
        return ExitCode::from(psiv_native_verify::certification::run_pdeathsig_trampoline(
            rest,
        ));
    }
    let Ok(args) = raw_args
        .into_iter()
        .map(OsString::into_string)
        .collect::<Result<Vec<_>, _>>()
    else {
        return usage_error(Some("arguments to this command must be valid UTF-8"));
    };
    match args.as_slice() {
        [] => run_native(),
        [flag] if flag == "-h" || flag == "--help" => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        [mode, rest @ ..] if mode == "alarm" => run_alarm(rest),
        [mode, rest @ ..] if mode == "certify" => ExitCode::from(
            psiv_native_verify::certification::run_certify(rest, HandoffMode::Cli),
        ),
        [mode, rest @ ..] if mode == "ending" => ExitCode::from(
            psiv_native_verify::ending::run_ending(rest, HandoffMode::Cli),
        ),
        [mode, rest @ ..] if mode == "flash-attack" => ExitCode::from(
            psiv_native_verify::flash_attack::run_flash_attack(rest, HandoffMode::Cli),
        ),
        [mode, rest @ ..] if mode == "order" => run_order(rest),
        [mode, rest @ ..] if mode == "godot" => {
            ExitCode::from(psiv_native_verify::godot::run_godot(rest))
        }
        [mode, rest @ ..] if mode == "route" => {
            ExitCode::from(psiv_native_verify::route::run_route(rest, HandoffMode::Cli))
        }
        [mode, rest @ ..] if mode == "tape" => {
            ExitCode::from(psiv_native_verify::tape::run_tape(rest, HandoffMode::Cli))
        }
        [mode, rest @ ..] if mode == "zema" => run_zema(rest),
        _ => usage_error(None),
    }
}
