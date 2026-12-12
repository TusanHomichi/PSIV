//! `psiv-check`: the repository's own checks, run from the repository root.
//!
//! Problems print one per line, then the summary. Exit status is 1 when a
//! problem was found, 0 when the tree is clean, and 2 when the check cannot
//! run at all: no repository, not started from its root, or an argument it
//! does not take.

use std::env;
use std::io::{self, Read as _};
use std::path::PathBuf;
use std::process::ExitCode;
use std::thread;

use psiv_check::repo_files::{repo_files, repository_root};
use psiv_check::{
    Report, citations, docs_report, event_census, feature_map, float_guard, float_report,
    godot_pins, issues, paths, rom_tables, size_report,
};

const USAGE: &str = "\
usage: psiv-check <command> [options]

Run from the repository root.

commands:
  docs [--disasm PATH] [--pack DIR]               documentation, code paths, citations and cartridge tables
  all [--disasm PATH] [--pack DIR]                docs, size, and the float guard
  paths                                           the paths tracked code names
  feature-map                                     docs/FEATURE_MAP.md and the guides' serial form
  godot-pins                                      the Godot download pins and flake.nix's reading of them
  event-census [--rom PATH] [--disasm PATH] [--write|--doc|--rust]
                                                  every event the ROM fires against the scene registry
  citations [--disasm PATH]                       retail citations against the disassembly
  rom-tables [--pack DIR]                         cartridge tables and tiles in the change
  size                                            the file-size rule (takes no options)
  float [--json]                                  source-level float guard (or JSON bridge with --json)
  issues [--repo R] [--cache F] [--states F]      stale deferrals to closed GitHub issues

options:
  --disasm PATH  the disassembly (default reference/ps4disasm/ps4.asm)
  --rom PATH     the retail ROM (default Phantasy Star IV (USA).md)
  --write        regenerate the census's generated sections (event-census only)
  --doc          print the coverage document's tables (event-census only)
  --rust         print the core test's census rows (event-census only)
  --pack DIR     the runtime pack (default $PSIV_RUNTIME_PACK, else runtime-pack/)
  --json         read one JSON float-guard request on stdin (float only)
  --repo OWNER/NAME  GitHub repo slug for `issues` (default from origin remote)
  --cache FILE   written issue-states JSON cache path (default build/issue-states.json)
  --states FILE  JSON {N: OPEN|CLOSED} map instead of gh, for tests and offline runs
  -h, --help     show this message
";

#[derive(Clone, Copy, PartialEq)]
enum Command {
    Docs,
    All,
    Paths,
    FeatureMap,
    GodotPins,
    EventCensus,
    Citations,
    RomTables,
    Size,
    Float,
    Issues,
}

impl Command {
    fn named(name: &str) -> Option<Self> {
        Some(match name {
            "docs" => Command::Docs,
            "all" => Command::All,
            "paths" => Command::Paths,
            "feature-map" => Command::FeatureMap,
            "godot-pins" => Command::GodotPins,
            "event-census" => Command::EventCensus,
            "citations" => Command::Citations,
            "rom-tables" => Command::RomTables,
            "size" => Command::Size,
            "float" => Command::Float,
            "issues" => Command::Issues,
            _ => return None,
        })
    }

    fn takes(self, option: &str) -> bool {
        match option {
            "--disasm" => matches!(
                self,
                Command::Docs | Command::All | Command::Citations | Command::EventCensus
            ),
            "--rom" | "--write" | "--doc" | "--rust" => matches!(self, Command::EventCensus),
            "--pack" => matches!(self, Command::Docs | Command::All | Command::RomTables),
            "--json" => matches!(self, Command::Float),
            "--repo" | "--cache" | "--states" => matches!(self, Command::Issues),
            _ => false,
        }
    }
}

#[derive(Default)]
struct Options {
    disasm: Option<PathBuf>,
    pack: Option<PathBuf>,
    json: bool,
    rom: Option<PathBuf>,
    census: event_census::Mode,
    repo: Option<String>,
    cache: Option<PathBuf>,
    states: Option<PathBuf>,
}

enum Parsed {
    Run(Command, Options),
    Help,
}

fn parse(args: &[String]) -> Result<Parsed, String> {
    if args.iter().any(|arg| arg == "-h" || arg == "--help") {
        return Ok(Parsed::Help);
    }
    let (name, rest) = args.split_first().ok_or("a command is required")?;
    let command = Command::named(name).ok_or_else(|| format!("unknown command: {name}"))?;
    let mut options = Options::default();
    let mut rest = rest.iter();
    while let Some(arg) = rest.next() {
        let (option, inline) = match arg.split_once('=') {
            Some((option, value)) if option.starts_with("--") => (option, Some(value.to_owned())),
            _ => (arg.as_str(), None),
        };
        if !command.takes(option) {
            return Err(format!("{name} takes no argument {arg}"));
        }
        let mode = match option {
            "--write" => Some(event_census::Mode::Write),
            "--doc" => Some(event_census::Mode::Doc),
            "--rust" => Some(event_census::Mode::Rust),
            _ => None,
        };
        if option == "--json" || mode.is_some() {
            if inline.is_some() {
                return Err(format!("{option} takes no value"));
            }
            match mode {
                None => options.json = true,
                Some(_) if options.census != event_census::Mode::Check => {
                    return Err("--write, --doc and --rust exclude each other".to_owned());
                }
                Some(mode) => options.census = mode,
            }
            continue;
        }
        let value = match inline {
            Some(value) => value,
            None => rest
                .next()
                .cloned()
                .ok_or_else(|| format!("{option} needs a value"))?,
        };
        match option {
            "--disasm" => options.disasm = Some(PathBuf::from(value)),
            "--pack" => options.pack = Some(PathBuf::from(value)),
            "--rom" => options.rom = Some(PathBuf::from(value)),
            "--repo" => options.repo = Some(value),
            "--cache" => options.cache = Some(PathBuf::from(value)),
            "--states" => options.states = Some(PathBuf::from(value)),
            _ => return Err(format!("{name} takes no argument {option}")),
        }
    }
    Ok(Parsed::Run(command, options))
}

fn print(report: &Report) {
    for line in report.lines() {
        println!("{line}");
    }
}

fn run(command: Command, options: &Options) -> Result<bool, String> {
    let root = repository_root().map_err(|error| error.to_string())?;
    let files = repo_files(&root, &[]).map_err(|error| error.to_string())?;
    let (disasm, pack) = (options.disasm.as_deref(), options.pack.as_deref());
    let reports = match command {
        Command::Docs => vec![docs_report(&root, &files, disasm, pack)?],
        Command::All => {
            let (docs, size, float) = thread::scope(|scope| {
                let size = scope.spawn(|| size_report(&root, &files));
                let float = scope.spawn(|| float_report(&root));
                let docs = docs_report(&root, &files, disasm, pack);
                (
                    docs,
                    size.join()
                        .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
                    float
                        .join()
                        .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
                )
            });
            vec![docs?, size, float?]
        }
        Command::Paths => {
            let (problems, count) =
                paths::check(&root, &files, None, psiv_check::is_own_tree(&root));
            let summary = vec![format!(
                "checked {count} code paths; {} problem(s)",
                problems.len()
            )];
            vec![Report { problems, summary }]
        }
        Command::FeatureMap => vec![feature_map::report(
            &root,
            &files,
            psiv_check::is_own_tree(&root),
        )],
        Command::GodotPins => vec![godot_pins::report(&root, psiv_check::is_own_tree(&root))],
        Command::EventCensus => {
            for path in [options.rom.as_deref(), disasm].into_iter().flatten() {
                if !path.is_file() {
                    return Err(format!("expected an input file at {}", path.display()));
                }
            }
            let census = event_census::Paths::new(&root, options.rom.as_deref(), disasm);
            vec![event_census::run(
                &root,
                &census,
                options.census,
                psiv_check::is_own_tree(&root),
            )?]
        }
        Command::Citations => {
            let (problems, summary) = citations::run(&root, disasm, &files);
            vec![Report {
                problems,
                summary: vec![summary],
            }]
        }
        Command::RomTables => {
            let (problems, summary) = rom_tables::run(&root, pack, &files)?;
            vec![Report {
                problems,
                summary: vec![summary],
            }]
        }
        Command::Size => vec![size_report(&root, &files)],
        Command::Float => vec![float_guard::report(&root)?],
        Command::Issues => {
            let cache = options
                .cache
                .clone()
                .unwrap_or_else(|| root.join("build/issue-states.json"));
            vec![issues::report(
                &root,
                &files,
                options.repo.as_deref(),
                &cache,
                options.states.as_deref(),
            )?]
        }
    };
    reports.iter().for_each(print);
    Ok(reports.iter().all(|report| report.problems.is_empty()))
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let (command, options) = match parse(&args) {
        Ok(Parsed::Run(command, options)) => (command, options),
        Ok(Parsed::Help) => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(message) => {
            eprint!("psiv-check: {message}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    if matches!((command, options.json), (Command::Float, true)) {
        let mut input = String::new();
        let result = io::stdin()
            .read_to_string(&mut input)
            .map_err(|error| error.to_string())
            .and_then(|_| float_guard::run_json(&input));
        return match result {
            Ok(value) => {
                println!("{value}");
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("float guard: {error}");
                ExitCode::from(2)
            }
        };
    }
    match run(command, &options) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(message) => {
            eprintln!("psiv-check: {message}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn args(text: &str) -> Vec<String> {
        text.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn options_belong_to_their_commands() {
        assert!(matches!(
            parse(&args("docs --disasm a --pack=b")),
            Ok(Parsed::Run(Command::Docs, _))
        ));
        assert!(matches!(
            parse(&args("float")),
            Ok(Parsed::Run(Command::Float, Options { json: false, .. }))
        ));
        assert!(matches!(
            parse(&args("float --json")),
            Ok(Parsed::Run(Command::Float, Options { json: true, .. }))
        ));
        assert!(matches!(parse(&args("size -h")), Ok(Parsed::Help)));
        for refused in [
            "",
            "lint",
            "size x",
            "size --pack b",
            "size --json",
            "paths --disasm a",
            "feature-map --pack b",
            "godot-pins --disasm a",
            "godot-pins x",
            "citations --pack b",
            "docs --disasm",
            "float --pack b",
            "float --json=1",
            "docs --rom r",
            "citations --write",
            "event-census --pack b",
            "event-census --write --doc",
            "event-census --rust --rust",
            "event-census --write=1",
            "event-census --rom",
        ] {
            assert!(parse(&args(refused)).is_err(), "{refused}");
        }
    }

    #[test]
    fn the_census_takes_one_mode_and_its_inputs() {
        let Ok(Parsed::Run(Command::EventCensus, options)) =
            parse(&args("event-census --rom=x/rom --disasm y --write"))
        else {
            panic!("parse failed")
        };
        assert_eq!(options.rom.as_deref(), Some(Path::new("x/rom")));
        assert_eq!(options.disasm.as_deref(), Some(Path::new("y")));
        assert_eq!(options.census, event_census::Mode::Write);
        for (flag, mode) in [
            ("", event_census::Mode::Check),
            ("--doc", event_census::Mode::Doc),
            ("--rust", event_census::Mode::Rust),
        ] {
            let Ok(Parsed::Run(_, options)) = parse(&args(&format!("event-census {flag}"))) else {
                panic!("parse failed: {flag}")
            };
            assert_eq!(options.census, mode, "{flag}");
        }
    }

    #[test]
    fn a_path_option_keeps_its_value() {
        let Ok(Parsed::Run(_, options)) = parse(&args("all --disasm=x/ps4 --pack y")) else {
            panic!("parse failed")
        };
        assert_eq!(options.disasm.as_deref(), Some(Path::new("x/ps4")));
        assert_eq!(options.pack.as_deref(), Some(Path::new("y")));
    }

    #[test]
    fn issues_options_parse_and_reject_unknowns() {
        let Ok(Parsed::Run(Command::Issues, options)) = parse(&args(
            "issues --repo Owner/Repo --cache build/c.json --states=build/s.json",
        )) else {
            panic!("parse failed")
        };
        assert_eq!(options.repo.as_deref(), Some("Owner/Repo"));
        assert_eq!(options.cache.as_deref(), Some(Path::new("build/c.json")));
        assert_eq!(options.states.as_deref(), Some(Path::new("build/s.json")));
        assert!(parse(&args("issues --pack b")).is_err());
        assert!(parse(&args("docs --states b")).is_err());
    }
}
