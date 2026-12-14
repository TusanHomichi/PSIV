//! Source-manifest, mention-boundary, launcher-wiring, and negative-control
//! tests ported from `tests/test_oracle_host_binary.py`.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::Command;

use psiv_oracle::host_binary::{
    DEFAULT_HOST_DIR_REL, SOURCES, host_sources, repo_root, source_fingerprint_for_repo,
};
use psiv_testkit::scratch_dir;

const HOST_NAME: &str = "psiv_oracle";
const BENIGN_AFTER: [&str; 3] = [".c", "_state", " --"];
const EXEMPT_FILES: [&str; 2] = ["oracle/host_binary.py", "tests/test_oracle_host_binary.py"];

const KNOWN_LAUNCHERS: [&str; 8] = [
    "oracle/force/runs.py",
    "oracle/scripts/anim_sweep.py",
    "oracle/scripts/damage_census.py",
    "oracle/scripts/find_battle.py",
    "oracle/scripts/navigate.py",
    "oracle/scripts/sweep_encounter.py",
    "tools/certify.py",
    "oracle/verify.sh",
];

/// Remove Markdown/docstring inline-code backtick spans (`...` or ``...``),
/// matching `INLINE_CODE` in `tests/test_oracle_host_binary.py`.
fn strip_inline_code(line: &str) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let start = i;
            while i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            if let Some(rel_end) = line[i..].find('`') {
                i += rel_end;
                while i < bytes.len() && bytes[i] == b'`' {
                    i += 1;
                }
                out.push(' ');
            } else {
                out.push_str(&line[start..i]);
            }
        } else {
            let ch = line[i..].chars().next().expect("valid utf8");
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

/// Match `bin["'\s]*/["'\s]*psiv_oracle` without an external regex engine.
fn contains_binary_path(code: &str) -> bool {
    let is_sep = |b: u8| matches!(b, b'"' | b'\'' | b' ' | b'\t');
    let bytes = code.as_bytes();
    let mut offset = 0;
    while let Some(pos) = code[offset..].find("bin") {
        let mut cursor = offset + pos + 3;
        while cursor < bytes.len() && is_sep(bytes[cursor]) {
            cursor += 1;
        }
        if cursor < bytes.len() && bytes[cursor] == b'/' {
            cursor += 1;
            while cursor < bytes.len() && is_sep(bytes[cursor]) {
                cursor += 1;
            }
            if code[cursor..].starts_with(HOST_NAME) {
                return true;
            }
        }
        offset += pos + 3;
    }
    false
}

/// True when `line` names the host executable directly rather than citing a
/// benign subject (`.c`, `_state`, ` --`) or prose inside backticks.
fn offending(line: &str) -> bool {
    let code = strip_inline_code(line);
    if contains_binary_path(&code) {
        return true;
    }
    let mut offset = 0;
    while let Some(pos) = code[offset..].find(HOST_NAME) {
        let after = &code[offset + pos + HOST_NAME.len()..];
        if !BENIGN_AFTER.iter().any(|prefix| after.starts_with(prefix)) {
            return true;
        }
        offset += pos + HOST_NAME.len();
    }
    false
}

fn collect_clean_tree_code_files(root: &Path, dir: &Path, out: &mut Vec<String>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            collect_clean_tree_code_files(root, &path, out);
        } else if file_type.is_file()
            && matches!(path.extension().and_then(|e| e.to_str()), Some("py" | "sh"))
            && let Ok(rel) = path.strip_prefix(root)
        {
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
}

fn tracked_code_files(root: &Path) -> Vec<String> {
    if root.join(".git").exists() {
        let output = Command::new("git")
            .args(["ls-files", "--", "*.py", "*.sh"])
            .current_dir(root)
            .output()
            .expect("run git ls-files");
        assert!(
            output.status.success(),
            "git ls-files failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        return String::from_utf8(output.stdout)
            .expect("utf8 git ls-files")
            .lines()
            .map(str::to_owned)
            .collect();
    }
    // Nix `cleanSource` sandbox strips `.git` and contains only tracked files.
    let mut files = Vec::new();
    for top in ["oracle", "tools", "tests"] {
        collect_clean_tree_code_files(root, &root.join(top), &mut files);
    }
    files.sort();
    files
}

fn scan_offenders(root: &Path, files: &[String]) -> Vec<String> {
    let mut found = Vec::new();
    for relative in files {
        if EXEMPT_FILES.contains(&relative.as_str()) {
            continue;
        }
        let Ok(bytes) = fs::read(root.join(relative)) else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);
        for (idx, line) in text.lines().enumerate() {
            if offending(line) {
                found.push(format!("{relative}:{}: {}", idx + 1, line.trim()));
            }
        }
    }
    found
}

#[test]
fn mention_boundary_distinguishes_launch_sites_from_prose() {
    let launch_sites = [
        r#"BIN = ROOT / "bin" / "psiv_oracle""#,
        "BIN=$ORACLE/bin/psiv_oracle",
        "        BIN=O / 'bin' / 'psiv_oracle'",
        r#"command = ["oracle/bin/psiv_oracle", "--core", CORE]"#,
        r#"subprocess.run(["psiv_oracle", "--core", CORE])"#,
        "cmd = [str(O / 'bin' / 'psiv_oracle')]",
    ];
    for line in launch_sites {
        assert!(offending(line), "expected launch site to offend: {line}");
    }

    let mentions_only = [
        "BIN=$(python3 -m oracle.host_binary --path)",
        r#"argv = [str(host_binary.ensure()), "--core", str(CORE)]"#,
        "``psiv_oracle`` - the headless host - in prose",
        "`--trace` is the CSV `psiv_oracle --rng-trace` writes: one row per call",
        r#"help="CSV from psiv_oracle --rng-trace")"#,
        r#"source = read(ROOT / "oracle" / "host" / "psiv_oracle.c")"#,
        r#"self.assertEqual(state["kind"], "psiv_oracle_state")"#,
    ];
    for line in mentions_only {
        assert!(!offending(line), "expected benign mention to pass: {line}");
    }
}

#[test]
fn compile_list_names_every_tracked_host_c_source_once() {
    let root = repo_root();
    let compiled_set: BTreeSet<&str> = SOURCES.iter().copied().collect();
    assert_eq!(
        compiled_set.len(),
        SOURCES.len(),
        "SOURCES must not contain duplicates"
    );

    let host_dir = root.join(DEFAULT_HOST_DIR_REL);
    let actual_c: BTreeSet<String> = host_sources(&host_dir)
        .expect("list tracked oracle/host sources")
        .into_iter()
        .filter(|path| path.extension().and_then(|e| e.to_str()) == Some("c"))
        .map(|path| {
            path.file_name()
                .expect("filename")
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    let expected_c: BTreeSet<String> = SOURCES.iter().map(|s| (*s).to_owned()).collect();
    assert_eq!(
        expected_c, actual_c,
        "SOURCES must match every .c translation unit in oracle/host/"
    );

    // Fingerprinting the tracked repo host directory succeeds and is stable.
    let fp1 = source_fingerprint_for_repo(&root).expect("repo fingerprint 1");
    let fp2 = source_fingerprint_for_repo(&root).expect("repo fingerprint 2");
    assert_eq!(fp1, fp2);
    assert_eq!(fp1.as_str().len(), 64);
}

#[test]
fn tracked_code_has_no_unmanaged_host_binary_paths_and_launchers_stay_wired() {
    let root = repo_root();
    let files = tracked_code_files(&root);
    let found = scan_offenders(&root, &files);
    assert!(
        found.is_empty(),
        "host binary path named outside owner:\n  {}",
        found.join("\n  ")
    );

    for relative in KNOWN_LAUNCHERS {
        let text = fs::read_to_string(root.join(relative)).expect("read known launcher");
        assert!(
            text.contains("host_binary"),
            "{relative} does not go through the host binary helper"
        );
    }

    let verify_sh = fs::read_to_string(root.join("oracle/verify.sh")).expect("read verify.sh");
    assert!(verify_sh.contains("python3 -m oracle.build_host"));
    assert!(verify_sh.contains("python3 -m oracle.host_binary --path"));
    assert!(
        !verify_sh.contains("gcc"),
        "verify.sh must not compile the host inline"
    );
}

#[test]
fn negative_control_catches_new_launcher_naming_the_host_binary() {
    let dir = scratch_dir("oracle-wiring-neg");
    // Assemble synthetic path at runtime so code-path checks never mistake it
    // for a broken tracked repository reference.
    let relative = format!("{}/{}.{}", "oracle", "new_launcher", "py");
    let launcher = dir.join(&relative);
    fs::create_dir_all(launcher.parent().expect("parent")).expect("mkdir");
    fs::write(
        launcher,
        concat!(
            "BIN = ROOT / \"oracle\" / \"bin\" / \"psiv_oracle\"\n",
            "subprocess.run([str(BIN), \"--core\", CORE])\n"
        ),
    )
    .expect("write synthetic launcher");

    let found = scan_offenders(dir.path(), std::slice::from_ref(&relative));
    assert_eq!(found.len(), 1, "expected 1 offender, got {found:?}");
    assert!(found[0].contains(&format!("{relative}:1")), "{}", found[0]);
    assert!(found[0].contains("bin"), "{}", found[0]);
    assert!(found[0].contains(HOST_NAME), "{}", found[0]);
}
