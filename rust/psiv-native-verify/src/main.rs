#![forbid(unsafe_code)]

use std::ffi::OsString;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use psiv_native_verify::PresentationBackend;
use psiv_native_verify::certification::{HandoffMode, PDEATHSIG_SUBCOMMAND};
use psiv_native_verify::order::OrderPaths;
use serde_json::{Value, json};

const USAGE: &str = "\
usage: psiv-native-verify
       psiv-native-verify alarm [--backend godot|bevy] <DIRECTORY>
       psiv-native-verify certify [OPTIONS]
       psiv-native-verify ending <staff|credits> [OPTIONS]
       psiv-native-verify flash-attack [OPTIONS]
       psiv-native-verify godot [OPTIONS] [check | prepare | pin | run | exit-leaks]
       psiv-native-verify order --source <FILE> --prepare <NEW_DIR>
       psiv-native-verify order [--backend godot|bevy] --source <FILE> --replay <DIR> --oracle-ram <FILE> --oracle-frames <DIR> --out <NEW_FILE>
       psiv-native-verify order [--backend godot] --source <FILE> --ordered <FILE> --route <FILE> --oracle-ram <FILE> --oracle-frames <DIR> --out <FILE>
       psiv-native-verify route [OPTIONS]
       psiv-native-verify tape [OPTIONS]
       psiv-native-verify zema [--backend godot|bevy] <DIRECTORY> --pack <DIR>";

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

fn take_flag_value<'a>(
    args: &mut impl Iterator<Item = &'a str>,
    flag: &str,
    inline: Option<&'a str>,
) -> Result<&'a str, String> {
    inline
        .or_else(|| args.next().filter(|v| !v.starts_with('-')))
        .filter(|v| !v.is_empty())
        .ok_or_else(|| format!("{flag} requires a value"))
}

#[derive(Default)]
struct PresentationArgs<'a> {
    backend: Option<PresentationBackend>,
    directory: Option<&'a Path>,
    pack: Option<&'a Path>,
}

fn presentation_args(
    args: &[String],
    allow_pack: bool,
) -> Result<Option<PresentationArgs<'_>>, String> {
    let mut result = PresentationArgs::default();
    let mut options = true;
    let mut args = args.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        if options && arg == "--" {
            options = false;
        } else if options && matches!(arg, "-h" | "--help") {
            return Ok(None);
        } else if options && arg.starts_with('-') {
            let (flag, inline) = arg
                .split_once('=')
                .map_or((arg, None), |(k, v)| (k, Some(v)));
            let mut value = || take_flag_value(&mut args, flag, inline);
            match flag {
                "--pack" if allow_pack && result.pack.is_none() => {
                    result.pack = Some(Path::new(value()?))
                }
                "--backend" if result.backend.is_none() => {
                    result.backend = Some(PresentationBackend::parse(value()?)?);
                }
                "--backend" | "--pack" if flag == "--backend" || allow_pack => {
                    return Err(format!("duplicate option {flag}"));
                }
                _ => return Err(format!("unknown option {flag}")),
            }
        } else if arg.is_empty() || result.directory.replace(Path::new(arg)).is_some() {
            return Err(format!("unexpected argument {arg}"));
        }
    }
    Ok(Some(result))
}

fn run_alarm(args: &[String]) -> ExitCode {
    let opts = match presentation_args(args, false) {
        Ok(Some(opts)) => opts,
        Ok(None) => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(error) => return usage_error(Some(&error)),
    };
    let Some(directory) = opts.directory else {
        return usage_error(Some("alarm expects <DIRECTORY>"));
    };
    let result = match opts.backend.unwrap_or_default() {
        PresentationBackend::Godot => psiv_native_verify::alarm::run_directory(directory),
        PresentationBackend::Bevy => psiv_native_verify::alarm::run_bevy_directory(directory),
    };
    match result {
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
    let opts = match presentation_args(args, true) {
        Ok(Some(opts)) => opts,
        Ok(None) => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(error) => return usage_error(Some(&error)),
    };
    let (Some(directory), Some(pack)) = (opts.directory, opts.pack) else {
        return usage_error(Some("zema requires <DIRECTORY> and --pack <DIR>"));
    };
    let result = match opts.backend.unwrap_or_default() {
        PresentationBackend::Godot => psiv_native_verify::zema::run_directory(directory, pack),
        PresentationBackend::Bevy => psiv_native_verify::zema::run_bevy_directory(directory, pack),
    };
    match result {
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
    let mut prepare = None;
    let mut replay = None;
    let mut backend = None;
    let mut ordered = None;
    let mut route = None;
    let mut oracle_ram = None;
    let mut oracle_frames = None;
    let mut out = None;
    let mut args = args.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        let (flag, inline) = arg
            .split_once('=')
            .map_or((arg, None), |(k, v)| (k, Some(v)));
        let value = match take_flag_value(&mut args, flag, inline) {
            Ok(value) => value,
            Err(error) => return usage_error(Some(&error)),
        };
        if flag == "--backend" {
            if backend.is_some() {
                return usage_error(Some("duplicate option --backend"));
            }
            backend = match PresentationBackend::parse(value) {
                Ok(value) => Some(value),
                Err(error) => return usage_error(Some(&error)),
            };
            continue;
        }
        let slot = match flag {
            "--source" => &mut source,
            "--ordered" => &mut ordered,
            "--prepare" => &mut prepare,
            "--replay" => &mut replay,
            "--route" => &mut route,
            "--oracle-ram" => &mut oracle_ram,
            "--oracle-frames" => &mut oracle_frames,
            "--out" => &mut out,
            _ => return usage_error(Some(&format!("unknown option {arg}"))),
        };
        if slot.replace(PathBuf::from(value)).is_some() {
            return usage_error(Some(&format!("duplicate option {flag}")));
        }
    }
    let Some(source) = source else {
        return usage_error(Some("order requires --source"));
    };
    if let Some(dir) = prepare {
        if [ordered, route, oracle_ram, oracle_frames, replay, out]
            .iter()
            .any(Option::is_some)
            || backend.is_some()
        {
            return usage_error(Some(
                "order --prepare takes only --source and a new directory",
            ));
        }
        return match psiv_native_verify::order::prepare(&source, &dir) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("psiv-native-verify order: {error}");
                ExitCode::FAILURE
            }
        };
    }
    let (Some(oracle_ram), Some(oracle_frames), Some(out)) = (oracle_ram, oracle_frames, out)
    else {
        return usage_error(Some(
            "order requires --oracle-ram, --oracle-frames and --out",
        ));
    };
    let result = match (backend.unwrap_or_default(), ordered, route, replay) {
        (PresentationBackend::Godot, Some(ordered), Some(route), None) => {
            let paths = OrderPaths {
                source,
                ordered,
                route,
                oracle_ram,
                oracle_frames,
            };
            psiv_native_verify::order::run(&paths, &out)
        }
        (backend, None, None, Some(replay)) => psiv_native_verify::order::run_replay(
            backend,
            &source,
            &replay,
            &oracle_ram,
            &oracle_frames,
            &out,
        ),
        (PresentationBackend::Godot, ..) => {
            return usage_error(Some(
                "Godot order takes either --replay or both --ordered and --route",
            ));
        }
        (PresentationBackend::Bevy, ..) => {
            return usage_error(Some("Bevy order takes --replay with the verified save"));
        }
    };
    match result {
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
