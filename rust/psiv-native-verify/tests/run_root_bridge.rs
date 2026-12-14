//! Cross-boundary JSON bridge and CLI protocol tests for `run-root-*`
//! operations exposed by `psiv-native-verify`.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use psiv_native_verify::run_root::{
    BuildProfile, RUN_ROOT_PACK, RUN_ROOT_RECORD, RunRootRecord, library_path,
};
use psiv_native_verify::{exchange, sha256};
use serde_json::{Value, json};

struct BridgeCheckout {
    _scratch: psiv_testkit::TempDir,
    dir: PathBuf,
    source: PathBuf,
    library: PathBuf,
    pack_v1: PathBuf,
}

impl BridgeCheckout {
    fn new(label: &str) -> Self {
        let scratch = psiv_testkit::scratch_dir(label);
        let dir = scratch.path().to_path_buf();
        let home = dir.join("home");
        fs::create_dir_all(&home).expect("create test home");
        fs::write(home.join("gitconfig"), "").expect("create empty gitconfig");

        let source = dir.join("checkout");
        fs::create_dir_all(source.join("godot")).expect("create checkout/godot");

        let mut git = Command::new("git");
        for name in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_OBJECT_DIRECTORY",
            "GIT_COMMON_DIR",
        ] {
            git.env_remove(name);
        }
        let init = git
            .current_dir(&source)
            .args(["init", "-q"])
            .env("HOME", &home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", home.join("gitconfig"))
            .env("GIT_CEILING_DIRECTORIES", &dir)
            .output()
            .expect("run git init");
        assert!(init.status.success(), "git init failed");

        write_file(&source.join("godot/project.godot"), b"[application]\n");
        write_file(&source.join("godot/psiv.gdextension"), b"[configuration]\n");
        let library = library_path(&source, BuildProfile::Debug);
        write_file(&library, b"bridge library v1");
        let pack_v1 = dir.join("packs/v1");
        write_file(&pack_v1.join("manifest.json"), b"v1");
        let pack_link = source.join(RUN_ROOT_PACK);
        #[cfg(unix)]
        std::os::unix::fs::symlink(&pack_v1, &pack_link).expect("symlink default pack");
        #[cfg(windows)]
        if let Err(error) = std::os::windows::fs::symlink_dir(&pack_v1, &pack_link) {
            if error.kind() == std::io::ErrorKind::PermissionDenied
                || error.raw_os_error() == Some(1314)
            {
                write_file(&pack_link.join("manifest.json"), b"v1");
            } else {
                panic!("symlink default pack: {error}");
            }
        }

        Self {
            _scratch: scratch,
            dir,
            source,
            library,
            pack_v1,
        }
    }
}

fn write_file(path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(path, bytes).expect("write test file");
}

fn run_cli(request: &Value) -> (Option<i32>, Value) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_psiv-native-verify"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn psiv-native-verify");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(request.to_string().as_bytes())
        .expect("write stdin");
    let output = child.wait_with_output().expect("wait psiv-native-verify");
    let payload: Value = serde_json::from_slice(&output.stdout).expect("parse json stdout");
    (output.status.code(), payload)
}

#[test]
fn exchange_roundtrips_prepare_snapshot_create_and_remove() {
    let checkout = BridgeCheckout::new("rr-bridge-roundtrip");

    let project = checkout.dir.join("standalone-godot");
    write_file(&project.join("project.godot"), b"[application]\n");
    assert_eq!(
        exchange(&json!({"operation": "run-root-prepared", "project": project})).unwrap(),
        json!({"prepared": false})
    );
    assert_eq!(
        exchange(&json!({"operation": "run-root-prepare", "project": project})).unwrap(),
        json!({"wrote": true})
    );
    assert_eq!(
        exchange(&json!({"operation": "run-root-prepared", "project": project})).unwrap(),
        json!({"prepared": true})
    );
    assert_eq!(
        exchange(&json!({"operation": "run-root-prepare", "project": project})).unwrap(),
        json!({"wrote": false})
    );

    let snap_file = checkout.dir.join("lib-copy.so");
    let file_answer = exchange(&json!({
        "operation": "run-root-snapshot-file",
        "source": checkout.library,
        "target": snap_file,
    }))
    .unwrap();
    assert!(matches!(
        file_answer["method"].as_str(),
        Some("reflink" | "copy")
    ));
    assert_eq!(fs::read(&snap_file).unwrap(), b"bridge library v1");

    let snap_tree = checkout.dir.join("pack-copy");
    let tree_answer = exchange(&json!({
        "operation": "run-root-snapshot-tree",
        "source": checkout.pack_v1,
        "target": snap_tree,
    }))
    .unwrap();
    assert!(matches!(
        tree_answer["method"].as_str(),
        Some("hardlink" | "copy")
    ));
    assert_eq!(fs::read(snap_tree.join("manifest.json")).unwrap(), b"v1");

    let run_root = checkout.dir.join("run");
    let record = exchange(&json!({
        "operation": "run-root-create",
        "root": run_root,
        "source": checkout.source,
        "profile": "release",
        "projects": 2,
        "library": checkout.library,
        "pack": checkout.pack_v1,
    }))
    .unwrap();
    let decoded = RunRootRecord::from_json(&record).expect("typed record roundtrip");
    assert_eq!(decoded.projects.len(), 2);
    assert_eq!(decoded.profile, BuildProfile::Release);
    assert_eq!(decoded.library_sha256, sha256(b"bridge library v1"));
    assert_eq!(decoded.pack_sha256.as_deref(), Some(sha256(b"v1").as_str()));

    assert_eq!(
        exchange(&json!({
            "operation": "run-root-remove",
            "root": run_root,
            "keep_record": true,
        }))
        .unwrap(),
        json!({"removed": true})
    );
    let kept: Vec<String> = fs::read_dir(&run_root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(kept, [RUN_ROOT_RECORD]);

    assert_eq!(
        exchange(&json!({
            "operation": "run-root-remove",
            "root": run_root,
            "keep_record": false,
        }))
        .unwrap(),
        json!({"removed": true})
    );
    assert!(!run_root.exists());
}

#[test]
fn exchange_rejects_malformed_requests_unknown_fields_and_untrusted_removal() {
    let checkout = BridgeCheckout::new("rr-bridge-errors");

    for bad in [
        json!({"operation": "run-root-bogus"}),
        json!({"operation": "run-root-prepared"}),
        json!({"operation": "run-root-prepared", "project": checkout.source, "extra": 1}),
        json!({"operation": "run-root-prepare", "project": 7}),
        json!({"operation": "run-root-snapshot-file", "source": checkout.library}),
        json!({"operation": "run-root-snapshot-tree", "source": checkout.pack_v1, "target": 9}),
        json!({
            "operation": "run-root-create",
            "root": checkout.dir.join("bad-extra"),
            "source": checkout.source,
            "extra": true,
        }),
        json!({
            "operation": "run-root-create",
            "root": checkout.dir.join("bad-bool"),
            "source": checkout.source,
            "projects": true,
        }),
        json!({
            "operation": "run-root-create",
            "root": checkout.dir.join("bad-float"),
            "source": checkout.source,
            "projects": 1.5,
        }),
        json!({
            "operation": "run-root-create",
            "root": checkout.dir.join("bad-neg"),
            "source": checkout.source,
            "projects": -1,
        }),
        json!({
            "operation": "run-root-create",
            "root": checkout.dir.join("bad-zero"),
            "source": checkout.source,
            "projects": 0,
        }),
        json!({
            "operation": "run-root-create",
            "root": checkout.dir.join("bad-profile"),
            "source": checkout.source,
            "profile": "fast",
        }),
        json!({
            "operation": "run-root-create",
            "root": checkout.dir.join("bad-lib-type"),
            "source": checkout.source,
            "library": 123,
        }),
        json!({
            "operation": "run-root-create",
            "root": checkout.dir.join("bad-pack-type"),
            "source": checkout.source,
            "pack": 123,
        }),
        json!({
            "operation": "run-root-remove",
            "root": checkout.source,
            "keep_record": "yes",
        }),
    ] {
        assert!(exchange(&bad).is_err(), "expected refusal for {bad}");
    }

    let err = exchange(&json!({
        "operation": "run-root-remove",
        "root": checkout.source,
        "keep_record": false,
    }))
    .unwrap_err();
    assert!(err.contains("is not a run root"), "{err}");
    assert!(checkout.source.join("godot/project.godot").is_file());
}

#[test]
fn cli_binary_executes_run_root_lifecycle_and_reports_errors_as_json() {
    let checkout = BridgeCheckout::new("rr-bridge-cli");
    let run_root = checkout.dir.join("cli-run");

    let (code, record) = run_cli(&json!({
        "operation": "run-root-create",
        "root": run_root,
        "source": checkout.source,
        "profile": "debug",
        "projects": 1,
        "library": Value::Null,
        "pack": Value::Null,
    }));
    assert_eq!(code, Some(0), "{record}");
    assert_eq!(record["library_sha256"], sha256(b"bridge library v1"));

    let (code, check) = run_cli(&json!({
        "operation": "run-root-prepared",
        "project": record["projects"][0],
    }));
    assert_eq!(code, Some(0), "{check}");
    assert_eq!(check, json!({"prepared": true}));

    let (code, removed) = run_cli(&json!({
        "operation": "run-root-remove",
        "root": run_root,
        "keep_record": false,
    }));
    assert_eq!(code, Some(0), "{removed}");
    assert_eq!(removed, json!({"removed": true}));
    assert!(!run_root.exists());

    let (code, refused) = run_cli(&json!({
        "operation": "run-root-remove",
        "root": checkout.source,
        "keep_record": false,
    }));
    assert_eq!(code, Some(1), "{refused}");
    assert!(
        refused["error"]
            .as_str()
            .is_some_and(|message| message.contains("is not a run root")),
        "{refused}"
    );
    assert!(checkout.source.join("godot/project.godot").is_file());
}
