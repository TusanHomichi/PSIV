//! Play a training variant with a fresh runner process, or read archived runs.

mod files;
mod summary;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use psiv_campaign::runner::chapter_save_name;
use serde_json::{Value, json};

use super::{Args, USAGE, read_json, run_cli};
use summary::summarize;

const ROUTE: &str = "rust/psiv-campaign/routes/main.json";

pub(super) fn cmd_sweep(argv: &[String]) -> ExitCode {
    if argv.iter().any(|flag| flag == "--help" || flag == "-h") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    run_cli(2, || sweep(argv).map_err(|e| format!("sweep: {e}")))
}

// The campaign CLI normally takes one value per option. This command also
// has a switch and a list. A missing value must never swallow --replace.
fn parse(argv: &[String]) -> Result<Args, String> {
    let mut args = Args {
        positional: Vec::new(),
        options: Vec::new(),
    };
    let mut iter = argv.iter().peekable();
    while let Some(arg) = iter.next() {
        let Some(option) = arg.strip_prefix("--") else {
            if arg.starts_with('-') && arg != "-" {
                return Err(format!("unknown option {arg}"));
            }
            args.positional.push(arg.clone());
            continue;
        };
        let (key, value) = match option.split_once('=') {
            Some(("replace", _)) => return Err("--replace takes no value".into()),
            Some(pair) => pair,
            None if option == "replace" => (option, ""),
            None => {
                let value = iter
                    .next_if(|v| !v.starts_with("--"))
                    .ok_or_else(|| format!("{arg} needs a value"))?;
                (option, value.as_str())
            }
        };
        args.options.push((key.to_owned(), value.to_owned()));
        if key == "summarize" {
            while let Some(run) = iter.next_if(|v| !v.starts_with("--")) {
                args.options.push((key.to_owned(), run.clone()));
            }
        }
    }
    args.reject_unknown(&[
        "level",
        "money",
        "drop",
        "seed",
        "from-chapter",
        "until-chapter",
        "route",
        "pack",
        "binary",
        "out-root",
        "replace",
        "summarize",
    ])?;
    Ok(args)
}

fn plain(name: &str, what: &str) -> Result<(), String> {
    if matches!(name, "" | "." | "..")
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '-'))
    {
        return Err(format!(
            "the {what} {name:?} is not one plain path component"
        ));
    }
    Ok(())
}

// Edit the original JSON in place, preserving fields and omitted defaults
// exactly as supplied for the selected --binary.
fn variant(route: &mut Value, args: &Args) -> Result<Option<String>, String> {
    let chapters = route
        .get_mut("chapters")
        .and_then(Value::as_array_mut)
        .ok_or("the route needs a chapters array")?;
    let mut ids = HashSet::new();
    for chapter in chapters.iter() {
        let id = chapter["id"]
            .as_str()
            .ok_or("each chapter needs a string id")?;
        plain(id, "chapter id")?;
        if !ids.insert(id.to_owned()) {
            return Err(format!("duplicate chapter '{id}'"));
        }
        let objectives = chapter["objectives"]
            .as_array()
            .ok_or_else(|| format!("chapter {id} needs an objectives array"))?;
        if objectives.iter().any(|o| !o["do"].is_string()) {
            return Err(format!("invalid objective in chapter {id}"));
        }
    }
    for (flag, field, max) in [
        ("level", "party_level_at_least", u32::from(u8::MAX)),
        ("money", "money_at_least", u32::MAX),
    ] {
        for pair in args.all(flag) {
            let bad = || format!("--{flag} wants CHAPTER=N, not '{pair}'");
            let (id, number) = pair.split_once('=').ok_or_else(bad)?;
            let n = number.parse::<u32>().map_err(|_| bad())?;
            if number.starts_with('+') || n > max {
                return Err(bad());
            }
            let chapter = chapters
                .iter_mut()
                .find(|c| c["id"] == id)
                .ok_or_else(|| format!("no chapter '{id}' in the route"))?;
            let mut patrols: Vec<_> = chapter["objectives"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .filter(|o| o["do"] == "patrol")
                .collect();
            let [patrol] = patrols.as_mut_slice() else {
                return Err(format!(
                    "chapter {id} has {} patrols; a sweep sets one",
                    patrols.len()
                ));
            };
            if patrol.get("until").is_none() {
                patrol["until"] = json!({});
            }
            if !patrol["until"].is_object() {
                return Err(format!("chapter {id} needs a patrol condition object"));
            }
            patrol["until"][field] = json!(n);
        }
    }
    let drop = args.all("drop");
    for id in &drop {
        if !ids.contains(*id) {
            return Err(format!("no chapter '{id}' in the route"));
        }
    }
    chapters.retain(|c| !drop.contains(&c["id"].as_str().unwrap()));
    if chapters.is_empty() {
        return Err("the changed route has no chapters".into());
    }
    let index = |id: &str| {
        chapters
            .iter()
            .position(|c| c["id"] == id)
            .ok_or_else(|| format!("no chapter '{id}' in the changed route"))
    };
    let first = args.one("from-chapter").map(index).transpose()?;
    let last = args.one("until-chapter").map(index).transpose()?;
    if let (Some(first), Some(last)) = (first, last)
        && first > last
    {
        return Err("--from-chapter comes after --until-chapter".into());
    }
    match first {
        None => Ok(None),
        Some(0) => Err("--from-chapter names the first chapter: no save comes before it".into()),
        Some(i) => Ok(Some(chapter_save_name(
            i - 1,
            chapters[i - 1]["id"].as_str().unwrap(),
        ))),
    }
}

fn sweep(argv: &[String]) -> Result<ExitCode, String> {
    let args = parse(argv)?;
    if args.one("summarize").is_some() {
        for run in args.all("summarize") {
            summarize(Path::new(run));
        }
        return Ok(ExitCode::SUCCESS);
    }
    let name = args
        .single_positional()
        .map_err(|_| "name the run (or --summarize RUN...)")?;
    plain(name, "run name")?;
    // A trailing slash on Unix would make symlink_metadata follow a seed link.
    let seed = args
        .one("seed")
        .map(|s| Path::new(s).components().collect::<PathBuf>());
    if seed.is_some() != args.one("from-chapter").is_some() {
        return Err("--seed and --from-chapter go together".into());
    }
    let path = args.one("route").unwrap_or(ROUTE);
    let mut route = read_json(path).map_err(|e| format!("cannot read the route {path}: {e}"))?;
    let previous = variant(&mut route, &args)?;
    let binary = match args.one("binary") {
        Some(path) => PathBuf::from(path),
        None => std::env::current_exe().map_err(|e| e.to_string())?,
    };
    let root = Path::new(args.one("out-root").unwrap_or("build/sweep"));
    let out = root.join(name);
    let mut command = Command::new(&binary);
    command
        .arg("run")
        .arg(out.join("route.json"))
        .arg("--save-dir")
        .arg(&out)
        .arg("--tape")
        .arg(out.join("run.tape"))
        .arg("--report")
        .arg(out.join("report.json"));
    for flag in ["from-chapter", "until-chapter", "pack"] {
        if let Some(value) = args.one(flag) {
            command.arg(format!("--{flag}")).arg(value);
        }
    }
    let mut child = match files::launch(
        &out,
        &route,
        seed.as_deref().zip(previous.as_deref()),
        &args,
        &mut command,
    ) {
        Ok(child) => child,
        Err(e) if e.kind() == std::io::ErrorKind::InvalidInput => return Err(e.to_string()),
        Err(e) => {
            eprintln!("sweep: {e}");
            return Ok(ExitCode::FAILURE);
        }
    };
    let status = child.wait().map_err(|e| e.to_string())?;
    summarize(&out);
    Ok(ExitCode::from(status.code().unwrap_or(1) as u8))
}
