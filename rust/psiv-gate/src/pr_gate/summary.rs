//! Receipt validation, verdict judgment, and leak-free Markdown summary formatting.

use super::{EXIT_FAILED, EXIT_PASSED, short12};
use serde_json::{Map, Value};
use std::fs;
use std::path::Path;

/// Read `path/receipt.json` if it is a JSON object matching `commit`.
pub(super) fn read_receipt(path: &Path, commit: &str) -> Option<Map<String, Value>> {
    let text = fs::read_to_string(path.join("receipt.json")).ok()?;
    let Value::Object(map) = serde_json::from_str::<Value>(&text).ok()? else {
        return None;
    };
    if map.get("candidate_sha").and_then(Value::as_str) == Some(commit) {
        Some(map)
    } else {
        None
    }
}

pub(super) fn format_seconds(value: f64) -> String {
    let whole = value.round_ties_even() as i64;
    if whole >= 60 {
        format!("{}m {:02}s", whole / 60, whole % 60)
    } else {
        format!("{whole}s")
    }
}

pub(super) fn format_counts(counts: Option<&Value>) -> String {
    let Some(Value::Object(map)) = counts else {
        return String::new();
    };
    if map.is_empty() {
        return String::new();
    }
    if let Some(tests_run) = map.get("tests_run") {
        let ran = tests_run
            .as_u64()
            .map_or_else(|| "?".to_owned(), |n| n.to_string());
        let failures = map.get("failures").and_then(Value::as_u64).unwrap_or(0);
        let errors = map.get("errors").and_then(Value::as_u64).unwrap_or(0);
        let skipped = map.get("skipped").and_then(Value::as_u64).unwrap_or(0);
        return format!("{ran} run, {failures} failed, {errors} errors, {skipped} skipped");
    }
    let Some(passed) = map.get("passed").and_then(Value::as_u64) else {
        return "no test result".into();
    };
    let failed = map.get("failed").and_then(Value::as_u64).unwrap_or(0);
    let ignored = map.get("ignored").and_then(Value::as_u64).unwrap_or(0);
    format!("{passed} passed, {failed} failed, {ignored} ignored")
}

pub(super) fn cell(text: &str) -> String {
    text.replace('|', "\\|").replace('`', "'")
}

fn value_as_display(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => "None".into(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => if *b { "True" } else { "False" }.into(),
        Some(Value::Number(n)) => n.to_string(),
        Some(other) => other.to_string(),
    }
}

/// Leak-free Markdown summary built strictly from command strings, exit codes,
/// durations, counts, and missing inputs.
pub(super) fn summary(
    commit: &str,
    receipt: Option<&Map<String, Value>>,
    verdict: &str,
    main: Option<&str>,
) -> String {
    let on = match main {
        Some(m) => format!("{} merged with main at {}", short12(commit), short12(m)),
        None => short12(commit).to_owned(),
    };
    let Some(receipt) = receipt else {
        return format!("**Full gate on {on}: {verdict}.**\n");
    };
    let duration = receipt
        .get("duration_s")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let mut lines = vec![
        format!(
            "**Full gate on {on}: {verdict}, in {}.**",
            format_seconds(duration)
        ),
        String::new(),
        "| Command | Exit | Time | Tests |".into(),
        "| --- | --- | --- | --- |".into(),
    ];
    if let Some(commands) = receipt.get("commands").and_then(Value::as_array) {
        for record in commands {
            let Some(obj) = record.as_object() else {
                continue;
            };
            let cmd = obj.get("command").and_then(Value::as_str).unwrap_or("");
            let exit = value_as_display(obj.get("exit_code"));
            let secs = obj.get("duration_s").and_then(Value::as_f64).unwrap_or(0.0);
            let counts = format_counts(obj.get("counts"));
            lines.push(format!(
                "| `{}` | {exit} | {} | {counts} |",
                cell(cmd),
                format_seconds(secs)
            ));
        }
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// Exit code and verdict phrase for a gate run that exited with `gate_exit`.
pub(super) fn judge(
    commit: &str,
    receipt: Option<&Map<String, Value>>,
    gate_exit: i32,
) -> (u8, String) {
    if gate_exit < 0 {
        let sig = (-gate_exit) as u8;
        return (
            128u8.saturating_add(sig),
            format!("stopped by signal {sig}, so it didn't finish"),
        );
    }
    if gate_exit >= 126 {
        let code = u8::try_from(gate_exit).unwrap_or(126);
        return (code, format!("it couldn't run (exit {gate_exit})"));
    }
    let Some(receipt) = receipt else {
        return (
            EXIT_FAILED,
            format!(
                "failed: the gate wrote no receipt for {} where it was asked to \
                 (exit {gate_exit}; a branch older than psiv-gate pr-gate needs main merged in)",
                short12(commit)
            ),
        );
    };
    if receipt.get("tier").and_then(Value::as_str) != Some("full") {
        let tier = value_as_display(receipt.get("tier"));
        return (
            EXIT_FAILED,
            format!("failed: that was the {tier} tier, not the full gate"),
        );
    }
    if receipt.get("dirty").and_then(Value::as_bool) != Some(false) {
        return (
            EXIT_FAILED,
            "failed: the tree it ran on wasn't clean".into(),
        );
    }
    let Some(missing) = receipt.get("missing_inputs").and_then(Value::as_array) else {
        return (
            EXIT_FAILED,
            "failed: its receipt doesn't say which inputs it had".into(),
        );
    };
    if !missing.is_empty() {
        let names: Vec<String> = missing
            .iter()
            .map(|m| format!("`{}`", cell(&value_as_display(Some(m)))))
            .collect();
        return (
            EXIT_FAILED,
            format!("failed: partial, without {}", names.join(", ")),
        );
    }
    let Some(commands) = receipt.get("commands").and_then(Value::as_array) else {
        return (
            EXIT_FAILED,
            "failed: its receipt has no command results".into(),
        );
    };
    if commands.is_empty() {
        return (
            EXIT_FAILED,
            "failed: its receipt has no command results".into(),
        );
    }
    let failed = commands
        .iter()
        .filter(|r| r.get("exit_code").and_then(Value::as_i64) != Some(0))
        .count();
    let receipt_exit = receipt.get("exit_code").and_then(Value::as_i64);
    if failed > 0 || receipt_exit != Some(0) {
        return (
            EXIT_FAILED,
            format!("failed, {failed} of {} commands", commands.len()),
        );
    }
    if gate_exit != 0 {
        return (
            EXIT_FAILED,
            format!("failed: every command passed, but the gate exited {gate_exit}"),
        );
    }
    (EXIT_PASSED, "passed".into())
}
