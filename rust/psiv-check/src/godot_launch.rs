//! Launching a prepared Godot project belongs to the native verifier.
//! Keep the remaining command clients and the quick starts on that path.

use std::path::Path;

use crate::{
    docs::COMMAND_FENCE_LANGS,
    markdown::{Document, fence_language},
    shell,
    text::read_text_lossy,
};
use psiv_release::godot::{VERSION_FILE, required_version};

mod python;
use python::python_prepares;

#[cfg(test)]
mod tests;

const QUICK_STARTS: &[&str] = &["README.md", "docs/DEVELOPMENT.md", "docs/MODDING.md"];

const CLIENTS: &[&str] = &[
    "tools/certify.py",
    "tools/verify_native_tape.py",
    "tools/verify_native_route.py",
    "tools/verify_native_flash_attack.py",
    "tools/verify_ending_staff.py",
    "tools/verify_ending_credits.py",
    "tools/godot.py",
];

// A project may be prepared separately from the module that launches it.
const BUILDERS: &[(&str, &str)] = &[
    (
        "rust/psiv-native-verify/src/certification/orchestrate.rs",
        "create_run_root(",
    ),
    (
        "rust/psiv-native-verify/src/tape/runner.rs",
        "create_run_root(",
    ),
    (
        "rust/psiv-native-verify/src/route/runner.rs",
        "create_run_root(",
    ),
    (
        "rust/psiv-native-verify/src/flash_attack/runner.rs",
        "create_run_root(",
    ),
    (
        "rust/psiv-native-verify/src/ending/runner.rs",
        "create_run_root(",
    ),
    (
        "rust/psiv-native-verify/src/godot/launch.rs",
        "create_for_launch(",
    ),
    (
        "rust/psiv-native-verify/src/certification/runner.rs",
        "godot_command_for(",
    ),
    (
        "rust/psiv-native-verify/src/tape/env.rs",
        "godot_command_for(",
    ),
    (
        "rust/psiv-native-verify/src/flash_attack/runner.rs",
        "godot_command_for(",
    ),
    (
        "rust/psiv-native-verify/src/ending/runner.rs",
        "godot_command_for(",
    ),
    (
        "rust/psiv-native-verify/src/godot/launch.rs",
        "godot_command_for(",
    ),
];

fn word(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

fn host_godot(line: &str, version: &str) -> bool {
    let line = line.to_lowercase();
    line.contains(&format!("godot-{version}"))
        || line.split(".local/bin/").skip(1).any(|s| {
            s.split(|c| !word(c) && c != '.' && c != '-')
                .next()
                .is_some_and(|name| name.contains("godot"))
        })
        || line.split("godot_v").skip(1).any(|s| {
            s.trim_start_matches(|c| word(c) || c == '.')
                .starts_with("-stable")
        })
}

fn path_flag(text: &str) -> bool {
    text.match_indices("--path")
        .any(|(start, flag)| !text[start + flag.len()..].starts_with(|c| word(c) || c == '-'))
}

fn shell_path_flag(line: &str) -> bool {
    line.match_indices("--path").any(|(start, flag)| {
        let command = line[..start]
            .rsplit([';', '&', '|', '(', ')', '`'])
            .next()
            .unwrap_or_default()
            .trim();
        command != "psiv-oracle" && !line[start + flag.len()..].starts_with(|c| word(c) || c == '-')
    })
}

fn bare_engine(text: &str, shell: bool) -> bool {
    text.match_indices("godot").any(|(start, name)| {
        !text[..start].ends_with(|c| word(c) || matches!(c, '.' | '$' | '-'))
            && !text[start + name.len()..]
                .starts_with(|c| word(c) || matches!(c, '.' | '-') || (shell && c == '/'))
    })
}

fn bare_resolver(line: &str) -> bool {
    line.split("tools/godot.py").skip(1).any(|tail| {
        let rest = tail.strip_prefix(['\'', '"']).unwrap_or(tail).trim_start();
        rest.is_empty() || rest.starts_with([')', ';', '&', '|', '>'])
    })
}

fn launcher_problems(name: &str, text: &str) -> Vec<String> {
    if name.ends_with(".py") {
        return python::problems(name, text);
    }
    let mut problems = Vec::new();
    let code = text
        .lines()
        .map(shell::without_comment)
        .collect::<Vec<_>>()
        .join("\n");
    for (number, line) in code.replace("\\\n", " ").lines().enumerate() {
        for (used, what) in [
            (bare_resolver(line), "the bare Godot resolver"),
            (line.contains("PSIV_GODOT"), "PSIV_GODOT"),
            (shell_path_flag(line), "Godot's --path"),
            (line.contains("project.godot"), "a project.godot"),
            (bare_engine(line, true), "a bare godot"),
        ] {
            if used {
                problems.push(format!("{name}:{}: launcher names {what}", number + 1));
            }
        }
    }
    problems
}

fn markdown_prepares(text: &str) -> bool {
    Document::parse(text).fences.iter().any(|fence| {
        COMMAND_FENCE_LANGS.contains(&fence_language(&fence.info).as_str())
            && fence
                .body
                .iter()
                .any(|(_, line)| line.trim() == "python3 tools/godot.py prepare")
    })
}

fn shell_command(text: &str, accept: impl Fn(&str) -> bool) -> bool {
    let mut delimiter: Option<(String, bool)> = None;
    for line in text.lines() {
        if let Some((end, strip_tabs)) = &delimiter {
            let marker = if *strip_tabs {
                line.trim_start_matches('\t')
            } else {
                line
            };
            if marker == end {
                delimiter = None;
            }
            continue;
        }
        let line = shell::without_comment(line);
        if let Some((head, tail)) = line.split_once("<<")
            && !tail.starts_with('<')
            && !head.contains("((")
        {
            let strip_tabs = tail.starts_with('-');
            let tail = tail.strip_prefix('-').unwrap_or(tail).trim_start();
            if let Some(tag) = shell::shell_words(tail).into_iter().next() {
                delimiter = Some((tag, strip_tabs));
            }
        }
        let cmd = line.trim_start();
        let cmd = cmd.strip_prefix("nohup ").unwrap_or(cmd).trim_start();
        let cmd = cmd
            .split_once("$(")
            .and_then(|(lhs, command)| {
                let variable = lhs.trim_end_matches('"').strip_suffix('=')?;
                (!variable.is_empty() && variable.chars().all(word)).then_some(command)
            })
            .unwrap_or(cmd);
        if !cmd.starts_with("python3 ") {
            continue;
        }
        let mut words = cmd.split_whitespace().skip(1);
        let path = words.next().unwrap_or("").trim_matches('"');
        if matches!(path, "tools/godot.py" | "$HERE/tools/godot.py")
            && words.next().is_some_and(&accept)
        {
            return true;
        }
    }
    false
}

fn shell_prepares(text: &str) -> bool {
    shell_command(text, |action| {
        matches!(action, "prepare" | "run-root" | "run")
    })
}

fn check_required(root: &Path, problems: &mut Vec<String>) {
    let mut check = |name: &str, test: &dyn Fn(&str) -> bool, expected: &str| match read_text_lossy(
        &root.join(name),
    ) {
        None => problems.push(format!("{name}:1: cannot read launch contract")),
        Some(source) if !test(&source) => problems.push(format!("{name}:1: {expected}")),
        _ => {}
    };
    check(
        "godot/run.sh",
        &|s| shell_prepares(s) && shell_command(s, |action| action == "run"),
        "launch the prepared project through tools/godot.py run",
    );
    for name in QUICK_STARTS {
        check(
            name,
            &markdown_prepares,
            "quick start needs the Godot prepare command",
        );
    }
    for name in CLIENTS {
        check(
            name,
            &|s| matches!(python_prepares(s), Ok(false)),
            "leave project preparation to the native verifier",
        );
    }
    for (path, needle) in BUILDERS {
        check(
            path,
            &|s| s.contains(needle),
            &format!("missing shared builder call {needle}"),
        );
    }
}

pub(super) fn check(root: &Path, files: &[String]) -> Vec<String> {
    let mut problems = Vec::new();
    check_required(root, &mut problems);
    // godot_pins already diagnoses an invalid or missing version.
    let version = required_version(&root.join(VERSION_FILE)).ok();
    for name in files {
        if ![".py", ".sh", ".gd", ".rs"]
            .iter()
            .any(|suffix| name.ends_with(suffix))
            || name == "rust/psiv-check/src/godot_launch/tests.rs"
        {
            continue;
        }
        let Some(text) = read_text_lossy(&root.join(name)) else {
            problems.push(format!("{name}:1: cannot read Godot launch source"));
            continue;
        };
        if let Some(version) = &version {
            for (i, line) in text.lines().enumerate() {
                if host_godot(line, version) {
                    problems.push(format!(
                        "{name}:{}: host Godot path or pinned version in source",
                        i + 1
                    ));
                }
            }
        }
        if !["tools/", "godot/", "oracle/"]
            .iter()
            .any(|dir| name.starts_with(dir))
            || name.ends_with(".rs")
        {
            continue;
        }
        if text.contains("extension_list") {
            problems.push(format!(
                "{name}:1: the native verifier owns the extension index"
            ));
        }
        if !name.ends_with(".gd") {
            problems.extend(launcher_problems(name, &text));
        }
    }
    problems
}
