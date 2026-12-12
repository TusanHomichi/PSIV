//! The check with the real runner: a tiny route played over the committed
//! zero-ROM sandbox pack, then resumed by `resume-check` with no `--binary`,
//! so each resume is this binary's own `run` subcommand and each halt the
//! runner's own report.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::common::bin;
use crate::fixture::{OK, PROBLEMS, read, write};

/// A route of three chapters with no objectives; chapter `c` expects a flag
/// the sandbox never sets when `halting`.
fn tiny_route(halting: bool) -> Value {
    let mut chapters: Vec<Value> = ["a", "b", "c"]
        .iter()
        .map(|id| {
            json!({"id": id, "title": id, "source": "synthetic",
            "random_battle_policy": "attack_all", "objectives": []})
        })
        .collect();
    if halting {
        chapters[2]["objectives"] = json!([{"do": "expect", "flags_set": ["event:9"]}]);
    }
    json!({"format": 1, "title": "Tiny", "chapters": chapters})
}

fn run_in(dir: &Path, args: &[&str]) -> (Option<i32>, String) {
    let out = bin().current_dir(dir).args(args).output().unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.code(), text)
}

#[test]
fn the_real_runner_resumes_through_the_default_binary() {
    let scratch = psiv_testkit::scratch_dir("resume-check-real");
    let dir = scratch.path();
    let pack = psiv_testkit::sandbox_pack();
    let pack = pack.to_str().unwrap();
    write(&dir.join("route.json"), &tiny_route(false).to_string());
    write(&dir.join("halting.json"), &tiny_route(true).to_string());
    write(
        &dir.join("empty.json"),
        &json!({"format": 1, "halts": []}).to_string(),
    );
    let halt = json!({"chapter": "c", "objective": 0, "objective_kind": "expect",
        "kind": "expect_failed", "resumes": ["b", "c"],
        "issue": "https://github.com/TusanHomichi/PSIV/issues/1", "date": "2026-12-12"});
    write(
        &dir.join("listed.json"),
        &json!({"format": 1, "halts": [halt]}).to_string(),
    );
    let (code, out) = run_in(
        dir,
        &[
            "run",
            "route.json",
            "--pack",
            pack,
            "--save-dir",
            "run",
            "--tape",
            "run/run.tape",
            "--report",
            "run/report.json",
        ],
    );
    assert_eq!(code, OK, "{out}");
    let check = |route: &str, manifest: &str, out: &str| {
        run_in(
            dir,
            &[
                "resume-check",
                "--run",
                "run",
                "--route",
                route,
                "--manifest",
                manifest,
                "--pack",
                pack,
                "--out",
                out,
                "--jobs",
                "2",
            ],
        )
    };
    let (code, out) = check("route.json", "empty.json", "finishes");
    assert_eq!(code, OK, "{out}");
    let summary: Value = serde_json::from_str(&read(&dir.join("finishes/summary.json"))).unwrap();
    assert_eq!(summary["completed"], 2, "{summary}");
    let ran = PathBuf::from(summary["binary"].as_str().unwrap());
    assert_eq!(
        ran.canonicalize().unwrap(),
        Path::new(env!("CARGO_BIN_EXE_psiv-campaign"))
            .canonicalize()
            .unwrap(),
        "the resumes ran the binary that ran the check"
    );
    let (code, out) = check("halting.json", "listed.json", "listed");
    assert_eq!(code, OK, "{out}");
    let (code, out) = check("halting.json", "empty.json", "unlisted");
    assert_eq!(code, PROBLEMS, "{out}");
    let summary: Value = serde_json::from_str(&read(&dir.join("unlisted/summary.json"))).unwrap();
    assert_eq!(
        summary["problems"],
        json!([
            "resume from b halts at chapter c objective 0 expect (expect_failed), which the \
             manifest does not list: flag event:0x9 is clear, expected set",
            "resume from c halts at chapter c objective 0 expect (expect_failed), which the \
             manifest does not list: flag event:0x9 is clear, expected set"
        ])
    );
}
