//! CLI tests for `psiv-pack mod <init|diff|check|schema>`: the commands'
//! arguments, exit codes and messages. What a load or an export means is
//! `psiv_data::mods`'s own tests.

#[path = "support/editable_pack.rs"]
mod editable_pack;

use editable_pack::copy_tree;
use serde_json::{Value, json};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

/// Runs `psiv-pack mod <args>`: exit code, stdout, stderr.
fn run_mod<S: AsRef<OsStr>>(args: &[S]) -> (Option<i32>, String, String) {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_psiv-pack"))
        .arg("mod")
        .args(args)
        .output()
        .unwrap();
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn ok(args: &[&OsStr]) -> String {
    let (code, stdout, stderr) = run_mod(args);
    assert_eq!(code, Some(0), "{args:?}: {stderr}");
    stdout
}

fn refused(args: &[&OsStr]) -> String {
    let (code, _, stderr) = run_mod(args);
    assert_eq!(code, Some(2), "{args:?}: {stderr}");
    stderr
}

fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn write_json(path: &Path, value: &Value) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, serde_json::to_vec_pretty(value).unwrap()).unwrap();
}

#[test]
fn the_scratch_copy_of_a_read_only_pack_is_editable() {
    let scratch = psiv_testkit::scratch_dir("pack-mod-read-only");
    let source = scratch.join("source");
    let edited = scratch.join("edited");
    let file = source.join("battle/enemies.json");
    write_json(&file, &json!({"hp": 1}));
    let original = fs::metadata(&file).unwrap().permissions();
    let mut permissions = original.clone();
    permissions.set_readonly(true);
    fs::set_permissions(&file, permissions).unwrap();

    copy_tree(&source, &edited);
    let copy = edited.join("battle/enemies.json");
    assert!(!fs::metadata(&copy).unwrap().permissions().readonly());
    write_json(&copy, &json!({"hp": 2}));
    assert_eq!(read_json(&copy)["hp"], 2);
    assert_eq!(read_json(&file)["hp"], 1);
    assert!(fs::metadata(&file).unwrap().permissions().readonly());
    fs::set_permissions(file, original).unwrap();
}

fn os(s: &str) -> &OsStr {
    OsStr::new(s)
}

/// `mod init <dir> --id <id> <extra>...`
fn init(dir: &Path, id: &str, extra: &[&str]) {
    let mut args = vec![os("init"), dir.as_os_str(), os("--id"), os(id)];
    args.extend(extra.iter().map(|s| os(s)));
    ok(&args);
}

/// Init, check, export and re-check one mod against `pack`, with a stat
/// edit on enemy `enemy` and a chest edit on map `map_rel`.
fn round_trip(pack: &Path, scratch: &Path, enemy: u32, map_rel: &str) {
    let starter = scratch.join("starter");
    init(
        &starter,
        "starter",
        &["--name", "Starter Mod", "--author", "A"],
    );
    let manifest = read_json(&starter.join("mod.json"));
    assert_eq!(manifest["schema_version"], 1);
    assert_eq!(manifest["kind"], "overlay");
    assert_eq!(manifest["authors"], json!(["A"]));

    let enemies = read_json(&pack.join("battle/enemies.json"));
    let row = enemies["enemies"]
        .as_array()
        .unwrap()
        .iter()
        .position(|e| e["id"] == enemy)
        .unwrap();
    let map = read_json(&pack.join(map_rel));
    let white = map["treasure_chests"][0]["white_chest"].as_bool().unwrap();
    write_json(
        &starter.join("patches/battle/enemies.json"),
        &json!({"enemies": {enemy.to_string(): {"hp": 77}}}),
    );
    write_json(
        &starter.join("patches").join(map_rel),
        &json!({"treasure_chests": {"0": {"white_chest": !white}}}),
    );
    let stdout = ok(&[os("check"), pack.as_os_str(), starter.as_os_str()]);
    assert!(
        stdout.contains("ok: 1 mod(s), 2 patched file(s)"),
        "{stdout}"
    );

    // The same edits made to a copy of the pack export to a mod that checks.
    let edited = scratch.join("edited");
    copy_tree(pack, &edited);
    let mut enemies = enemies;
    enemies["enemies"][row]["hp"] = json!(77);
    write_json(&edited.join("battle/enemies.json"), &enemies);
    let mut map = map;
    map["treasure_chests"][0]["white_chest"] = json!(!white);
    write_json(&edited.join(map_rel), &map);
    let diffed = scratch.join("diffed");
    ok(&[
        os("diff"),
        pack.as_os_str(),
        edited.as_os_str(),
        diffed.as_os_str(),
        os("--id"),
        os("diffed"),
    ]);
    assert_eq!(
        read_json(&diffed.join("patches/battle/enemies.json")),
        json!({"enemies": {enemy.to_string(): {"hp": 77}}})
    );
    assert_eq!(
        read_json(&diffed.join("patches").join(map_rel)),
        json!({"treasure_chests": {"0": {"white_chest": !white}}})
    );
    ok(&[os("check"), pack.as_os_str(), diffed.as_os_str()]);

    // A value out of range, a typo, and a pre-kit `mod.json` each exit 2
    // naming the mod, the file and the field.
    for (patch, field) in [
        (json!({"enemies": {enemy.to_string(): {"hp": 70000}}}), "hp"),
        (json!({"enemies": {enemy.to_string(): {"HP": 99}}}), "HP"),
    ] {
        write_json(&starter.join("patches/battle/enemies.json"), &patch);
        let stderr = refused(&[os("check"), pack.as_os_str(), starter.as_os_str()]);
        let pointer = format!("/enemies/{enemy}/{field}");
        for needle in ["starter", "patches/battle/enemies.json", &pointer] {
            assert!(stderr.contains(needle), "{needle}: {stderr}");
        }
    }
    let legacy = scratch.join("legacy");
    write_json(
        &legacy.join("mod.json"),
        &json!({"format_version": 1, "id": "legacy", "name": "L", "version": "1.0.0"}),
    );
    let stderr = refused(&[os("check"), pack.as_os_str(), legacy.as_os_str()]);
    assert!(
        stderr.contains("mod.json") && stderr.contains("schema_version"),
        "{stderr}"
    );
}

#[test]
fn mod_init_check_and_diff_round_trip_on_the_sandbox() {
    let scratch = psiv_testkit::scratch_dir("pack-mod-cli-sandbox");
    round_trip(
        &psiv_testkit::sandbox_pack(),
        &scratch,
        10,
        "maps/010_SandboxTown.json",
    );
}

#[test]
fn mod_init_check_and_diff_round_trip_on_the_runtime_pack() {
    let Some(pack) = psiv_testkit::runtime_pack("mod.json") else {
        return;
    };
    let game = psiv_data::GameData::load(&pack).unwrap();
    let (id, _) = game
        .maps()
        .find(|(_, m)| !m.treasure_chests.is_empty())
        .expect("the cartridge has chests");
    let map_rel = game.manifest().entry(id).unwrap().json.clone();
    let scratch = psiv_testkit::scratch_dir("pack-mod-cli-runtime");
    round_trip(&pack, &scratch, 10, &map_rel);
}

#[test]
fn mod_diff_refuses_replaced_root_art_unless_allowed() {
    let scratch = psiv_testkit::scratch_dir("pack-mod-diff-derived");
    let pack = psiv_testkit::sandbox_pack();
    let edited = scratch.join("edited");
    copy_tree(&pack, &edited);
    let art = edited.join("title/background.png");
    let mut bytes = fs::read(&art).unwrap();
    bytes.push(0);
    fs::write(&art, bytes).unwrap();
    let out = scratch.join("out");
    let args = [
        os("diff"),
        pack.as_os_str(),
        edited.as_os_str(),
        out.as_os_str(),
        os("--id"),
        os("art"),
    ];
    let stderr = refused(&args);
    assert!(stderr.contains("--allow-derived"), "{stderr}");
    assert!(!out.exists());
    let mut allowed = args.to_vec();
    allowed.push(os("--allow-derived"));
    ok(&allowed);
    assert!(out.join("assets/title/background.png").is_file());
}

#[test]
fn mod_schema_generates_and_checks_sync_without_rom() {
    let published = psiv_testkit::repo_root().join("docs/schemas");
    ok(&[os("schema"), published.as_os_str(), os("--check")]);

    let scratch = psiv_testkit::scratch_dir("pack-mod-schema").join("schemas");
    ok(&[os("schema"), scratch.as_os_str()]);
    for rel in [
        "mod.schema.json",
        "settings.schema.json",
        "patches/battle/enemies.schema.json",
        "patches/dialogue/trees.schema.json",
        "patches/map.schema.json",
    ] {
        assert!(scratch.join(rel).is_file(), "{rel}");
    }
    ok(&[os("schema"), scratch.as_os_str(), os("--check")]);

    // A drifted, a missing and a stale schema each fail the check.
    fs::write(scratch.join("mod.schema.json"), "{}\n").unwrap();
    fs::remove_file(scratch.join("patches/map.schema.json")).unwrap();
    fs::write(scratch.join("patches/old.schema.json"), "{}\n").unwrap();
    let stderr = refused(&[os("schema"), scratch.as_os_str(), os("--check")]);
    for needle in [
        "mod.schema.json",
        "patches/map.schema.json",
        "patches/old.schema.json",
    ] {
        assert!(stderr.contains(needle), "{needle}: {stderr}");
    }
}

#[test]
fn mod_flags_are_refused_where_a_path_or_value_belongs_without_rom() {
    let scratch = psiv_testkit::scratch_dir("pack-mod-flags");

    // `check` takes no relation flags: one is refused, not read as a mod.
    let stderr = refused(&[os("check"), scratch.as_os_str(), os("--bogus")]);
    assert!(stderr.contains("unknown flag --bogus"), "{stderr}");
    let stderr = refused(&[os("check"), scratch.as_os_str(), os("--requires"), os("x")]);
    assert!(stderr.contains("unknown flag --requires"), "{stderr}");

    // A flag's value is never the next flag, and a refused init writes nothing.
    let starter = scratch.join("starter");
    let stderr = refused(&[
        os("init"),
        starter.as_os_str(),
        os("--name"),
        os("--id"),
        os("starter"),
    ]);
    assert!(stderr.contains("missing value for --name"), "{stderr}");
    assert!(!starter.exists());

    // Pre-kit flags name their replacement.
    for (flag, value) in [("--order", "10"), ("--dependency", "x")] {
        let stderr = refused(&[
            os("init"),
            starter.as_os_str(),
            os("--id"),
            os("starter"),
            os(flag),
            os(value),
        ]);
        assert!(stderr.contains(&format!("unknown flag {flag}")), "{stderr}");
        assert!(
            stderr.contains("--load-after") || stderr.contains("--requires"),
            "{stderr}"
        );
        assert!(!starter.exists());
    }

    // Repeated relation flags collect, and hex entry ids parse.
    init(
        &starter,
        "starter",
        &[
            "--requires",
            "core",
            "--requires",
            "art",
            "--load-after",
            "music",
            "--entry-map",
            "0x010",
        ],
    );
    let manifest = read_json(&starter.join("mod.json"));
    assert_eq!(manifest["requires"], json!({"art": "*", "core": "*"}));
    assert_eq!(manifest["load_after"], json!(["music"]));
    assert_eq!(manifest["game"], json!({"psiv": {"entry_map": 16}}));

    // After `--`, everything is a path, even one that starts with `--`.
    let (code, _, stderr) = run_mod(&[
        os("check"),
        os("--"),
        scratch.join("no-pack").as_os_str(),
        os("--a-mod-directory"),
    ]);
    assert_eq!(code, Some(2), "{stderr}");
    assert!(!stderr.contains("unknown flag"), "{stderr}");
}

#[test]
fn mod_check_compiles_scenes_and_orders_an_explicit_list_against_the_sandbox() {
    let sandbox = psiv_testkit::sandbox_pack();
    let scratch = psiv_testkit::scratch_dir("pack-mod-check-scenes");
    let scene = |dir: &PathBuf, npc: u32| {
        fs::create_dir_all(dir.join("scenes")).unwrap();
        fs::write(
            dir.join("scenes/talk.script"),
            format!(
                "scene 0x0001\nname \"talk\"\ntarget_map 0x010\nset_npc_dialogue {npc} 0\nend\n"
            ),
        )
        .unwrap();
    };

    let bad = scratch.join("bad-npc");
    init(&bad, "bad-npc", &[]);
    scene(&bad, 99);
    let stderr = refused(&[os("check"), sandbox.as_os_str(), bad.as_os_str()]);
    for needle in ["bad-npc", "scenes/talk.script", "99"] {
        assert!(stderr.contains(needle), "{needle}: {stderr}");
    }

    let good = scratch.join("good-scene");
    init(&good, "good-scene", &[]);
    scene(&good, 0);
    let stdout = ok(&[os("check"), sandbox.as_os_str(), good.as_os_str()]);
    assert!(stdout.contains("1 mod scene(s)"), "{stdout}");

    let needs = scratch.join("needs");
    init(
        &needs,
        "needs",
        &["--requires", "good-scene", "--load-after", "good-scene"],
    );
    let stderr = refused(&[os("check"), sandbox.as_os_str(), needs.as_os_str()]);
    assert!(stderr.contains("requires `good-scene`"), "{stderr}");
    let stderr = refused(&[
        os("check"),
        sandbox.as_os_str(),
        needs.as_os_str(),
        good.as_os_str(),
    ]);
    assert!(stderr.contains("breaks a rule"), "{stderr}");
    let stdout = ok(&[
        os("check"),
        sandbox.as_os_str(),
        good.as_os_str(),
        needs.as_os_str(),
    ]);
    assert!(stdout.contains("2 mod(s)"), "{stdout}");
}

#[test]
fn mod_check_refuses_an_entry_override_the_sandbox_cannot_start_at() {
    let sandbox = psiv_testkit::sandbox_pack();
    let scratch = psiv_testkit::scratch_dir("pack-mod-check-entry");
    for (id, flags, needle) in [
        (
            "bad-map",
            &["--entry-map", "0x9999"][..],
            Some("entry_map 0x9999"),
        ),
        (
            "bad-spawn",
            &["--entry-map", "0x010", "--entry-spawn", "5"][..],
            Some("out of range"),
        ),
        (
            "ok-entry",
            &["--entry-map", "0x010", "--entry-spawn", "0"][..],
            None,
        ),
    ] {
        let dir = scratch.join(id);
        init(&dir, id, flags);
        match needle {
            Some(needle) => {
                let stderr = refused(&[os("check"), sandbox.as_os_str(), dir.as_os_str()]);
                assert!(stderr.contains(needle), "{stderr}");
            }
            None => {
                ok(&[os("check"), sandbox.as_os_str(), dir.as_os_str()]);
            }
        }
    }
    // A spawn without a map is refused before anything is written.
    let lone = scratch.join("lone-spawn");
    let stderr = refused(&[
        os("init"),
        lone.as_os_str(),
        os("--id"),
        os("lone-spawn"),
        os("--entry-spawn"),
        os("1"),
    ]);
    assert!(stderr.contains("entry_map"), "{stderr}");
    assert!(!lone.exists());
}
