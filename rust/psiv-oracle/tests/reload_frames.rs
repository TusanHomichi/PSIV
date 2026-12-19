//! Ported from the retired Python reload fixture test suite.
//!
//! Includes:
//! - Provisioning tests (once on main thread, failure propagation, worker errors, output-only modes)
//! - Method tests (mode 8 counting, negative controls, retained replayable attempt evidence)
//! - PC trace probe tests (Linux + gcc, compiling the real `oracle/host/pc_trace.c` and patch)
//! - Live oracle anchor re-measurement (skips cleanly when ROM / core / pack are absent)

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use psiv_oracle::host_binary::{DEFAULT_CORE_REL, DEFAULT_ROM_NAME, HostConfig, ensure};
use psiv_oracle::reload_frames::{
    BEGIN_GENERATED_ROWS, CommandOutput, CommandRunner, HashCache, HostProvider, ReloadCli,
    ReloadConfig, ResolvedHost, RunOneError, RunOneParams, parse_args, raw_music, reload_rows,
    reload_tape, run_one, run_with,
};
use psiv_testkit::{TempDir, scratch_dir};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const FIXTURE_ANCHORS: [(u16, u16, u16); 3] = [(0x18D, 52, 53), (0xBF, 42, 43), (0x14, 54, 55)];

fn repo_root() -> PathBuf {
    fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")).expect("workspace root")
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn setup_fake_repo(prefix: &str) -> (TempDir, PathBuf, PathBuf, PathBuf) {
    let temp = scratch_dir(prefix);
    let root = temp.path().to_path_buf();
    fs::create_dir_all(root.join("oracle")).unwrap();
    fs::write(root.join("oracle").join("ram_map.tsv"), "ram_map\n").unwrap();
    for name in ["rom", "core", "source.tape"] {
        fs::write(root.join(name), format!("{name}\n")).unwrap();
    }
    let pack = root.join("runtime-pack");
    fs::create_dir_all(&pack).unwrap();
    fs::write(
        pack.join("manifest.json"),
        serde_json::to_string(&json!({"maps": [{"id": 0x14, "json": "map20.json"}]})).unwrap()
            + "\n",
    )
    .unwrap();
    fs::write(
        pack.join("map20.json"),
        serde_json::to_string(&json!({"music": {"id": 1}, "collision": {"grid": [[1]]}})).unwrap()
            + "\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("unused")).unwrap();
    let host = root.join("prepared-host");
    fs::write(&host, "host\n").unwrap();
    let out = root.join("out");
    (temp, root, host, out)
}

struct RecordingHostProvider {
    main_thread_id: thread::ThreadId,
    calls: Arc<Mutex<Vec<bool>>>,
    result: Result<ResolvedHost, String>,
}

impl HostProvider for RecordingHostProvider {
    fn ensure(&self, _repo_root: &Path) -> Result<ResolvedHost, String> {
        self.calls
            .lock()
            .unwrap()
            .push(thread::current().id() == self.main_thread_id);
        self.result.clone()
    }
}

struct RecordingRunner {
    main_thread_id: thread::ThreadId,
    calls: Mutex<Vec<(PathBuf, Vec<String>, bool)>>,
    mode: RunnerMode,
}

enum RunnerMode {
    SuccessCsv,
    ExitCode(i32, Vec<u8>),
    NoLog,
    Panic(String),
}

impl CommandRunner for RecordingRunner {
    fn run(&self, program: &Path, args: &[String], _cwd: &Path) -> Result<CommandOutput, String> {
        let on_main = thread::current().id() == self.main_thread_id;
        self.calls
            .lock()
            .unwrap()
            .push((program.to_path_buf(), args.to_vec(), on_main));
        match &self.mode {
            RunnerMode::SuccessCsv => {
                let idx = args.iter().position(|a| a == "--out").expect("--out flag");
                let log = Path::new(&args[idx + 1]);
                fs::write(
                    log,
                    "frame,game_mode\n7000,0008\n7001,000C\n7200,0008\n7201,0008\n7202,000C\n",
                )
                .unwrap();
                Ok(CommandOutput {
                    status_code: 0,
                    stdout: b"host output".to_vec(),
                })
            }
            RunnerMode::ExitCode(code, stdout) => Ok(CommandOutput {
                status_code: *code,
                stdout: stdout.clone(),
            }),
            RunnerMode::NoLog => Ok(CommandOutput {
                status_code: 0,
                stdout: b"no log produced".to_vec(),
            }),
            RunnerMode::Panic(msg) => panic!("{msg}"),
        }
    }
}

fn base_cli(root: &Path, out: &Path, extra: &[&str]) -> ReloadCli {
    let mut args = vec![
        "--repo-root".to_owned(),
        root.to_string_lossy().into_owned(),
        "--core".to_owned(),
        "core".to_owned(),
        "--rom".to_owned(),
        "rom".to_owned(),
        "--tape".to_owned(),
        "source.tape".to_owned(),
        "--out".to_owned(),
        out.to_string_lossy().into_owned(),
    ];
    args.extend(extra.iter().map(|s| (*s).to_owned()));
    parse_args(&args).unwrap()
}

// --- ProvisioningCase ---

#[test]
fn main_provisions_once_on_main_thread_and_shares_absolute_host() {
    let (_temp, root, host, out) = setup_fake_repo("psiv_reload_prov_ok");
    let main_id = thread::current().id();
    let ensure_calls = Arc::new(Mutex::new(Vec::new()));
    let provider = RecordingHostProvider {
        main_thread_id: main_id,
        calls: Arc::clone(&ensure_calls),
        result: Ok(ResolvedHost {
            path: root.join("unused").join("..").join("prepared-host"),
            build_id: "a".repeat(64),
        }),
    };
    let runner = RecordingRunner {
        main_thread_id: main_id,
        calls: Mutex::new(Vec::new()),
        mode: RunnerMode::SuccessCsv,
    };
    let cli = base_cli(&root, &out, &["--maps", "0x14"]);
    let mut stdout = Vec::new();
    let status = run_with(&cli, &provider, &runner, &mut stdout).unwrap();

    assert_eq!(status, 0);
    assert_eq!(*ensure_calls.lock().unwrap(), vec![true]);
    let runs = runner.calls.lock().unwrap();
    assert_eq!(runs.len(), 2);
    assert!(runs.iter().all(|(_, _, on_main)| !on_main));
    let expected = fs::canonicalize(&host).unwrap();
    for (prog, _, _) in runs.iter() {
        assert_eq!(prog, &expected);
        assert!(prog.is_absolute());
    }
    let receipt: Value =
        serde_json::from_str(&fs::read_to_string(out.join("table.json")).unwrap()).unwrap();
    assert_eq!(receipt["host_build_id"], "a".repeat(64));
    assert_eq!(receipt["failures"], json!([]));
    assert_eq!(
        receipt["maps"],
        json!([{"map": 0x14, "music": 1, "rows": 2, "rows_music_written": 2}])
    );
}

#[test]
fn main_provisioning_failure_propagates_before_workers() {
    let (_temp, root, _host, out) = setup_fake_repo("psiv_reload_prov_fail");
    let main_id = thread::current().id();
    let ensure_calls = Arc::new(Mutex::new(Vec::new()));
    let provider = RecordingHostProvider {
        main_thread_id: main_id,
        calls: Arc::clone(&ensure_calls),
        result: Err("psiv-gate helpers failed".to_owned()),
    };
    let runner = RecordingRunner {
        main_thread_id: main_id,
        calls: Mutex::new(Vec::new()),
        mode: RunnerMode::Panic("worker subprocess started".to_owned()),
    };
    let cli = base_cli(&root, &out, &["--maps", "0x14"]);
    let mut stdout = Vec::new();
    let err = run_with(&cli, &provider, &runner, &mut stdout).unwrap_err();
    assert!(err.contains("psiv-gate helpers failed"));
    assert_eq!(*ensure_calls.lock().unwrap(), vec![true]);
    assert!(!out.exists());
}

#[test]
fn main_records_worker_failure_without_reprovisioning() {
    let (_temp, root, host, out) = setup_fake_repo("psiv_reload_worker_fail");
    let main_id = thread::current().id();
    let ensure_calls = Arc::new(Mutex::new(Vec::new()));
    let provider = RecordingHostProvider {
        main_thread_id: main_id,
        calls: Arc::clone(&ensure_calls),
        result: Ok(ResolvedHost {
            path: host,
            build_id: "b".repeat(64),
        }),
    };
    let runner = RecordingRunner {
        main_thread_id: main_id,
        calls: Mutex::new(Vec::new()),
        mode: RunnerMode::ExitCode(7, b"host failed".to_vec()),
    };
    let cli = base_cli(&root, &out, &["--maps", "0x14"]);
    let mut stdout = Vec::new();
    let status = run_with(&cli, &provider, &runner, &mut stdout).unwrap();

    assert_eq!(status, 1);
    assert_eq!(*ensure_calls.lock().unwrap(), vec![true]);
    let receipt: Value =
        serde_json::from_str(&fs::read_to_string(out.join("table.json")).unwrap()).unwrap();
    assert_eq!(receipt["host_build_id"], "b".repeat(64));
    assert_eq!(receipt["failures"].as_array().unwrap().len(), 1);
    assert_eq!(receipt["failures"][0]["map"], 0x14);
    assert!(
        receipt["failures"][0]["error"]
            .as_str()
            .unwrap()
            .contains("oracle exited 7")
    );
}

#[test]
fn output_only_modes_do_not_provision() {
    let (_temp, root, _host, out) = setup_fake_repo("psiv_reload_output_only");
    let table = json!({"maps": [{"map": 0x14, "rows": 54, "rows_music_written": 55}]});
    let result = root.join("result.json");
    fs::write(&result, serde_json::to_string(&table).unwrap() + "\n").unwrap();
    fs::create_dir_all(&out).unwrap();
    fs::write(
        out.join("table.json"),
        serde_json::to_string(&table).unwrap() + "\n",
    )
    .unwrap();
    let target = root.join("field_reload.rs");
    fs::write(
        &target,
        format!(
            "{BEGIN_GENERATED_ROWS}\n// END GENERATED\n// BEGIN GENERATED PROXY\n// END GENERATED PROXY\n"
        ),
    )
    .unwrap();

    let ensure_called = Arc::new(AtomicBool::new(false));
    struct NoProvision(Arc<AtomicBool>);
    impl HostProvider for NoProvision {
        fn ensure(&self, _repo_root: &Path) -> Result<ResolvedHost, String> {
            self.0.store(true, Ordering::SeqCst);
            panic!("output mode provisioned the host");
        }
    }
    let provider = NoProvision(Arc::clone(&ensure_called));
    let runner = RecordingRunner {
        main_thread_id: thread::current().id(),
        calls: Mutex::new(Vec::new()),
        mode: RunnerMode::Panic("output mode ran host".to_owned()),
    };

    let emit_cli = parse_args(&[
        "--emit-rust".to_owned(),
        result.to_string_lossy().into_owned(),
    ])
    .unwrap();
    let mut stdout = Vec::new();
    assert_eq!(
        run_with(&emit_cli, &provider, &runner, &mut stdout).unwrap(),
        0
    );
    assert!(
        String::from_utf8(stdout)
            .unwrap()
            .contains("(0x014, 54, 55),")
    );

    let write_cli = parse_args(&[
        "--out".to_owned(),
        out.to_string_lossy().into_owned(),
        "--write-table".to_owned(),
        target.to_string_lossy().into_owned(),
    ])
    .unwrap();
    let mut stdout = Vec::new();
    assert_eq!(
        run_with(&write_cli, &provider, &runner, &mut stdout).unwrap(),
        0
    );
    assert!(
        fs::read_to_string(&target)
            .unwrap()
            .contains("(0x014, 54, 55),")
    );
    assert!(!ensure_called.load(Ordering::SeqCst));
}

// --- MethodCase ---

fn mode_log(modes: &[u16]) -> Vec<(u64, u16)> {
    modes
        .iter()
        .enumerate()
        .map(|(i, &mode)| (7200 + i as u64, mode))
        .collect()
}

#[test]
fn the_reload_is_the_run_of_mode_8_rows_from_the_cutscene_frame() {
    let rows = mode_log(&[8, 8, 8, 12, 12]);
    assert_eq!(reload_rows(&rows, 7200).unwrap(), 3);
    // A run that began before the cutscene frame is not counted.
    let mut early = vec![(7100, 8)];
    early.extend(rows);
    assert_eq!(reload_rows(&early, 7200).unwrap(), 3);
}

#[test]
fn negative_control_a_run_that_never_reloads_or_never_returns_is_rejected() {
    assert!(reload_rows(&mode_log(&[12, 12, 12]), 7200).is_err());
    assert!(reload_rows(&mode_log(&[8, 8, 8]), 7200).is_err());
}

#[test]
fn attempts_retain_distinct_replayable_evidence_even_when_they_fail() {
    let temp = scratch_dir("psiv_reload_evidence");
    let root = temp.path().to_path_buf();
    fs::create_dir_all(root.join("oracle")).unwrap();
    fs::write(root.join("oracle").join("ram_map.tsv"), "ram map").unwrap();
    for name in ["rom", "core", "manifest.json", "host", "source.tape"] {
        fs::write(root.join(name), name).unwrap();
    }
    let out = root.join("results");
    fs::create_dir_all(&out).unwrap();
    let host = root.join("host");
    let tape = root.join("source.tape");
    let config = ReloadConfig {
        repo_root: root.clone(),
        pack_dir: root.clone(),
        core_rel: PathBuf::from("core"),
        rom_rel: PathBuf::from("rom"),
        ram_map_rel: PathBuf::from("oracle/ram_map.tsv"),
        source_tape_rel: PathBuf::from("source.tape"),
    };
    let cache = HashCache::new();
    let ok_runner = RecordingRunner {
        main_thread_id: thread::current().id(),
        calls: Mutex::new(Vec::new()),
        mode: RunnerMode::SuccessCsv,
    };

    for at in [None, Some((1, 2)), Some((3, 4)), None] {
        let rows = run_one(
            &config,
            &RunOneParams {
                map_id: 0x14,
                saved: 1,
                tape: &tape,
                out: &out,
                bits: 0,
                at,
                first_load: false,
                host: &host,
            },
            &ok_runner,
            &cache,
        )
        .unwrap();
        assert_eq!(rows, 2);
    }
    let first = run_one(
        &config,
        &RunOneParams {
            map_id: 0x14,
            saved: 1,
            tape: &tape,
            out: &out,
            bits: 0,
            at: None,
            first_load: true,
            host: &host,
        },
        &ok_runner,
        &cache,
    )
    .unwrap();
    assert_eq!(first, 1);

    let fail_runner = RecordingRunner {
        main_thread_id: thread::current().id(),
        calls: Mutex::new(Vec::new()),
        mode: RunnerMode::ExitCode(7, b"failed host".to_vec()),
    };
    let err = run_one(
        &config,
        &RunOneParams {
            map_id: 0x14,
            saved: 1,
            tape: &tape,
            out: &out,
            bits: 0,
            at: None,
            first_load: false,
            host: &host,
        },
        &fail_runner,
        &cache,
    )
    .unwrap_err();
    assert!(matches!(err, RunOneError::HostFailed(msg) if msg.contains("oracle exited 7")));

    let nolog_runner = RecordingRunner {
        main_thread_id: thread::current().id(),
        calls: Mutex::new(Vec::new()),
        mode: RunnerMode::NoLog,
    };
    let err = run_one(
        &config,
        &RunOneParams {
            map_id: 0x14,
            saved: 1,
            tape: &tape,
            out: &out,
            bits: 0,
            at: None,
            first_load: false,
            host: &host,
        },
        &nolog_runner,
        &cache,
    )
    .unwrap_err();
    assert!(matches!(err, RunOneError::Io(_)));

    let attempts: Vec<PathBuf> = fs::read_dir(&out)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(attempts.len(), 7);
    let expected_tape_hash = sha256_hex(b"source.tape");
    let mut statuses = Vec::new();
    for attempt in attempts {
        let receipt: Value =
            serde_json::from_str(&fs::read_to_string(attempt.join("receipt.json")).unwrap())
                .unwrap();
        statuses.push(receipt["exit_status"].as_i64().unwrap());
        assert_eq!(
            fs::read(attempt.join("input.tape")).unwrap(),
            b"source.tape"
        );
        assert_eq!(receipt["input_sha256"]["tape"], expected_tape_hash);
        let cmd = receipt["command"].as_array().unwrap();
        let tape_idx = cmd.iter().position(|v| v == "--tape").unwrap();
        assert_eq!(
            Path::new(cmd[tape_idx + 1].as_str().unwrap()),
            fs::canonicalize(attempt.join("input.tape")).unwrap()
        );
        assert!(attempt.join("stdout.log").is_file());
        if fs::read(attempt.join("stdout.log")).unwrap() == b"host output" {
            assert!(attempt.join("frames.csv").is_file());
        }
    }
    statuses.sort_unstable();
    assert_eq!(statuses, vec![0, 0, 0, 0, 0, 0, 7]);
}

// --- PcTraceCase ---

fn has_gcc() -> bool {
    cfg!(target_os = "linux")
        && Command::new("gcc")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
}

fn compile_pc_trace_probe(dir: &Path) -> PathBuf {
    let root = repo_root();
    let binary = dir.join("probe");
    let output = Command::new("gcc")
        .args([
            "-Wall",
            "-Wextra",
            "-Werror",
            "-rdynamic",
            "-I",
            root.join("oracle/host").to_str().unwrap(),
            root.join("tests/fixtures/pc_trace_probe.c")
                .to_str()
                .unwrap(),
            root.join("oracle/host/pc_trace.c").to_str().unwrap(),
            "-ldl",
            "-o",
            binary.to_str().unwrap(),
        ])
        .output()
        .expect("run gcc");
    assert!(
        output.status.success(),
        "gcc failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    binary
}

fn run_probe(
    binary: &Path,
    dir: &Path,
    mode: &str,
    watch: &str,
    start: &str,
    path: Option<&str>,
) -> std::process::Output {
    let default_path = dir.join(format!("{mode}.csv"));
    let target = path.unwrap_or_else(|| default_path.to_str().unwrap());
    Command::new(binary)
        .args([mode, target, watch, start])
        .output()
        .expect("run pc_trace_probe")
}

#[test]
fn pc_trace_records_instruction_cycles_only_from_requested_frame() {
    if !has_gcc() {
        eprintln!("skipping pc_trace test: Linux oracle hook probes need gcc");
        return;
    }
    let temp = scratch_dir("psiv_pc_trace_capture");
    let binary = compile_pc_trace_probe(temp.path());
    let result = run_probe(&binary, temp.path(), "capture", "051790", "3", None);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let lines: Vec<String> = fs::read_to_string(temp.path().join("capture.csv"))
        .unwrap()
        .lines()
        .filter(|line| !line.starts_with('#'))
        .map(str::to_owned)
        .collect();
    assert_eq!(
        lines,
        vec!["frame,pc,cycles", "3,051790,100", "3,051790,200"]
    );
}

#[test]
fn pc_trace_incomplete_captures_fail_instead_of_looking_exact() {
    if !has_gcc() {
        eprintln!("skipping pc_trace test: Linux oracle hook probes need gcc");
        return;
    }
    let temp = scratch_dir("psiv_pc_trace_incomplete");
    let binary = compile_pc_trace_probe(temp.path());
    for mode in ["drop", "badget", "missing"] {
        let result = run_probe(&binary, temp.path(), mode, "051790", "3", None);
        assert!(!result.status.success(), "mode {mode} should fail");
        assert!(!String::from_utf8_lossy(&result.stderr).trim().is_empty());
    }
    if Path::new("/dev/full").exists() {
        let result = run_probe(
            &binary,
            temp.path(),
            "capture",
            "051790",
            "3",
            Some("/dev/full"),
        );
        assert!(!result.status.success(), "buffered output errors must fail");
    }
}

#[test]
fn pc_trace_invalid_configuration_is_rejected() {
    if !has_gcc() {
        eprintln!("skipping pc_trace test: Linux oracle hook probes need gcc");
        return;
    }
    let temp = scratch_dir("psiv_pc_trace_config");
    let binary = compile_pc_trace_probe(temp.path());
    for (watch, start, path) in [
        ("-", "3", None),
        ("051791", "3", None),
        ("1000000", "3", None),
        ("junk", "3", None),
        ("051790", "0", None),
        ("051790", "-1", None),
        ("051790", "3", Some("-")),
    ] {
        let result = run_probe(&binary, temp.path(), "config", watch, start, path);
        assert!(
            !result.status.success(),
            "({watch}, {start}, {path:?}) should fail"
        );
    }
    let result = run_probe(&binary, temp.path(), "short", "051790", "3", None);
    assert!(!result.status.success(), "short should fail");
}

#[test]
fn pc_trace_core_buffer_reports_loss_without_mutating_cpu_state() {
    if !has_gcc() {
        eprintln!("skipping pc_trace test: Linux oracle hook probes need gcc");
        return;
    }
    let temp = scratch_dir("psiv_pc_trace_core");
    let root = repo_root();
    let patch_text =
        fs::read_to_string(root.join("oracle/patches/0002-pc-cycle-trace.patch")).unwrap();
    let added_lines: Vec<&str> = patch_text
        .lines()
        .filter(|line| line.starts_with('+') && !line.starts_with("+++"))
        .map(|line| &line[1..])
        .collect();
    let split_idx = added_lines
        .iter()
        .position(|line| line.trim_start().starts_with("if (psiv_pc_trace_on)"))
        .expect("observer section before if (psiv_pc_trace_on)");
    let observer = added_lines[..split_idx].join("\n");
    fs::write(temp.path().join("core_observer.h"), observer).unwrap();
    let binary = temp.path().join("core-probe");
    let output = Command::new("gcc")
        .args([
            "-Wall",
            "-Wextra",
            "-Werror",
            "-I",
            temp.path().to_str().unwrap(),
            root.join("tests/fixtures/pc_trace_core_probe.c")
                .to_str()
                .unwrap(),
            "-o",
            binary.to_str().unwrap(),
        ])
        .output()
        .expect("compile core probe");
    assert!(
        output.status.success(),
        "gcc failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let run = Command::new(&binary).output().expect("run core probe");
    assert!(
        run.status.success(),
        "core probe failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );
}

// --- OracleCase ---

fn table_rows() -> std::collections::HashMap<u16, (u16, u16)> {
    let text = fs::read_to_string(
        repo_root()
            .join("rust")
            .join("psiv-core")
            .join("src")
            .join("scenes")
            .join("field_reload.rs"),
    )
    .unwrap();
    let start = text.find("static ROWS").unwrap();
    let body = &text[start..];
    let end = body.find("];").unwrap();
    let mut map = std::collections::HashMap::new();
    for line in body[..end].lines() {
        let trimmed = line.trim();
        let Some(inner) = trimmed.strip_prefix('(').and_then(|s| s.strip_suffix("),")) else {
            continue;
        };
        let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
        if parts.len() == 3
            && let Some(hex) = parts[0].strip_prefix("0x")
            && let (Ok(id), Ok(plain), Ok(music)) = (
                u16::from_str_radix(hex, 16),
                parts[1].parse::<u16>(),
                parts[2].parse::<u16>(),
            )
        {
            map.insert(id, (plain, music));
        }
    }
    map
}

#[test]
fn the_forced_fixture_counts_and_flag_effects() {
    let root = repo_root();
    let rom = root.join(DEFAULT_ROM_NAME);
    let core = Path::new(DEFAULT_CORE_REL)
        .components()
        .fold(root.clone(), |p, c| p.join(c));
    let pack = root.join("runtime-pack").join("manifest.json");
    let mut missing = Vec::new();
    for (name, path) in [
        (DEFAULT_ROM_NAME, &rom),
        ("genesis_plus_gx_libretro.so", &core),
        ("manifest.json", &pack),
    ] {
        if !path.exists() {
            missing.push(name);
        }
    }
    if !missing.is_empty() {
        eprintln!(
            "skipping live reload anchor test: local inputs absent: {}",
            missing.join(", ")
        );
        return;
    }

    let rows = table_rows();
    let temp = scratch_dir("psiv_reload_live");
    let out = fs::canonicalize(temp.path()).unwrap_or_else(|_| temp.path().to_path_buf());
    let config = ReloadConfig::for_repo(&root);
    let tape = reload_tape(&config, &out).unwrap();
    let host = ensure(&HostConfig::for_repo(&root))
        .expect("ensure oracle host")
        .path()
        .to_path_buf();
    let host = fs::canonicalize(host).unwrap();

    let mut music = std::collections::HashMap::new();
    for &(map_id, _, _) in &FIXTURE_ANCHORS {
        music.insert(map_id, raw_music(&config.pack_dir, map_id).unwrap());
    }

    let cache = HashCache::new();
    let runner = psiv_oracle::reload_frames::ProcessRunner;

    let mut jobs: Vec<(u16, u8, u8)> = Vec::new();
    for &(map_id, _, _) in &FIXTURE_ANCHORS {
        let m = music[&map_id];
        jobs.push((map_id, m, 0));
        jobs.push((map_id, m.wrapping_add(1), 0));
    }
    let flagged = 0x14u16;
    let flagged_music = music[&flagged];
    jobs.push((flagged, flagged_music, 0x80));
    jobs.push((flagged, flagged_music.wrapping_add(1), 0x01));

    let next = AtomicUsize::new(0);
    let results: Vec<Mutex<Option<u16>>> = (0..jobs.len()).map(|_| Mutex::new(None)).collect();
    let workers = 4usize.min(jobs.len());
    thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let idx = next.fetch_add(1, Ordering::Relaxed);
                    if idx >= jobs.len() {
                        break;
                    }
                    let (map_id, saved, bits) = jobs[idx];
                    let count = run_one(
                        &config,
                        &RunOneParams {
                            map_id,
                            saved,
                            tape: &tape,
                            out: &out,
                            bits,
                            at: None,
                            first_load: false,
                            host: &host,
                        },
                        &runner,
                        &cache,
                    )
                    .unwrap_or_else(|e| {
                        panic!("map {map_id:#x} saved={saved} bits={bits:#x}: {e}")
                    });
                    *results[idx].lock().unwrap() = Some(count);
                }
            });
        }
    });

    let got: Vec<u16> = results
        .into_iter()
        .map(|slot| slot.into_inner().unwrap().unwrap())
        .collect();
    for (i, &(map_id, expected_same, expected_other)) in FIXTURE_ANCHORS.iter().enumerate() {
        assert_eq!(
            (got[i * 2], got[i * 2 + 1]),
            (expected_same, expected_other),
            "{map_id:#x} forced fixture (not organic)"
        );
    }
    assert_eq!(got[6], rows[&flagged].0 - 16);
    assert_eq!(got[7], rows[&flagged].0);
}
