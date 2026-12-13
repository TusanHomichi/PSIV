//! Exercise the real CLI with disposable runs, archived logs and a stub
//! executable. No pack, game session or existing save is needed.

mod common;

use std::fs;
use std::path::Path;
use std::process::Command;

use psiv_testkit::{TempDir, scratch_dir};
use serde_json::{Value, json};

#[cfg(unix)]
const LOG: &str = "chapter town-training: 120 frames, 3 battles, saved x; party Chaz L12 50/50
chapter boss: 40 frames, 1 battles, saved y; party Chaz L12 0/50
  event battle 4: frames 130..160; party Chaz 0/50 down; down: Chaz
tape t (160 frames); digest 00ff";
#[cfg(unix)]
const BATTLES: &str = "   town-training: 120 frames, 3 battles; Chaz L12 50/50
   boss event battle 4: frames 130..160; party Chaz 0/50 down; down: Chaz\n";

fn route() -> Value {
    json!({"chapters": [
        {"id":"start", "objectives":[{"do":"go_to"}]},
        {"id":"town-training", "objectives":[
            {"do":"patrol", "until":{"party_level_at_least":10}}]},
        {"id":"boss", "objectives":[{"do":"fight_scripted"}]}
    ]})
}

fn fixture() -> TempDir {
    let dir = scratch_dir("route-sweep");
    fs::write(dir.join("input.json"), route().to_string()).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let script = dir.join("stub");
        fs::write(&script, format!(r#"#!/bin/sh
set -eu
printf '%s\n' "$@" > command
echo diagnostic >&2
if [ "$4" = runs/fail ]; then exit 1; fi
echo tape > "$6"
cat <<'LOG'
{LOG}
LOG
if [ "${{9:-}}" = --from-chapter ]; then
    echo 'HALTED in chapter boss at objective 0 (fight_scripted): lost_battle -- defeated'
    echo '{{"result":"halted","battles":[{{"kind":"event","id":4,"party_at_end":[{{"name":"Chaz","hp":0,"max_hp":50,"standing":false}}]}}]}}' > "$8"
    exit 2
fi
echo COMPLETED
"#)).unwrap();
        fs::set_permissions(script, fs::Permissions::from_mode(0o700)).unwrap();
    }
    dir
}

fn sweep(dir: &Path) -> Command {
    let mut cmd = common::bin();
    cmd.current_dir(dir).args([
        "sweep",
        "--route",
        "input.json",
        "--binary",
        "./stub",
        "--out-root",
        "runs",
    ]);
    cmd
}

fn check(cmd: &mut Command, code: i32) -> String {
    let out = cmd.output().unwrap();
    assert_eq!(out.status.code(), Some(code), "{cmd:?}: {out:?}");
    if out.stderr.is_empty() {
        String::from_utf8(out.stdout).unwrap()
    } else {
        assert_eq!(code, 2, "{out:?}");
        assert!(out.stdout.is_empty(), "{out:?}");
        String::from_utf8(out.stderr).unwrap()
    }
}

fn refused(dir: &Path, args: &[&str], message: &str) {
    let err = check(sweep(dir).args(args), 2);
    assert!(err.contains(message), "{args:?}: {err}");
    assert!(
        !dir.join("command").exists(),
        "{args:?} launched the runner"
    );
}

fn read(dir: &Path, file: &str) -> String {
    fs::read_to_string(dir.join(file)).unwrap()
}

fn seed(dir: &Path, run: &str) {
    let previous = dir.join(run).join("01-town-training");
    fs::create_dir_all(previous.join("extra")).unwrap();
    fs::write(previous.join("slot_1.sram"), "save").unwrap();
    fs::write(previous.join("extra/file"), "also copied").unwrap();
}

#[cfg(unix)]
#[test]
fn a_patrol_takes_a_level_and_money_and_a_chapter_drops() {
    let dir = fixture();
    check(
        sweep(&dir).args([
            "try",
            "--level",
            "town-training=7",
            "--money",
            "town-training=500",
            "--drop",
            "start",
            "--level=town-training=8",
        ]),
        0,
    );
    let changed: Value = serde_json::from_str(&read(&dir, "runs/try/route.json")).unwrap();
    let mut expected = route();
    expected["chapters"].as_array_mut().unwrap().remove(0);
    expected["chapters"][0]["objectives"][0]["until"] =
        json!({"party_level_at_least":8,"money_at_least":500});
    assert_eq!(changed, expected);
    assert_eq!(read(&dir, "input.json"), route().to_string());
}

#[test]
fn an_unknown_chapter_or_one_without_a_patrol_is_refused() {
    let dir = fixture();
    refused(&dir, &["x", "--level", "nowhere=3"], "no chapter 'nowhere'");
    refused(&dir, &["x", "--money", "boss=3"], "boss has 0 patrols");
    refused(&dir, &["x", "--drop", "nowhere"], "no chapter 'nowhere'");
    for pair in ["boss:3", "boss=", "boss=-1", "boss=+2", "boss=256"] {
        refused(&dir, &["x", "--level", pair], "CHAPTER=N");
    }
    let mut two = route();
    two["chapters"][1]["objectives"]
        .as_array_mut()
        .unwrap()
        .push(json!({"do":"patrol"}));
    fs::write(dir.join("input.json"), two.to_string()).unwrap();
    refused(&dir, &["x", "--level", "town-training=3"], "has 2 patrols");
}

#[cfg(unix)]
#[test]
fn a_full_run_plays_the_variant_and_summarizes_it() {
    let dir = fixture();
    let out = check(
        sweep(&dir).args([
            "try-8",
            "--level",
            "town-training=8",
            "--until-chapter",
            "boss",
            "--pack",
            "a pack",
        ]),
        0,
    );
    let changed: Value = serde_json::from_str(&read(&dir, "runs/try-8/route.json")).unwrap();
    assert_eq!(
        changed["chapters"][1]["objectives"][0]["until"],
        json!({"party_level_at_least":8})
    );
    assert_eq!(
        read(&dir, "command").lines().collect::<Vec<_>>(),
        [
            "run",
            "runs/try-8/route.json",
            "--save-dir",
            "runs/try-8",
            "--tape",
            "runs/try-8/run.tape",
            "--report",
            "runs/try-8/report.json",
            "--until-chapter",
            "boss",
            "--pack",
            "a pack"
        ]
    );
    assert_eq!(
        read(&dir, "runs/try-8/out.log"),
        format!("{LOG}\nCOMPLETED\n")
    );
    assert_eq!(read(&dir, "runs/try-8/err.log"), "diagnostic\n");
    assert_eq!(read(&dir, "runs/try-8/run.tape"), "tape\n");
    assert_eq!(
        out,
        format!("== try-8: 160 frames, digest 00ff; completed\n{BATTLES}")
    );
}

#[cfg(unix)]
#[test]
fn a_seeded_run_copies_the_save_before_its_first_chapter() {
    let dir = fixture();
    seed(&dir, "seed");
    let out = check(
        sweep(&dir).args(["snap", "--seed", "seed", "--from-chapter", "boss"]),
        2,
    );
    assert_eq!(read(&dir, "runs/snap/01-town-training/slot_1.sram"), "save");
    assert_eq!(
        read(&dir, "runs/snap/01-town-training/extra/file"),
        "also copied"
    );
    assert!(read(&dir, "command").ends_with("--from-chapter\nboss\n"));
    assert!(out.contains("HALTED in chapter boss"));
    assert!(out.ends_with(&format!(
        "{BATTLES}   last battle: event 4; party Chaz 0/50\n"
    )));
    assert_eq!(
        check(
            common::bin()
                .current_dir(&dir)
                .args(["sweep", "--summarize", "runs/snap"]),
            0
        ),
        out
    );
    fs::write(dir.join("runs/snap/01-town-training/slot_1.sram"), "new").unwrap();
    assert_eq!(read(&dir, "seed/01-town-training/slot_1.sram"), "save");
}

#[cfg(unix)]
#[test]
fn drops_change_the_predecessor_index_and_defaults_use_the_working_directory() {
    let dir = fixture();
    let route = dir.join("rust/psiv-campaign/routes/main.json");
    fs::create_dir_all(route.parent().unwrap()).unwrap();
    fs::rename(dir.join("input.json"), route).unwrap();
    seed(&dir, "seed");
    fs::rename(
        dir.join("seed/01-town-training"),
        dir.join("seed/00-town-training"),
    )
    .unwrap();
    check(
        common::bin().current_dir(&dir).args([
            "sweep",
            "snap",
            "--binary",
            "./stub",
            "--drop",
            "start",
            "--seed",
            "seed",
            "--from-chapter",
            "boss",
        ]),
        2,
    );
    assert_eq!(
        read(&dir, "build/sweep/snap/00-town-training/slot_1.sram"),
        "save"
    );
}

#[test]
fn the_default_executable_is_a_fresh_runner() {
    let dir = fixture();
    // The full runner rejects this intentionally minimal fixture before loading a pack.
    let out = check(
        common::bin().current_dir(&dir).args([
            "sweep",
            "invalid",
            "--route",
            "input.json",
            "--pack",
            "absent",
        ]),
        1,
    );
    assert_eq!(out, "== invalid: no tape\n");
    assert!(read(&dir, "build/sweep/invalid/err.log").contains("missing field"));
}

#[test]
fn refusals_run_nothing_and_leave_the_earlier_run_in_place() {
    let dir = fixture();
    fs::create_dir_all(dir.join("runs/x")).unwrap();
    fs::write(dir.join("runs/x/keep"), "earlier").unwrap();
    for (args, message) in [
        (&["--from-chapter", "boss"][..], "go together"),
        (&["--seed", "none"], "go together"),
        (&["--level", "nowhere=3"], "no chapter 'nowhere'"),
        (
            &["--seed", "none", "--from-chapter", "boss"],
            "the seed has no save",
        ),
        (
            &["--seed", "none", "--from-chapter", "start"],
            "first chapter",
        ),
        (
            &[
                "--seed",
                "none",
                "--from-chapter",
                "boss",
                "--until-chapter",
                "start",
            ],
            "comes after",
        ),
        (
            &["--drop", "boss", "--until-chapter", "boss"],
            "in the changed route",
        ),
        (&["--route", "missing"], "cannot read the route"),
        (&["--levell", "town-training=2"], "unknown option"),
        (&["--level", "--replace"], "needs a value"),
    ] {
        let mut argv = vec!["x", "--replace"];
        argv.extend_from_slice(args);
        refused(&dir, &argv, message);
        assert_eq!(read(&dir, "runs/x/keep"), "earlier");
    }
}

#[test]
fn malformed_routes_and_inputs_inside_the_target_are_kept() {
    let dir = fixture();
    fs::create_dir_all(dir.join("runs/x")).unwrap();
    fs::copy(dir.join("input.json"), dir.join("runs/x/input.json")).unwrap();
    refused(
        &dir,
        &["x", "--replace", "--route", "runs/x/input.json"],
        "remove input",
    );
    for (input, message) in [
        ("{", "cannot read the route"),
        ("{}", "chapters array"),
        (r#"{"chapters":[]}"#, "no chapters"),
        (r#"{"chapters":[{}]}"#, "string id"),
        (
            r#"{"chapters":[{"id":"a","objectives":[]},{"id":"a","objectives":[]}]}"#,
            "duplicate",
        ),
    ] {
        fs::write(dir.join("input.json"), input).unwrap();
        refused(&dir, &["x", "--replace"], message);
        assert_eq!(read(&dir, "runs/x/input.json"), route().to_string());
    }
}

#[test]
fn replacement_protects_the_selected_pack() {
    for selector in ["--pack", "PSIV_PACK", "PSIV_RUNTIME_PACK"] {
        let dir = fixture();
        let pack = dir.join("runs/x/pack");
        fs::create_dir_all(&pack).unwrap();
        let marker = pack.join("manifest.json");
        fs::write(&marker, "{}").unwrap();
        let mut cmd = sweep(&dir);
        cmd.args(["x", "--replace"])
            .env_remove("PSIV_PACK")
            .env_remove("PSIV_RUNTIME_PACK");
        if selector == "--pack" {
            cmd.arg(selector).arg(&pack);
        } else {
            cmd.env(selector, &pack);
        }
        let output = cmd.output().unwrap();
        assert!(marker.is_file(), "{selector} pack was removed");
        assert_eq!(output.status.code(), Some(2), "{selector}: {output:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("remove input"));
        assert!(!dir.join("command").exists());
    }
}

#[test]
fn absolute_dot_and_nested_names_are_refused() {
    let dir = fixture();
    let outside = dir.join("elsewhere");
    for name in [
        outside.to_str().unwrap(),
        ".",
        "..",
        "a/b",
        r"a\b",
        "two words",
    ] {
        refused(&dir, &[name, "--replace"], "not one plain path component");
    }
}

#[test]
fn chapter_ids_cannot_escape_even_when_neither_edited_nor_seeded() {
    let dir = fixture();
    for id in [
        "x/../../outside",
        "..",
        ".",
        r"x\..\..\outside",
        "/absolute",
        "",
    ] {
        let mut input = route();
        input["chapters"][0]["id"] = json!(id);
        fs::write(dir.join("input.json"), input.to_string()).unwrap();
        refused(&dir, &["x", "--replace"], "chapter id");
    }
    assert!(!dir.join("runs").exists());
}

#[cfg(unix)]
#[test]
fn links_inside_the_out_root_are_refused_even_when_dangling_or_pointing_inside() {
    use std::os::unix::fs::symlink;
    let dir = fixture();
    fs::create_dir_all(dir.join("runs/inside")).unwrap();
    fs::create_dir(dir.join("outside")).unwrap();
    fs::write(dir.join("outside/keep"), "evidence").unwrap();
    for target in ["outside", "missing", "runs/inside"] {
        symlink(dir.join(target), dir.join("runs/link")).unwrap();
        refused(&dir, &["link", "--replace"], "link");
        fs::remove_file(dir.join("runs/link")).unwrap();
    }
    assert_eq!(read(&dir, "outside/keep"), "evidence");
}

#[test]
fn replacement_cannot_remove_or_write_into_its_seed() {
    let dir = fixture();
    for source in ["runs/x", "runs/x/nested", "runs"] {
        seed(&dir, source);
        refused(
            &dir,
            &["x", "--replace", "--seed", source, "--from-chapter", "boss"],
            "overlap",
        );
        assert_eq!(
            read(&dir.join(source), "01-town-training/slot_1.sram"),
            "save"
        );
    }
}

#[cfg(unix)]
#[test]
fn links_in_the_seed_are_never_followed_or_copied() {
    use std::os::unix::fs::symlink;
    let dir = fixture();
    seed(&dir, "seed");
    fs::create_dir_all(dir.join("runs/x")).unwrap();
    fs::write(dir.join("runs/x/keep"), "earlier").unwrap();
    for path in [
        "seed",
        "seed/01-town-training",
        "seed/01-town-training/slot_1.sram",
        "seed/01-town-training/extra/file",
    ] {
        let link = dir.join(path);
        let target = dir.join("real");
        fs::rename(&link, &target).unwrap();
        symlink(&target, &link).unwrap();
        refused(
            &dir,
            &["x", "--replace", "--seed", "seed", "--from-chapter", "boss"],
            "seed",
        );
        assert_eq!(read(&dir, "runs/x/keep"), "earlier");
        fs::remove_file(&link).unwrap();
        fs::rename(target, link).unwrap();
    }
}

#[test]
fn failed_launch_restores_the_run_and_releases_both_logs() {
    let dir = fixture();
    let run = dir.join("runs/same");
    fs::create_dir_all(&run).unwrap();
    fs::write(run.join("out.log"), "previous output").unwrap();
    fs::write(run.join("err.log"), "previous errors").unwrap();
    let failed = sweep(&dir)
        .args(["same", "--replace", "--binary"])
        .arg(dir.join("missing"))
        .output()
        .unwrap();
    assert_eq!(failed.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&failed.stderr).contains("cannot run"),
        "{failed:?}"
    );
    assert_eq!(read(&run, "out.log"), "previous output");
    assert_eq!(read(&run, "err.log"), "previous errors");
    assert_eq!(fs::read_dir(run).unwrap().count(), 2);
    assert_eq!(fs::read_dir(dir.join("runs")).unwrap().count(), 1);
}

#[cfg(unix)]
#[test]
fn an_earlier_run_is_kept_unless_replaced() {
    let dir = fixture();
    check(sweep(&dir).arg("same"), 0);
    fs::remove_file(dir.join("command")).unwrap();
    fs::write(dir.join("runs/same/old"), "earlier").unwrap();
    // Removing the old tree must unlink a nested link, never its target.
    fs::write(dir.join("keep"), "evidence").unwrap();
    std::os::unix::fs::symlink(dir.join("keep"), dir.join("runs/same/link")).unwrap();
    refused(&dir, &["same"], "holds an earlier run");
    let failed = sweep(&dir)
        .args(["same", "--replace", "--binary", "./missing"])
        .output()
        .unwrap();
    assert_eq!(failed.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&failed.stderr).contains("cannot run"));
    assert_eq!(read(&dir, "runs/same/old"), "earlier");
    check(sweep(&dir).args(["same", "--replace"]), 0);
    assert!(!dir.join("runs/same/old").exists());
    assert_eq!(read(&dir, "keep"), "evidence");
    assert_eq!(fs::read_dir(dir.join("runs")).unwrap().count(), 1);
}

#[cfg(unix)]
#[test]
fn runner_setup_failure_passes_through_with_its_logs() {
    let dir = fixture();
    assert_eq!(check(sweep(&dir).arg("fail"), 1), "== fail: no tape\n");
    assert_eq!(read(&dir, "runs/fail/err.log"), "diagnostic\n");
}

#[test]
fn a_run_without_output_says_so_and_archives_are_read_in_order() {
    let dir = fixture();
    fs::create_dir(dir.join("archive")).unwrap();
    fs::write(dir.join("archive/out.log"), b"\xff\r\nchapter training: 12345 frames, 7 battles, saved s; party healed\r\n  event battle 9: down: A\n  event battle 10: every member standing\ntape t (1234567 frames); digest abc\nHALTED here\n").unwrap();
    fs::write(dir.join("archive/report.json"), "truncated").unwrap();
    let out = check(
        common::bin()
            .current_dir(&dir)
            .args(["sweep", "--summarize", "missing", "archive"]),
        0,
    );
    assert_eq!(
        out,
        "== missing: no out.log\n== archive: 1,234,567 frames, digest abc; HALTED here\n   training: 12,345 frames, 7 battles; healed\n   training event battle 9: down: A\n   training event battle 10: every member standing\n"
    );
    assert!(!dir.join("missing").exists());
}
