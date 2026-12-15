//! Every tool that starts Godot judges the run's exit with the leak check
//! (#123). Python uses the command in tools/godot.py and Rust can run the
//! scanner in process.

use std::fs;
use std::path::{Path, PathBuf};

/// Callers of `godot_command` that do not judge Godot's output, and why.
const UNJUDGED: [&str; 1] = [
    // Defines both; its `run` hands Godot the terminal, so the output is the
    // player's, not captured.
    "tools/godot.py",
];

fn root() -> PathBuf {
    psiv_testkit::repo_root()
}

/// Whether `text` has `call` outside a comment line.
fn calls(text: &str, call: &str) -> bool {
    text.lines()
        .map(str::trim_start)
        .filter(|line| !line.starts_with('#') && !line.starts_with("//"))
        .any(|line| line.contains(call))
}

/// `name` when it starts Godot without the exit check.
fn unchecked_run(name: &str, text: &str) -> Option<String> {
    let starts = calls(text, "godot_command(");
    (!UNJUDGED.contains(&name) && starts && !calls(text, "logged_exit_leaks(")).then(|| name.into())
}

/// Every `.py` file under `dir`, as a path relative to the repository root.
fn python_files(dir: &Path, found: &mut Vec<String>) {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            if path.file_name().is_some_and(|n| n != "__pycache__") {
                python_files(&path, found);
            }
        } else if path.extension().is_some_and(|e| e == "py") {
            let relative = path.strip_prefix(root()).unwrap();
            found.push(relative.to_string_lossy().replace('\\', "/"));
        }
    }
}

fn tools() -> Vec<String> {
    let mut found = Vec::new();
    python_files(&root().join("tools"), &mut found);
    found
}

#[test]
fn every_tool_that_runs_godot_checks_its_exit() {
    let problems: Vec<String> = tools()
        .iter()
        .filter_map(|name| unchecked_run(name, &fs::read_to_string(root().join(name)).unwrap()))
        .collect();
    assert_eq!(problems, Vec::<String>::new());
}

#[test]
fn the_census_sees_the_verifiers() {
    // Every remaining Python driver still needs the binary check.
    let names = tools();
    for name in [
        "tools/certify.py",
        "tools/verify_native_tape.py",
        "tools/ending_verify.py",
    ] {
        assert!(names.iter().any(|n| n == name), "{name} not found");
        let text = fs::read_to_string(root().join(name)).unwrap();
        assert!(calls(&text, "godot_command("), "{name}");
        assert!(calls(&text, "logged_exit_leaks("), "{name}");
    }
}

#[test]
fn rust_drivers_build_the_godot_command_and_scan_its_logs() {
    // The Rust command tests also inject leaks through real subprocess logs.
    let verifier = root().join("rust/psiv-native-verify/src");
    for (builder, runner) in [
        ("flash_attack/runner.rs", "flash_attack/runner.rs"),
        ("tape/env.rs", "tape/runner.rs"),
    ] {
        let command = fs::read_to_string(verifier.join(builder)).unwrap();
        let run = fs::read_to_string(verifier.join(runner)).unwrap();
        assert!(calls(&command, "godot_command_for("), "{builder}");
        assert!(calls(&run, "scan_exit_leaks_cancellable("), "{runner}");
    }
    assert!(!calls(
        "// scan_exit_leaks_cancellable(log)",
        "scan_exit_leaks_cancellable("
    ));
}

#[test]
fn negative_control_a_run_without_the_check_fails() {
    let text = "from tools.godot import godot_command\n\
                command = godot_command(run_root, '--headless')\n";
    assert_eq!(
        unchecked_run("a-new-verifier", text),
        Some("a-new-verifier".into())
    );
    let checked = format!("{text}failures = logged_exit_leaks(log)\n");
    assert_eq!(unchecked_run("a-new-verifier", &checked), None);
    // A check only named in a comment is no check.
    let commented = format!("{text}# failures = logged_exit_leaks(log)\n");
    assert_eq!(
        unchecked_run("a-new-verifier", &commented),
        Some("a-new-verifier".into())
    );
}
