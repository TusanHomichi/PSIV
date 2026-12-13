//! The synthetic route, run, fake runner and manifest each case starts from.

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::common::bin;

pub const IDS: [&str; 4] = ["a", "b", "c", "d"];
pub const ISSUE: &str = "https://github.com/TusanHomichi/PSIV/issues/107";

/// A stand-in for `psiv-campaign run`: plays `plan/<chapter>` for the chapter
/// it is resumed at, after checking the predecessor save it was handed.
/// A resume publishes `started` after logging its start. The check writes
/// `exit` after the child returns. A plan can wait for one of these events
/// or require it to have happened already. Creating the output directory
/// only prepares the inputs and says nothing about when the fake ran.
const FAKE: &str = r#"#!/bin/sh
here=$(dirname "$0")
start=
saves=
report=
while [ "$#" -gt 0 ]; do
  case "$1" in
    --from-chapter) start=$2 ;;
    --save-dir) saves=$2 ;;
    --report) report=$2 ;;
  esac
  shift
done
plan="$here/plan/$start"
echo "$start" >> "$here/calls.log"
echo "start $start" >> "$here/events.log" || exit 1
trap 'echo "end $start" >> "$here/events.log"' EXIT
seed="$saves/$(cat "$plan/previous")/slot_1.sram"
[ -f "$seed" ] && [ "$(cat "$seed")" = "$(cat "$plan/expect")" ] || exit 1
: > "$saves/started" || exit 1
if [ -f "$plan/require" ]; then
  [ -e "$(dirname "$saves")/$(cat "$plan/require")" ] || exit 1
fi
if [ -f "$plan/wait-for" ]; then
  other="$(dirname "$saves")/$(cat "$plan/wait-for")"
  n=0
  while [ ! -e "$other" ] && [ "$n" -lt 600 ]; do sleep 0.05; n=$((n + 1)); done
  [ -e "$other" ] || exit 1
fi
if [ -f "$plan/preempt" ]; then
  target="$(dirname "$saves")/$(cat "$plan/preempt")"
  mkdir -p "$target"
  echo 0 > "$target/exit"
  cp "$plan/report.json" "$target/report.json"
fi
if [ -f "$plan/kill" ]; then kill -9 $$; fi
if [ -f "$plan/report.json" ]; then cp "$plan/report.json" "$report"; fi
exit "$(cat "$plan/exit")"
"#;

/// Where and how a planned resume halts.
#[derive(Debug, Clone, Copy)]
pub struct Halt {
    pub chapter: &'static str,
    pub objective: u64,
    pub objective_kind: &'static str,
    pub kind: &'static str,
    pub battle: Option<&'static str>,
}

pub const LOST: Halt = Halt {
    chapter: "d",
    objective: 2,
    objective_kind: "go_to",
    kind: "lost_battle",
    battle: Some("event:2"),
};

pub const STUCK: Halt = Halt {
    chapter: "d",
    objective: 0,
    objective_kind: "go_to",
    kind: "unreachable",
    battle: None,
};

/// What the fake does when resumed at a chapter.
#[derive(Debug, Clone, Copy)]
pub enum Step {
    /// A completed report, beside this exit status.
    Completed(i32),
    /// A halted report, beside this exit status.
    Halted(Halt, i32),
    /// Exit 1 and no report.
    Crash,
    /// Killed by SIGKILL before any report.
    Killed,
}

fn plan(b: Step, c: Step, d: Step) -> [(&'static str, Step); 3] {
    [("b", b), ("c", c), ("d", d)]
}

fn default_plan() -> [(&'static str, Step); 3] {
    plan(
        Step::Completed(0),
        Step::Halted(LOST, 2),
        Step::Halted(STUCK, 2),
    )
}

fn standing(up: bool) -> Value {
    json!([{"name": "Chaz", "hp": if up { 9 } else { 0 }, "max_hp": 9,
            "status": if up { 0 } else { 4 }, "standing": up}])
}

/// The report the real runner writes for `step`, if any.
fn report_of(step: Step) -> Option<Value> {
    match step {
        Step::Completed(_) => Some(json!({"result": "completed", "event_battles": [
            {"chapter": "d", "id": 1, "party_at_end": standing(true)}]})),
        Step::Halted(halt, _) => {
            let mut battles = vec![
                json!({"kind": "event", "id": 1, "end_frame": 5, "party_at_end": standing(true)}),
            ];
            if halt.kind == "lost_battle" {
                battles.push(match halt.battle {
                    Some("random") | None => json!({"kind": "encounter", "id": 40,
                        "end_frame": 9, "party_at_end": standing(false)}),
                    Some(event) => json!({"kind": "event",
                        "id": event.trim_start_matches("event:").parse::<u64>().unwrap(),
                        "end_frame": 9, "party_at_end": standing(false)}),
                });
            }
            Some(json!({"result": "halted", "chapter": halt.chapter,
                "objective_index": halt.objective, "objective_kind": halt.objective_kind,
                "halt": {"kind": halt.kind, "detail": "what happened"}, "battles": battles}))
        }
        Step::Crash | Step::Killed => None,
    }
}

fn halt_json(halt: Halt) -> serde_json::Map<String, Value> {
    let mut entry = json!({"chapter": halt.chapter, "objective": halt.objective,
        "objective_kind": halt.objective_kind, "kind": halt.kind});
    if let Some(battle) = halt.battle {
        entry["battle"] = json!(battle);
    }
    let Value::Object(entry) = entry else {
        unreachable!()
    };
    entry
}

/// A manifest entry for `halt` from `resumes`, with an issue and a date.
pub fn entry(halt: Halt, resumes: &[&str]) -> Value {
    let mut entry = halt_json(halt);
    entry.insert("resumes".into(), json!(resumes));
    entry.insert("issue".into(), json!(ISSUE));
    entry.insert("date".into(), json!("2026-10-07"));
    Value::Object(entry)
}

pub fn matching() -> Vec<Value> {
    vec![entry(LOST, &["c"]), entry(STUCK, &["d"])]
}

/// A route the runner's parser reads, with the chapter ids `ids`.
pub fn route_json(ids: &[&str]) -> Value {
    let chapters: Vec<Value> = ids
        .iter()
        .map(|id| {
            json!({"id": id, "title": id, "source": "synthetic",
            "random_battle_policy": "attack_all", "objectives": []})
        })
        .collect();
    json!({"format": 1, "title": "Synthetic", "chapters": chapters})
}

pub fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

pub fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

pub struct Check {
    _scratch: psiv_testkit::TempDir,
    pub root: PathBuf,
    pub route: PathBuf,
    pub seed: PathBuf,
    pub binary: PathBuf,
    pub manifest: PathBuf,
    runs: usize,
}

impl Check {
    pub fn new() -> Check {
        let scratch = psiv_testkit::scratch_dir("resume-check");
        let root = scratch.path().to_path_buf();
        let route = root.join("route.json");
        write(&route, &route_json(&IDS).to_string());
        let seed = root.join("seed");
        let chapters: Vec<Value> = IDS
            .iter()
            .enumerate()
            .map(|(index, id)| {
                let save = seed.join(format!("{index:02}-{id}")).join("slot_1.sram");
                write(&save, &format!("save of {id}"));
                json!({"index": index, "id": id, "save": save.display().to_string()})
            })
            .collect();
        write(
            &seed.join("report.json"),
            &json!({"result": "completed", "chapters": chapters}).to_string(),
        );
        let binary = root.join("bin").join("psiv-campaign");
        write(&binary, FAKE);
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
        let check = Check {
            _scratch: scratch,
            root: root.clone(),
            route,
            seed,
            binary,
            manifest: root.join("manifest.json"),
            runs: 0,
        };
        check.set_plan(&default_plan());
        check.write_manifest(&matching());
        check
    }

    pub fn fake(&self, name: &str) -> PathBuf {
        self.binary.parent().unwrap().join(name)
    }

    pub fn set_plan(&self, steps: &[(&str, Step)]) {
        for (id, step) in steps {
            let index = IDS.iter().position(|i| i == id).unwrap();
            let dir = self.fake("plan").join(id);
            if dir.exists() {
                std::fs::remove_dir_all(&dir).unwrap();
            }
            let previous = IDS[index - 1];
            write(
                &dir.join("previous"),
                &format!("{:02}-{previous}", index - 1),
            );
            write(&dir.join("expect"), &format!("save of {previous}"));
            let exit = match step {
                Step::Completed(exit) | Step::Halted(_, exit) => *exit,
                Step::Crash | Step::Killed => 1,
            };
            write(&dir.join("exit"), &exit.to_string());
            if let Some(report) = report_of(*step) {
                write(&dir.join("report.json"), &report.to_string());
            }
            if matches!(step, Step::Killed) {
                write(&dir.join("kill"), "");
            }
        }
    }

    /// Adds `name` (`require`, `wait-for`, `preempt`) to chapter `id`'s plan.
    pub fn plan_extra(&self, id: &str, name: &str, value: &str) {
        write(&self.fake("plan").join(id).join(name), value);
    }

    pub fn write_manifest(&self, halts: &[Value]) {
        write(
            &self.manifest,
            &json!({"format": 1, "halts": halts}).to_string(),
        );
    }

    pub fn calls(&self) -> Vec<String> {
        let mut calls: Vec<String> = std::fs::read_to_string(self.fake("calls.log"))
            .unwrap_or_default()
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        calls.sort();
        calls
    }

    pub fn out(&self, run: usize) -> PathBuf {
        self.root.join(format!("out{run}"))
    }

    /// Runs the check on the seed run into a fresh `out<N>`, at one job
    /// unless `extra` names `--jobs`.
    pub fn check(&mut self, extra: &[&str]) -> (Option<i32>, String) {
        self.runs += 1;
        let mut args = vec![
            "resume-check".to_owned(),
            "--route".into(),
            self.route.display().to_string(),
            "--manifest".into(),
            self.manifest.display().to_string(),
            "--run".into(),
            self.seed.display().to_string(),
            "--binary".into(),
            self.binary.display().to_string(),
            "--out".into(),
            self.out(self.runs).display().to_string(),
        ];
        if !extra.contains(&"--jobs") {
            args.extend(["--jobs".to_owned(), "1".to_owned()]);
        }
        args.extend(extra.iter().map(|arg| (*arg).to_owned()));
        run(&args)
    }

    pub fn evaluate(&self, dir: &Path) -> (Option<i32>, String) {
        run(&[
            "resume-check".to_owned(),
            "--route".into(),
            self.route.display().to_string(),
            "--manifest".into(),
            self.manifest.display().to_string(),
            "--evaluate".into(),
            dir.display().to_string(),
        ])
    }

    pub fn summary(&self) -> Value {
        serde_json::from_str(&read(&self.out(self.runs).join("summary.json"))).unwrap()
    }

    pub fn problems(&self) -> Vec<String> {
        serde_json::from_value(self.summary()["problems"].clone()).unwrap()
    }
}

pub fn run(args: &[String]) -> (Option<i32>, String) {
    let out = bin().args(args).output().unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.code(), text)
}

pub const OK: Option<i32> = Some(0);
pub const PROBLEMS: Option<i32> = Some(1);
pub const REFUSED: Option<i32> = Some(2);
