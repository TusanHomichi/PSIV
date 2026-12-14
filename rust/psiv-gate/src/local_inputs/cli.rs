//! CLI surface for `psiv-gate local-inputs <link|prune|inputs>`.

use std::env;
use std::io::{self, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};

use serde::Serialize;

use super::{
    EXIT_FAILED, EXIT_OK, EXIT_REFUSED, Entry, Error, LINKED_INPUT_GLOBS, LINKED_INPUTS,
    LinkOptions, PruneOptions, Reporter, build_with_lock_options, link_with, prune_worktree,
};

#[derive(Serialize)]
struct DeclaredInputs {
    linked_inputs: &'static [&'static str],
    linked_input_globs: &'static [&'static str],
}

/// Usage string for the `psiv-gate local-inputs` CLI subcommand.
#[must_use]
pub fn usage() -> &'static str {
    concat!(
        "usage: psiv-gate local-inputs <command>\n",
        "commands:\n",
        "  link    link the inputs into the worktree the current directory is in\n",
        "  prune   remove expired entries and abandoned staging from the shared cache\n",
        "  inputs  print the declared linked inputs and globs as JSON"
    )
}

/// CLI entrypoint for `psiv-gate local-inputs <link|prune|inputs>`.
///
/// Streams progress lines live to stdout and errors to stderr, returning
/// [`EXIT_OK`], [`EXIT_FAILED`], or [`EXIT_REFUSED`].
pub fn run_cli(args: &[String]) -> u8 {
    let cwd = match env::current_dir() {
        Ok(dir) => dir,
        Err(err) => {
            eprintln!("local inputs: {err}");
            return EXIT_FAILED;
        }
    };
    let live_reporter: Reporter = Arc::new(|msg: &str| {
        let mut stdout = io::stdout().lock();
        let _ = writeln!(stdout, "local inputs: {msg}");
        let _ = stdout.flush();
    });
    let options = LinkOptions {
        reporter: Some(live_reporter),
        ..LinkOptions::default()
    };
    let mut stdout = io::stdout();
    let mut stderr = io::stderr();
    run_cli_in(
        &cwd,
        args,
        &options,
        |entry, wt, source, output| {
            build_with_lock_options(entry, wt, source, output, &options.build_options)
        },
        &mut stdout,
        &mut stderr,
    )
}

/// CLI entrypoint parameterized by working directory, options, and build
/// callback so callers and tests never mutate process cwd or touch real inputs.
pub fn run_cli_in<W: Write, E: Write, F>(
    cwd: &Path,
    args: &[String],
    options: &LinkOptions,
    build: F,
    stdout: &mut W,
    stderr: &mut E,
) -> u8
where
    F: Fn(&Entry, &Path, &Path, &Path) -> Result<(), Error>,
{
    let Some(first) = args.first().map(String::as_str) else {
        let _ = writeln!(stderr, "local inputs: missing required command");
        let _ = writeln!(stderr, "{}", usage());
        return EXIT_REFUSED;
    };
    if matches!(first, "-h" | "--help") {
        let _ = writeln!(stdout, "{}", usage());
        let _ = stdout.flush();
        return EXIT_OK;
    }
    if args.len() == 2
        && matches!(first, "link" | "prune" | "inputs")
        && matches!(args[1].as_str(), "-h" | "--help")
    {
        let _ = writeln!(stdout, "{}", usage());
        let _ = stdout.flush();
        return EXIT_OK;
    }
    if args.len() > 1 {
        let _ = writeln!(stderr, "local inputs: unexpected argument {}", args[1]);
        let _ = writeln!(stderr, "{}", usage());
        return EXIT_REFUSED;
    }

    if first == "inputs" {
        let payload = DeclaredInputs {
            linked_inputs: LINKED_INPUTS,
            linked_input_globs: LINKED_INPUT_GLOBS,
        };
        return match serde_json::to_string(&payload) {
            Ok(json) => {
                let _ = writeln!(stdout, "{json}");
                let _ = stdout.flush();
                EXIT_OK
            }
            Err(err) => {
                let _ = writeln!(stderr, "local inputs: {err}");
                EXIT_FAILED
            }
        };
    }

    let captured = Arc::new(Mutex::new(Vec::<String>::new()));
    let owned_reporter = if options.reporter.is_some() {
        options.reporter.clone()
    } else {
        let sink = Arc::clone(&captured);
        Some(Arc::new(move |msg: &str| {
            if let Ok(mut guard) = sink.lock() {
                guard.push(msg.to_owned());
            }
        }) as Reporter)
    };

    let outcome = match first {
        "link" => {
            let mut link_opts = options.clone();
            link_opts.reporter = owned_reporter;
            link_with(cwd, &link_opts, build)
        }
        "prune" => {
            let prune_opts = PruneOptions {
                keep: None,
                now: None,
                prune_after: options.prune_after,
                reporter: owned_reporter,
                on_before_try_lock: options.on_before_try_lock.clone(),
            };
            prune_worktree(cwd, &prune_opts).map(|_| ())
        }
        other => {
            let _ = writeln!(stderr, "local inputs: unknown command {other}");
            let _ = writeln!(stderr, "{}", usage());
            return EXIT_REFUSED;
        }
    };

    if options.reporter.is_none()
        && let Ok(lines) = captured.lock()
    {
        for line in lines.iter() {
            let _ = writeln!(stdout, "local inputs: {line}");
        }
        let _ = stdout.flush();
    }

    match outcome {
        Ok(()) => EXIT_OK,
        Err(err) => {
            let _ = writeln!(stderr, "{}", err.cli_message());
            err.exit_code()
        }
    }
}
