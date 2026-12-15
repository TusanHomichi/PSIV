//! `psiv-check`: the repository's own checks, run from the repository root.
//!
//! Problems print one per line, then the summary. Exit status is 1 when a
//! problem was found, 0 when the tree is clean, and 2 when the check cannot
//! run at all: no repository, not started from its root, or an argument it
//! does not take.

use std::env;
use std::io::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;
use std::thread;

use psiv_check::repo_files::{repo_files, repository_root};
use psiv_check::{
    Report, candidate, citations, docs_report, event_census, feature_map, float_guard,
    float_report, godot_pins, issues, paths, rom_tables, size_report,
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
  float                                           source-level float guard (takes no options)
  issues [--repo R] [--cache F] [--states F]      stale deferrals to closed GitHub issues
  candidate [--expect-digest HEX] [--expect-chapters N] [--allow-dirty]
                                                  verify a frozen integration candidate end to end

options:
  --disasm PATH  the disassembly (default reference/ps4disasm/ps4.asm)
  --rom PATH     the retail ROM (default Phantasy Star IV (USA).md)
  --write        regenerate the census's generated sections (event-census only)
  --doc          print the coverage document's tables (event-census only)
  --rust         print the core test's census rows (event-census only)
  --pack DIR     the runtime pack (default $PSIV_RUNTIME_PACK, else runtime-pack/)
  --repo OWNER/NAME  GitHub repo slug for `issues` (default from origin remote)
  --cache FILE   written issue-states JSON cache path (default build/issue-states.json)
  --states FILE  JSON {N: OPEN|CLOSED} map instead of gh, for tests and offline runs
  --expect-digest HEX   route digest the candidate must reproduce (candidate only)
  --expect-chapters N   route chapter count the candidate must reproduce (candidate only)
  --allow-dirty         verify a tree with uncommitted changes (candidate only)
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
    Candidate,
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
            "candidate" => Command::Candidate,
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
            "--repo" | "--cache" | "--states" => matches!(self, Command::Issues),
            "--expect-digest" | "--expect-chapters" | "--allow-dirty" => {
                matches!(self, Command::Candidate)
            }
            _ => false,
        }
    }
}

#[derive(Default)]
struct Options {
    disasm: Option<PathBuf>,
    pack: Option<PathBuf>,
    rom: Option<PathBuf>,
    census: event_census::Mode,
    repo: Option<String>,
    cache: Option<PathBuf>,
    states: Option<PathBuf>,
    expect_digest: Option<String>,
    expect_chapters: Option<usize>,
    allow_dirty: bool,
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
        if let Some(mode) = mode {
            if inline.is_some() {
                return Err(format!("{option} takes no value"));
            }
            if options.census != event_census::Mode::Check {
                return Err("--write, --doc and --rust exclude each other".to_owned());
            }
            options.census = mode;
            continue;
        }
        if option == "--allow-dirty" {
            if inline.is_some() {
                return Err(format!("{option} takes no value"));
            }
            options.allow_dirty = true;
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
            "--expect-digest" => options.expect_digest = Some(value),
            "--expect-chapters" => {
                options.expect_chapters = Some(value.parse::<usize>().map_err(|_| {
                    format!("--expect-chapters must be a non-negative integer: {value}")
                })?);
            }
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
    #[cfg(target_os = "linux")]
    if command == Command::Candidate {
        psiv_gate::supervise::install()
            .and_then(|()| psiv_gate::supervise::protect_descriptors())
            .map_err(|error| format!("cannot supervise candidate run: {error}"))?;
    }
    let root = repository_root().map_err(|error| error.to_string())?;
    if command == Command::Candidate {
        let config = candidate::Config::from_env(
            &root,
            candidate::Options {
                expect_digest: options.expect_digest.clone(),
                expect_chapters: options.expect_chapters,
                allow_dirty: options.allow_dirty,
            },
        )?;
        // Keep stdout/stderr unlocked so in-process heavy-lock wait
        // diagnostics on `BoundedWriter` never contend with a held lock.
        let mut stdout = psiv_gate::output::stdout();
        let mut stderr = psiv_gate::output::stderr();
        let result = candidate::run(&config, &candidate::ProcessRunner, &mut stdout, &mut stderr);
        #[cfg(target_os = "linux")]
        {
            psiv_gate::supervise::stop_descendants();
        }
        return result;
    }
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
        Command::Candidate => unreachable!("candidate returns before repo_files"),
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
    match run(command, &options) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(message) => {
            #[cfg(target_os = "linux")]
            if command == Command::Candidate
                && let Ok(Some(signal)) = psiv_gate::supervise::stopped()
            {
                let _ = writeln!(
                    psiv_gate::output::stderr(),
                    "psiv-check candidate: {} (no receipt)",
                    psiv_gate::supervise::format_stop_reason(signal)
                );
                return ExitCode::from(128u8.saturating_add(signal));
            }
            let _ = writeln!(psiv_gate::output::stderr(), "psiv-check: {message}");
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
            Ok(Parsed::Run(Command::Float, _))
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
            "float x",
            "float --pack b",
            "float --json",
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

    #[test]
    fn candidate_options_parse_and_reject_unknowns() {
        let Ok(Parsed::Run(Command::Candidate, options)) = parse(&args(
            "candidate --expect-digest abc123 --expect-chapters=9 --allow-dirty",
        )) else {
            panic!("parse failed")
        };
        assert_eq!(options.expect_digest.as_deref(), Some("abc123"));
        assert_eq!(options.expect_chapters, Some(9));
        assert!(options.allow_dirty);

        let Ok(Parsed::Run(Command::Candidate, plain)) = parse(&args("candidate")) else {
            panic!("parse failed")
        };
        assert_eq!(plain.expect_digest, None);
        assert_eq!(plain.expect_chapters, None);
        assert!(!plain.allow_dirty);

        for refused in [
            "candidate extra",
            "candidate --pack b",
            "candidate --expect-digest",
            "candidate --expect-chapters",
            "candidate --expect-chapters nope",
            "candidate --expect-chapters -1",
            "candidate --allow-dirty=1",
            "docs --allow-dirty",
            "docs --expect-digest abc",
        ] {
            assert!(parse(&args(refused)).is_err(), "{refused}");
        }
    }
}
