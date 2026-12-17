use std::path::Path;

use psiv_native_verify::zema::{self, MAP_RELATIVE_PATH, OUTPUT_FILE};
use serde_json::{Value, json};

use crate::helpers::{run_cli, solid_rgb_png};

fn write_zema_fixture(root: &Path) -> Value {
    std::fs::create_dir_all(root.join("maps")).unwrap();
    let words: Vec<u64> = (0..16).collect();
    let effect = json!({
        "at": "0x051E56",
        "words_hex": words.iter().map(|n| format!("0x{n:x}")).collect::<Vec<_>>(),
        "affects": {
            "npc_sheets": (0..7)
                .map(|n| json!({"npc_index": n, "to": format!("normal-{n}")}))
                .collect::<Vec<_>>(),
        },
    });
    let map = json!({"map_effects": [{"paths": [{"deferred_effects": [effect]}]}]});
    std::fs::write(
        root.join(MAP_RELATIVE_PATH),
        serde_json::to_string(&map).unwrap(),
    )
    .unwrap();

    let png_bytes = solid_rgb_png(1280, 800, [238, 0, 0]);
    let write_shot = |label: &str| {
        let path = root.join(format!("{label}.png"));
        std::fs::write(&path, &png_bytes).unwrap();
        path.to_string_lossy().into_owned()
    };

    let mut rows: Vec<Value> = (1..=50)
        .map(|n| {
            let label = format!("zema-page-{n:02}");
            json!({
                "label": label,
                "frame": n,
                "capture": write_shot(&label),
                "state": {
                    "map": 0x24,
                    "dialogue_page": {
                        "ready": true,
                        "tree": 105,
                        "lines": [n.to_string()],
                    },
                },
            })
        })
        .collect();
    for (label, y) in [("igglanova-halfway", 176), ("igglanova-arrived", 192)] {
        rows.push(json!({
            "label": label,
            "capture": write_shot(label),
            "state": {
                "map": 0x24,
                "temporary_objects": [{"id": 0x188, "position": [480, y]}],
            },
        }));
    }
    let mut cram_words = vec![0_u64; 48];
    cram_words.extend(words);
    rows.push(json!({
        "label": "zema-restored",
        "capture": write_shot("zema-restored"),
        "state": {
            "map": 0x24,
            "flags": [0x37],
            "active_npcs": (0..7).collect::<Vec<u64>>(),
            "cram": {"live": true, "words": cram_words},
            "npc_sheets": (0..7)
                .map(|n| json!({"index": n, "sheet": format!("normal-{n}")}))
                .collect::<Vec<_>>(),
        },
    }));

    let native = json!({"observations": rows});
    std::fs::write(
        root.join("native.json"),
        serde_json::to_string(&native).unwrap(),
    )
    .unwrap();
    native
}

#[test]
fn pages_entrance_and_resident_palette_with_negative_controls() {
    let root = psiv_testkit::scratch_dir("zema-pages");
    let good = write_zema_fixture(&root);
    let verdict = zema::verify(&good, &root).unwrap();
    assert!(verdict.pass);
    assert_eq!(verdict.pages, 50);
    assert_eq!(verdict.resident_sheets, 7);
    assert_eq!(verdict.palette_copy, "0x051E56");
    assert_eq!(verdict.cram_line, 3);
    assert_eq!(verdict.frames, (1..=50).collect::<Vec<u64>>());

    type ObservationMutation = (&'static str, fn(&mut Vec<Value>));
    // Keep the eight original mutation controls and check the page data itself.
    let mutations: [ObservationMutation; 15] = [
        ("duplicate page with floating-point tree", |rows| {
            rows[0]["state"]["dialogue_page"] = rows[1]["state"]["dialogue_page"].clone();
            rows[0]["state"]["dialogue_page"]["tree"] = json!(105.0);
        }),
        ("blank lines", |rows| {
            rows[0]["state"]["dialogue_page"]["lines"] = json!([" ", ""]);
        }),
        ("invalid tree", |rows| {
            rows[0]["state"]["dialogue_page"]["tree"] = json!(-1);
        }),
        ("nonnumeric tree", |rows| {
            rows[0]["state"]["dialogue_page"]["tree"] = json!("tree");
        }),
        ("missing lines", |rows| {
            rows[0]["state"]["dialogue_page"]["lines"] = Value::Null;
        }),
        ("empty lines", |rows| {
            rows[0]["state"]["dialogue_page"]["lines"] = json!([]);
        }),
        ("non-text line", |rows| {
            rows[0]["state"]["dialogue_page"]["lines"] = json!(["first", false]);
        }),
        ("missing page", |rows| {
            rows.remove(0);
        }),
        ("foreign capture path", |rows| {
            rows[0]["capture"] = rows[1]["capture"].clone();
        }),
        ("dialogue page not ready", |rows| {
            rows[0]["state"]["dialogue_page"]["ready"] = json!(false);
        }),
        ("non-increasing frame", |rows| {
            rows[1]["frame"] = json!(1);
        }),
        ("wrong igglanova position", |rows| {
            rows[50]["state"]["temporary_objects"][0]["position"] = json!([480, 175]);
        }),
        ("wrong cram word", |rows| {
            rows[52]["state"]["cram"]["words"][49] = json!(0);
        }),
        ("non-live cram", |rows| {
            rows[52]["state"]["cram"]["live"] = json!(false);
        }),
        ("petrified resident sheet", |rows| {
            rows[52]["state"]["npc_sheets"][0]["sheet"] = json!("petrified");
        }),
    ];

    for (name, mutate) in mutations {
        let mut bad = good.clone();
        mutate(bad["observations"].as_array_mut().unwrap());
        assert!(zema::verify(&bad, &root).is_err(), "{name}");
    }
}

#[test]
fn replacement_mapping_covers_every_active_resident_with_negative_controls() {
    let root = psiv_testkit::scratch_dir("zema-residents");
    let native = write_zema_fixture(&root);
    let map_path = root.join(MAP_RELATIVE_PATH);
    let original: Value = serde_json::from_slice(&std::fs::read(&map_path).unwrap()).unwrap();
    assert_eq!(zema::verify(&native, &root).unwrap().resident_sheets, 7);

    let pointer = "/map_effects/0/paths/0/deferred_effects/0/affects/npc_sheets";
    for count in [0_usize, 1, 6] {
        let mut bad_map = original.clone();
        bad_map
            .pointer_mut(pointer)
            .unwrap()
            .as_array_mut()
            .unwrap()
            .truncate(count);
        std::fs::write(&map_path, serde_json::to_string(&bad_map).unwrap()).unwrap();

        let mut petrified = native.clone();
        for sheet in petrified["observations"][52]["state"]["npc_sheets"]
            .as_array_mut()
            .unwrap()
        {
            sheet["sheet"] = json!("petrified");
        }
        assert!(zema::verify(&native, &root).is_err(), "count={count}");
        assert!(zema::verify(&petrified, &root).is_err(), "count={count}");
    }

    for index in [1_u64, 7] {
        let mut bad_map = original.clone();
        bad_map.pointer_mut(pointer).unwrap()[0]["npc_index"] = json!(index);
        std::fs::write(&map_path, serde_json::to_string(&bad_map).unwrap()).unwrap();
        assert!(zema::verify(&native, &root).is_err(), "index={index}");
    }

    std::fs::write(&map_path, serde_json::to_string(&original).unwrap()).unwrap();

    let mut dup_active = native.clone();
    dup_active["observations"][52]["state"]["active_npcs"][0] = json!(1);
    assert!(zema::verify(&dup_active, &root).is_err());

    let mut dup_sheet = native.clone();
    dup_sheet["observations"][52]["state"]["npc_sheets"][0]["index"] = json!(1);
    assert!(zema::verify(&dup_sheet, &root).is_err());

    let mut extra = native.clone();
    extra["observations"][52]["state"]["npc_sheets"]
        .as_array_mut()
        .unwrap()
        .push(json!({"index": 7, "sheet": "extra"}));
    assert!(zema::verify(&extra, &root).is_err());

    let mut wrong = native.clone();
    wrong["observations"][52]["state"]["npc_sheets"][0]["index"] = json!(7);
    assert!(zema::verify(&wrong, &root).is_err());
}

#[test]
fn verifying_a_missing_godot_replay_does_not_create_it() {
    let root = psiv_testkit::scratch_dir("missing-replay");
    let missing = root.join("missing").join("replay");
    let output = run_cli(&[
        "zema",
        missing.to_str().unwrap(),
        "--pack",
        root.to_str().unwrap(),
    ]);
    assert_eq!(output.status.code(), Some(1));
    assert!(!root.join("missing").exists());
}

#[test]
fn capture_dimensions_corruption_and_cli_verdict_file_semantics() {
    let root = psiv_testkit::scratch_dir("zema-cli");
    let native = write_zema_fixture(&root);

    // Passing CLI invocation writes zema-presentation.json without `captures`.
    let pass = run_cli(&[
        "zema",
        root.to_str().unwrap(),
        "--pack",
        root.to_str().unwrap(),
    ]);
    assert_eq!(pass.status.code(), Some(0));
    let output_path = root.join(OUTPUT_FILE);
    assert!(
        String::from_utf8_lossy(&pass.stdout).contains(&format!(
            "Zema pages, entrance and resident palette: PASS ({})",
            output_path.display()
        )),
        "{}",
        String::from_utf8_lossy(&pass.stdout)
    );
    let report: Value = serde_json::from_slice(&std::fs::read(&output_path).unwrap()).unwrap();
    assert_eq!(report["pass"], true);
    assert_eq!(report["pages"], 50);
    assert_eq!(report["resident_sheets"], 7);
    assert!(report.get("captures").is_none());

    // `--pack=<DIR>` before positional `<DIRECTORY>` also works.
    let pack_flag = format!("--pack={}", root.display());
    let reordered = run_cli(&["zema", &pack_flag, root.to_str().unwrap()]);
    assert_eq!(reordered.status.code(), Some(0));

    // Wrong capture dimensions fail both API and CLI, and CLI writes fail JSON.
    let small = solid_rgb_png(640, 400, [238, 0, 0]);
    std::fs::write(root.join("zema-restored.png"), small).unwrap();
    let error = zema::verify(&native, &root).unwrap_err();
    assert!(
        error.contains("zema-restored: expected a 1280x800 rendered capture"),
        "{error}"
    );
    let fail = run_cli(&[
        "zema",
        root.to_str().unwrap(),
        "--pack",
        root.to_str().unwrap(),
    ]);
    assert_eq!(fail.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&fail.stdout)
            .contains("Zema pages, entrance and resident palette: FAIL"),
        "{}",
        String::from_utf8_lossy(&fail.stdout)
    );
    let fail_report: Value = serde_json::from_slice(&std::fs::read(&output_path).unwrap()).unwrap();
    assert_eq!(fail_report["pass"], false);
    assert!(
        fail_report["error"]
            .as_str()
            .unwrap()
            .contains("expected a 1280x800 rendered capture")
    );

    // Corrupt PNG bytes fail decoding.
    std::fs::write(root.join("zema-restored.png"), b"not a png").unwrap();
    assert!(zema::verify(&native, &root).is_err());

    // Missing PNG file fails.
    std::fs::remove_file(root.join("zema-restored.png")).unwrap();
    assert!(zema::verify(&native, &root).is_err());
}
