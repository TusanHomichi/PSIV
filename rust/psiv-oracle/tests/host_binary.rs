//! Behavior tests for `psiv-oracle` host binary resolution, fingerprinting,
//! staging, concurrent locking, typed launch APIs, and CLI contract.
//!
//! Uses deterministic synthetic source trees and fake compiler executables so
//! every test runs fast and hermetically without ROMs or emulation cores.

use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Barrier};
use std::thread;

use psiv_oracle::host_binary::{
    BUILD_ID_DEFINE, CFLAGS, CertifyFrameDump, EndingVerifyFrameDump, HostBinaryError, HostConfig,
    LDLIBS, LOCK_NAME, NO_REBUILD_ENV, RamPatchSpec, RebuildPolicy, SOURCES, build,
    compile_command, ensure, lock_path, prepare_certify_frame_dump,
    prepare_ending_verify_frame_dump, reported_build_id, source_fingerprint,
};
use psiv_testkit::{TempDir, scratch_dir};

const BIN_EXE: &str = env!("CARGO_BIN_EXE_psiv-oracle");

struct SyntheticTree {
    _dir: TempDir,
    root: PathBuf,
    host_dir: PathBuf,
    binary: PathBuf,
}

impl SyntheticTree {
    fn new(label: &str) -> Self {
        let dir = scratch_dir(label);
        let root = dir.path().to_path_buf();
        let host_dir = root.join("oracle/host");
        let binary = root.join("oracle/bin/psiv_oracle");
        fs::create_dir_all(&host_dir).expect("create synthetic host dir");
        for source in SOURCES {
            fs::write(
                host_dir.join(source),
                format!("/* synthetic {source} */\n").as_bytes(),
            )
            .expect("write synthetic .c");
        }
        fs::write(host_dir.join("synthetic.h"), b"/* synthetic header */\n")
            .expect("write synthetic .h");
        Self {
            _dir: dir,
            root,
            host_dir,
            binary,
        }
    }

    fn config(&self, cc: &Path) -> HostConfig {
        HostConfig::for_repo(&self.root)
            .with_cc(cc)
            .with_rebuild(RebuildPolicy::Allow)
    }

    fn write_fake_host(&self, build_id: &str) {
        if let Some(parent) = self.binary.parent() {
            fs::create_dir_all(parent).expect("create bin parent");
        }
        write_executable(
            &self.binary,
            &format!(
                "#!/bin/sh\nif [ \"$1\" = \"--build-id\" ]; then\n  printf '%s\\n' '{build_id}'\n  exit 0\nfi\nprintf 'args:%s\\n' \"$*\"\n"
            ),
        );
    }

    fn install_fake_cc(
        &self,
        name: &str,
        counter_file: Option<&Path>,
        argv_log: Option<&Path>,
        behavior: FakeCcBehavior,
    ) -> PathBuf {
        let script_path = self.root.join(name);
        let counter_snippet = match counter_file {
            Some(path) => format!("printf '1\\n' >> '{}'\n", shell_single_quote(path)),
            None => String::new(),
        };
        let argv_snippet = match argv_log {
            Some(path) => format!(
                "for arg in \"$@\"; do printf '%s\\n' \"$arg\" >> '{}'; done\n",
                shell_single_quote(path)
            ),
            None => String::new(),
        };
        let body = match behavior {
            FakeCcBehavior::Normal { delay_ms } => {
                let sleep_line = if delay_ms > 0 {
                    format!("sleep 0.{delay_ms:03}\n")
                } else {
                    String::new()
                };
                format!(
                    r#"#!/bin/sh
set -eu
{counter_snippet}{argv_snippet}{sleep_line}out=""
build_id="unknown"
while [ "$#" -gt 0 ]; do
  case "$1" in
    -o)
      out="$2"
      shift 2
      ;;
    -D{BUILD_ID_DEFINE}=*)
      raw="${{1#-D{BUILD_ID_DEFINE}=}}"
      raw="${{raw#\"}}"
      build_id="${{raw%\"}}"
      shift
      ;;
    *)
      shift
      ;;
  esac
done
cat > "$out" <<EOF
#!/bin/sh
if [ "\$1" = "--build-id" ]; then
  printf '%s\n' '$build_id'
  exit 0
fi
for arg in "\$@"; do
  printf 'ARG=%s\n' "\$arg"
done
EOF
chmod +x "$out"
"#
                )
            }
            FakeCcBehavior::Fail { code, stderr } => format!(
                "#!/bin/sh\n{counter_snippet}{argv_snippet}printf '%s\\n' '{stderr}' >&2\nexit {code}\n"
            ),
            FakeCcBehavior::IgnoreBuildId => format!(
                r#"#!/bin/sh
set -eu
{counter_snippet}{argv_snippet}out=""
while [ "$#" -gt 0 ]; do
  if [ "$1" = "-o" ]; then
    out="$2"
    shift 2
  else
    shift
  fi
done
cat > "$out" <<'EOF'
#!/bin/sh
if [ "$1" = "--build-id" ]; then
  printf 'unknown\n'
  exit 0
fi
EOF
chmod +x "$out"
"#
            ),
        };
        write_executable(&script_path, &body);
        script_path
    }
}

enum FakeCcBehavior {
    Normal { delay_ms: u32 },
    Fail { code: i32, stderr: &'static str },
    IgnoreBuildId,
}

fn shell_single_quote(path: &Path) -> String {
    path.display().to_string().replace('\'', "'\\''")
}

fn write_executable(path: &Path, body: &str) {
    fs::write(path, body).expect("write script");
    let mut perms = fs::metadata(path).expect("stat script").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms).expect("chmod +x script");
}

fn count_lines(path: &Path) -> usize {
    match fs::read_to_string(path) {
        Ok(text) => text.lines().count(),
        Err(_) => 0,
    }
}

#[test]
fn fingerprint_is_invariant_to_write_order_and_mtimes() {
    let tree = SyntheticTree::new("oracle-fp-order");
    let other = tree.root.join("elsewhere");
    fs::create_dir_all(&other).expect("create elsewhere");

    let mut entries: Vec<_> = fs::read_dir(&tree.host_dir)
        .expect("read host dir")
        .map(|e| e.expect("entry").path())
        .collect();
    entries.sort();
    entries.reverse();
    for src in entries {
        let dst = other.join(src.file_name().expect("file name"));
        fs::copy(src, &dst).expect("copy source");
        // Distinct modification time via FileTimes (stable in Rust 1.75+).
        let file = fs::OpenOptions::new()
            .write(true)
            .open(&dst)
            .expect("open copied file");
        let epoch_plus = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
        file.set_modified(epoch_plus).expect("set mtime");
    }

    assert_eq!(
        source_fingerprint(&tree.host_dir).expect("fp 1"),
        source_fingerprint(&other).expect("fp 2")
    );
}

#[test]
fn any_single_source_byte_flip_moves_the_fingerprint() {
    let tree = SyntheticTree::new("oracle-fp-flip");
    let baseline = source_fingerprint(&tree.host_dir).expect("baseline");
    let sources = psiv_oracle::host_binary::host_sources(&tree.host_dir).expect("list sources");
    assert_eq!(sources.len(), SOURCES.len() + 1);

    for path in sources {
        let original = fs::read(&path).expect("read source");
        let mut flipped = original.clone();
        let mid = flipped.len() / 2;
        flipped[mid] ^= 0x01;
        fs::write(&path, flipped).expect("write flipped");
        let moved = source_fingerprint(&tree.host_dir).expect("flipped fp");
        assert_ne!(
            baseline,
            moved,
            "byte flip in {} did not change fingerprint",
            path.display()
        );
        fs::write(path, original).expect("restore");
        assert_eq!(
            baseline,
            source_fingerprint(&tree.host_dir).expect("restored fp")
        );
    }
}

#[test]
fn empty_or_absent_host_directory_is_an_error() {
    let dir = scratch_dir("oracle-fp-empty");
    let empty = dir.join("empty");
    fs::create_dir_all(&empty).expect("create empty");
    let err_empty = source_fingerprint(&empty).expect_err("empty dir must fail");
    assert!(matches!(err_empty, HostBinaryError::NoHostSources { .. }));
    assert!(err_empty.to_string().contains("holds no .c or .h file"));

    let absent = dir.join("absent");
    let err_absent = source_fingerprint(&absent).expect_err("absent dir must fail");
    assert!(matches!(err_absent, HostBinaryError::NoHostSources { .. }));
    assert!(err_absent.to_string().contains("is not a directory"));
}

#[test]
fn hand_built_host_is_replaced_with_current_build_id() {
    let tree = SyntheticTree::new("oracle-hand-built");
    tree.write_fake_host("unknown");
    assert_eq!(reported_build_id(&tree.binary).as_deref(), Some("unknown"));

    let cc = tree.install_fake_cc(
        "fake-cc.sh",
        None,
        None,
        FakeCcBehavior::Normal { delay_ms: 0 },
    );
    let ensured = ensure(&tree.config(&cc)).expect("ensure replaces hand-built");
    let want = source_fingerprint(&tree.host_dir).expect("want");
    assert_eq!(ensured.path(), tree.binary);
    assert_eq!(ensured.build_id(), &want);
    assert_eq!(
        reported_build_id(&tree.binary).as_deref(),
        Some(want.as_str())
    );
}

#[test]
fn host_from_changed_sources_is_replaced_and_current_host_is_untouched() {
    let tree = SyntheticTree::new("oracle-changed-sources");
    let counter = tree.root.join("compiles.count");
    let cc = tree.install_fake_cc(
        "fake-cc.sh",
        Some(&counter),
        None,
        FakeCcBehavior::Normal { delay_ms: 0 },
    );
    let cfg = tree.config(&cc);

    let first = ensure(&cfg).expect("initial build");
    assert_eq!(count_lines(&counter), 1);

    // Second ensure must be a fast-path no-op: no second compile, mtime untouched.
    let stamp = fs::metadata(&tree.binary)
        .expect("stat binary")
        .modified()
        .expect("mtime");
    let again = ensure(&cfg).expect("second ensure");
    assert_eq!(again.build_id(), first.build_id());
    assert_eq!(count_lines(&counter), 1);
    assert_eq!(
        stamp,
        fs::metadata(&tree.binary)
            .expect("stat binary again")
            .modified()
            .expect("mtime")
    );

    // Modify one source file -> rebuilds with a new fingerprint.
    let mut tape_src = fs::read_to_string(tree.host_dir.join("tape.c")).expect("read tape.c");
    tape_src.push_str("\n/* changed */\n");
    fs::write(tree.host_dir.join("tape.c"), tape_src).expect("update tape.c");

    let second = ensure(&cfg).expect("rebuild after change");
    assert_eq!(count_lines(&counter), 2);
    assert_ne!(first.build_id(), second.build_id());
    assert_eq!(
        second.build_id(),
        &source_fingerprint(&tree.host_dir).expect("new fp")
    );
}

#[test]
fn rebuilding_refused_names_both_fingerprints_and_builds_nothing() {
    let tree = SyntheticTree::new("oracle-refuse");
    let cc = tree.install_fake_cc(
        "fake-cc.sh",
        None,
        None,
        FakeCcBehavior::Normal { delay_ms: 0 },
    );
    let want = source_fingerprint(&tree.host_dir).expect("want");

    // Missing binary refusal.
    let missing_cfg = tree.config(&cc).with_rebuild(RebuildPolicy::Refuse);
    let err = ensure(&missing_cfg).expect_err("refuse missing");
    assert!(err.is_stale_host());
    let msg = err.to_string();
    assert!(msg.contains(want.as_str()), "missing want: {msg}");
    assert!(msg.contains(NO_REBUILD_ENV), "missing env var: {msg}");
    assert!(!tree.binary.exists(), "refusal must build nothing");

    // Stale hand-built binary refusal names both reported ("unknown") and want.
    tree.write_fake_host("unknown");
    let err2 = ensure(&missing_cfg).expect_err("refuse stale");
    assert!(err2.is_stale_host());
    let msg2 = err2.to_string();
    assert!(msg2.contains("unknown"), "missing reported id: {msg2}");
    assert!(msg2.contains(want.as_str()), "missing expected id: {msg2}");
    assert_eq!(reported_build_id(&tree.binary).as_deref(), Some("unknown"));
}

#[test]
fn compile_command_and_no_shell_interpolation_preserve_exact_argv() {
    let dir = scratch_dir("oracle-no-shell");
    let marker = dir.join("pwned");
    // Host directory containing spaces and shell metacharacters.
    let weird = dir.join(format!("dir with spaces; $(touch '{}')", marker.display()));
    let host_dir = weird.join("host");
    let binary = weird.join("bin/psiv_oracle");
    fs::create_dir_all(&host_dir).expect("create weird host dir");
    for source in SOURCES {
        fs::write(host_dir.join(source), b"/* ok */\n").expect("write source");
    }

    let fp = source_fingerprint(&host_dir).expect("fp");
    let argv_log = dir.join("argv.log");
    let cc = dir.join("fake-cc.sh");
    write_executable(
        &cc,
        &format!(
            r#"#!/bin/sh
set -eu
for arg in "$@"; do printf '%s\n' "$arg" >> '{}'; done
out=""
build_id="unknown"
while [ "$#" -gt 0 ]; do
  case "$1" in
    -o) out="$2"; shift 2 ;;
    -D{BUILD_ID_DEFINE}=*)
      raw="${{1#-D{BUILD_ID_DEFINE}=}}"
      raw="${{raw#\"}}"
      build_id="${{raw%\"}}"
      shift ;;
    *) shift ;;
  esac
done
printf '#!/bin/sh\nprintf "%%s\\n" "%s"\n' "$build_id" > "$out"
chmod +x "$out"
"#,
            shell_single_quote(&argv_log)
        ),
    );

    let cmd = compile_command(&binary, &host_dir, &fp, &cc);
    let mut expected_args: Vec<OsString> = CFLAGS.into_iter().map(OsString::from).collect();
    expected_args.push(OsString::from(format!("-D{BUILD_ID_DEFINE}=\"{fp}\"")));
    expected_args.push(OsString::from("-o"));
    expected_args.push(binary.as_os_str().to_os_string());
    for src in SOURCES {
        expected_args.push(host_dir.join(src).into_os_string());
    }
    expected_args.extend(LDLIBS.into_iter().map(OsString::from));
    assert_eq!(cmd.program, cc);
    assert_eq!(cmd.args, expected_args);

    let cfg = HostConfig::new(binary, &host_dir)
        .with_cc(cc)
        .with_rebuild(RebuildPolicy::Allow);
    let built = build(&cfg).expect("build with metacharacter path");
    assert_eq!(built.fingerprint, fp);
    assert!(
        !marker.exists(),
        "shell metacharacters in path must never be interpolated"
    );

    let logged: Vec<String> = fs::read_to_string(argv_log)
        .expect("read argv log")
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(&logged[0..3], CFLAGS.as_slice());
    assert_eq!(logged[3], format!("-D{BUILD_ID_DEFINE}=\"{fp}\""));
    assert_eq!(logged[4], "-o");
    assert!(
        logged[5].contains(".psiv_oracle.") && logged[5].ends_with(".tmp"),
        "expected hidden temp staging path beside target, got {}",
        logged[5]
    );
    for (idx, src) in SOURCES.iter().enumerate() {
        assert_eq!(logged[6 + idx], host_dir.join(src).display().to_string());
    }
    assert_eq!(logged[6 + SOURCES.len()], LDLIBS[0]);
}

#[test]
fn staging_preserves_previous_binary_and_cleans_temp_on_failures() {
    let tree = SyntheticTree::new("oracle-staging");
    tree.write_fake_host("previous-good");

    // 1. Compiler fails -> previous binary stays, temp removed, stderr surfaced.
    let failing_cc = tree.install_fake_cc(
        "fail-cc.sh",
        None,
        None,
        FakeCcBehavior::Fail {
            code: 7,
            stderr: "syntax error at synthetic line 1",
        },
    );
    let err = build(&tree.config(&failing_cc)).expect_err("compile failure");
    assert!(matches!(err, HostBinaryError::CompilerFailed { .. }));
    let msg = err.to_string();
    assert!(msg.contains("exited 7"), "{msg}");
    assert!(msg.contains("syntax error at synthetic line 1"), "{msg}");
    assert_eq!(
        reported_build_id(&tree.binary).as_deref(),
        Some("previous-good")
    );
    assert_no_tmp_files(tree.binary.parent().expect("bin dir"));

    // 2. Compiler ignores -D build id -> BuildIdVerification error, previous binary stays, temp removed.
    let ignoring_cc =
        tree.install_fake_cc("ignore-cc.sh", None, None, FakeCcBehavior::IgnoreBuildId);
    let err2 = build(&tree.config(&ignoring_cc)).expect_err("wrong build id");
    assert!(matches!(err2, HostBinaryError::BuildIdVerification { .. }));
    assert!(err2.to_string().contains("unknown"));
    assert_eq!(
        reported_build_id(&tree.binary).as_deref(),
        Some("previous-good")
    );
    assert_no_tmp_files(tree.binary.parent().expect("bin dir"));

    // 3. Missing required source in SOURCES -> fails before running compiler.
    let counter = tree.root.join("missing.count");
    let ok_cc = tree.install_fake_cc(
        "ok-cc.sh",
        Some(&counter),
        None,
        FakeCcBehavior::Normal { delay_ms: 0 },
    );
    fs::remove_file(tree.host_dir.join("tape.c")).expect("remove tape.c");
    let err3 = build(&tree.config(&ok_cc)).expect_err("missing tape.c");
    assert!(matches!(err3, HostBinaryError::MissingSources { .. }));
    assert!(err3.to_string().contains("tape.c"));
    assert_eq!(count_lines(&counter), 0, "compiler must not run");

    // 4. Non-existent compiler binary -> CompilerSpawn error.
    fs::write(tree.host_dir.join("tape.c"), b"/* restored */\n").expect("restore tape.c");
    let absent_cc = tree.root.join("no-such-compiler");
    let err4 = build(&tree.config(&absent_cc)).expect_err("absent compiler");
    assert!(matches!(err4, HostBinaryError::CompilerSpawn { .. }));
}

fn assert_no_tmp_files(dir: &Path) {
    for entry in fs::read_dir(dir).expect("read dir") {
        let name = entry.expect("entry").file_name();
        let name = name.to_string_lossy();
        assert!(
            !name.ends_with(".tmp"),
            "leftover staging file found: {name}"
        );
    }
}

#[test]
fn concurrent_ensure_serializes_on_lock_and_compiles_once() {
    let tree = SyntheticTree::new("oracle-concurrent-threads");
    let counter = tree.root.join("concurrent.count");
    let cc = tree.install_fake_cc(
        "slow-cc.sh",
        Some(&counter),
        None,
        FakeCcBehavior::Normal { delay_ms: 120 },
    );
    let cfg = Arc::new(tree.config(&cc));
    let want = source_fingerprint(&tree.host_dir).expect("want");

    let workers = 6;
    let barrier = Arc::new(Barrier::new(workers));
    let mut handles = Vec::with_capacity(workers);
    for _ in 0..workers {
        let cfg = Arc::clone(&cfg);
        let barrier = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            barrier.wait();
            ensure(&cfg)
        }));
    }

    for handle in handles {
        let host = handle.join().expect("thread join").expect("ensure ok");
        assert_eq!(host.path(), tree.binary);
        assert_eq!(host.build_id(), &want);
    }

    assert_eq!(
        count_lines(&counter),
        1,
        "concurrent rebuilders must serialize on lock and compile only once"
    );
    let lock = lock_path(&tree.binary);
    assert!(lock.exists(), "lock file should exist beside binary");
    assert_eq!(lock.file_name().and_then(|n| n.to_str()), Some(LOCK_NAME));
}

#[test]
fn concurrent_cli_processes_serialize_and_compile_once() {
    let tree = SyntheticTree::new("oracle-concurrent-procs");
    let counter = tree.root.join("proc.count");
    let cc = tree.install_fake_cc(
        "slow-cc.sh",
        Some(&counter),
        None,
        FakeCcBehavior::Normal { delay_ms: 150 },
    );
    let want = source_fingerprint(&tree.host_dir).expect("want");

    let mut children = Vec::new();
    for _ in 0..4 {
        let child = Command::new(BIN_EXE)
            .args([
                "--path",
                "--binary",
                &tree.binary.display().to_string(),
                "--host-dir",
                &tree.host_dir.display().to_string(),
                "--cc",
                &cc.display().to_string(),
                "--repo-root",
                &tree.root.display().to_string(),
            ])
            .env_remove(NO_REBUILD_ENV)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("spawn psiv-oracle");
        children.push(child);
    }

    for child in children {
        let output = child.wait_with_output().expect("wait psiv-oracle");
        assert!(
            output.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            tree.binary.display().to_string()
        );
    }
    assert_eq!(count_lines(&counter), 1);
    assert_eq!(
        reported_build_id(&tree.binary).as_deref(),
        Some(want.as_str())
    );
}

#[test]
fn cli_supports_path_build_id_ensure_build_fingerprint_and_env_refusal() {
    let tree = SyntheticTree::new("oracle-cli");
    let cc = tree.install_fake_cc(
        "fake-cc.sh",
        None,
        None,
        FakeCcBehavior::Normal { delay_ms: 0 },
    );
    let want = source_fingerprint(&tree.host_dir).expect("want");

    // 1. `fingerprint` works without a binary.
    let fp_out = Command::new(BIN_EXE)
        .args([
            "fingerprint",
            "--host-dir",
            &tree.host_dir.display().to_string(),
            "--repo-root",
            &tree.root.display().to_string(),
        ])
        .output()
        .expect("run fingerprint");
    assert!(fp_out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&fp_out.stdout).trim(),
        want.as_str()
    );

    // 2. Hand-built binary + PSIV_ORACLE_NO_REBUILD=1 refuses with exit 1 and names both ids.
    tree.write_fake_host("unknown");
    let refused = Command::new(BIN_EXE)
        .args([
            "--path",
            "--binary",
            &tree.binary.display().to_string(),
            "--host-dir",
            &tree.host_dir.display().to_string(),
            "--cc",
            &cc.display().to_string(),
            "--repo-root",
            &tree.root.display().to_string(),
        ])
        .env(NO_REBUILD_ENV, "1")
        .output()
        .expect("run refused");
    assert_eq!(refused.status.code(), Some(1));
    let refused_err = String::from_utf8_lossy(&refused.stderr);
    assert!(refused_err.contains("unknown"), "{refused_err}");
    assert!(refused_err.contains(want.as_str()), "{refused_err}");
    assert_eq!(reported_build_id(&tree.binary).as_deref(), Some("unknown"));

    // 3. `--path` rebuilds and prints ONLY the path on stdout.
    let path_out = Command::new(BIN_EXE)
        .args([
            "--path",
            "--binary",
            &tree.binary.display().to_string(),
            "--host-dir",
            &tree.host_dir.display().to_string(),
            "--cc",
            &cc.display().to_string(),
            "--repo-root",
            &tree.root.display().to_string(),
        ])
        .env_remove(NO_REBUILD_ENV)
        .output()
        .expect("run --path");
    assert!(
        path_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&path_out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&path_out.stdout).trim(),
        tree.binary.display().to_string()
    );
    assert!(
        String::from_utf8_lossy(&path_out.stderr).contains("oracle: rebuilding the host;"),
        "rebuild notice belongs on stderr"
    );

    // 4. `ensure --build-id` prints ONLY the build id.
    let id_out = Command::new(BIN_EXE)
        .args([
            "ensure",
            "--build-id",
            "--binary",
            &tree.binary.display().to_string(),
            "--host-dir",
            &tree.host_dir.display().to_string(),
            "--cc",
            &cc.display().to_string(),
            "--repo-root",
            &tree.root.display().to_string(),
        ])
        .env_remove(NO_REBUILD_ENV)
        .output()
        .expect("run ensure --build-id");
    assert!(id_out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&id_out.stdout).trim(),
        want.as_str()
    );

    // 5. `build` unconditionally compiles and prints `host built:` summary.
    let build_out = Command::new(BIN_EXE)
        .args([
            "build",
            "--binary",
            &tree.binary.display().to_string(),
            "--host-dir",
            &tree.host_dir.display().to_string(),
            "--cc",
            &cc.display().to_string(),
            "--repo-root",
            &tree.root.display().to_string(),
        ])
        .output()
        .expect("run build");
    assert!(build_out.status.success());
    let summary = String::from_utf8_lossy(&build_out.stdout);
    assert!(
        summary.contains(&format!(
            "host built: oracle/bin/psiv_oracle build-id {want} (10 sources)"
        )),
        "{summary}"
    );

    // 6. Conflicting flags & unknown options exit 2; --help exits 0.
    let conflict = Command::new(BIN_EXE)
        .args(["--path", "--build-id"])
        .output()
        .expect("run conflict");
    assert_eq!(conflict.status.code(), Some(2));
    let unknown = Command::new(BIN_EXE)
        .args(["--bogus"])
        .output()
        .expect("run unknown");
    assert_eq!(unknown.status.code(), Some(2));
    let help = Command::new(BIN_EXE)
        .arg("--help")
        .output()
        .expect("run help");
    assert!(help.status.success());
    assert!(String::from_utf8_lossy(&help.stdout).contains("psiv-oracle"));
}

#[test]
fn certify_and_ending_verify_typed_apis_ensure_and_run_without_shell() {
    let tree = SyntheticTree::new("oracle-typed-launch");
    let cc = tree.install_fake_cc(
        "fake-cc.sh",
        None,
        None,
        FakeCcBehavior::Normal { delay_ms: 0 },
    );
    let cfg = tree.config(&cc);
    let want = source_fingerprint(&tree.host_dir).expect("want");

    let patches = vec![
        RamPatchSpec::parse("7200:FFFFECA8:8021").expect("patch 1"),
        RamPatchSpec::parse("7200:FFFFEC20:000C").expect("patch 2"),
    ];

    // Certify frame dump API ensures binary and emits exact argv.
    let certify_dir = tree.root.join("out/certify frames");
    let certify_req = CertifyFrameDump::new(
        &tree.root,
        tree.root.join("tapes/sample.tape"),
        vec![7250, 7260],
        &certify_dir,
        patches.clone(),
    );
    let certify_inv = prepare_certify_frame_dump(&cfg, &certify_req).expect("certify invocation");
    assert_eq!(certify_inv.program(), tree.binary);
    assert_eq!(certify_inv.build_id(), &want);
    let log_file = tree.root.join("logs/certify.log");
    let status = certify_inv.run_to_log(&log_file).expect("run certify fake");
    assert!(status.success());
    let log_text = fs::read_to_string(log_file).expect("read log");
    assert!(
        log_text.contains("ARG=--dump-frames\nARG=7250,7260\n"),
        "{log_text}"
    );
    assert!(
        log_text.contains(&format!(
            "ARG=--dump-frames-dir\nARG={}\n",
            certify_dir.display()
        )),
        "{log_text}"
    );
    assert!(
        log_text.contains("ARG=--ram-patch\nARG=7200:FFFFECA8:8021\n"),
        "{log_text}"
    );
    assert!(
        log_text.contains("ARG=--ram-patch\nARG=7200:FFFFEC20:000C\n"),
        "{log_text}"
    );

    // Ending verification API ensures binary and emits exact argv.
    let ending_dir = tree.root.join("out/ending");
    let ending_req = EndingVerifyFrameDump::new(
        &tree.root,
        tree.root.join("tapes/ending.tape"),
        vec![42503, 42525, 42966],
        ending_dir,
        patches,
    );
    let ending_inv =
        prepare_ending_verify_frame_dump(&cfg, &ending_req).expect("ending invocation");
    assert_eq!(ending_inv.build_id(), &want);
    let args: Vec<String> = ending_inv
        .args()
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    assert!(
        args.windows(2)
            .any(|w| w == ["--dump-frames", "42503,42525,42966"])
    );
    assert!(args.windows(2).any(|w| w == ["--out", "/dev/null"]));

    // Negative control: empty frames rejected.
    let empty_frames = CertifyFrameDump::new(
        &tree.root,
        tree.root.join("tapes/sample.tape"),
        vec![],
        &certify_dir,
        vec![],
    );
    let err = prepare_certify_frame_dump(&cfg, &empty_frames).expect_err("empty frames");
    assert!(matches!(err, HostBinaryError::InvalidRequest(_)));

    // Negative control: refused stale host blocks launch before building invocation.
    let stale_tree = SyntheticTree::new("oracle-typed-stale");
    let refuse_cfg = stale_tree.config(&cc).with_rebuild(RebuildPolicy::Refuse);
    let err = prepare_ending_verify_frame_dump(&refuse_cfg, &ending_req)
        .expect_err("stale host must refuse");
    assert!(err.is_stale_host());
}

#[test]
fn real_gcc_compiles_synthetic_c_host_with_quoted_build_id_macro() {
    let has_gcc = Command::new("gcc")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    if !has_gcc {
        eprintln!("gcc not available; skipping real compiler smoke test");
        return;
    }

    let dir = scratch_dir("oracle-real-gcc");
    let host_dir = dir.join("host");
    let binary = dir.join("bin/psiv_oracle");
    fs::create_dir_all(&host_dir).expect("create host dir");

    // Minimal valid ANSI C translation units matching SOURCES without touching
    // any ROM or emulator code.
    fs::write(
        host_dir.join("psiv_oracle.c"),
        r#"#include <stdio.h>
#include <string.h>
#ifndef PSIV_ORACLE_BUILD_ID
#define PSIV_ORACLE_BUILD_ID "unknown"
#endif
int main(int argc, char **argv) {
    if (argc >= 2 && strcmp(argv[1], "--build-id") == 0) {
        printf("%s\n", PSIV_ORACLE_BUILD_ID);
        return 0;
    }
    return 1;
}
"#,
    )
    .expect("write synthetic main");
    for source in &SOURCES[1..] {
        let sym = source.trim_end_matches(".c");
        fs::write(
            host_dir.join(source),
            format!("int synthetic_{sym}_unit(void) {{ return 0; }}\n"),
        )
        .expect("write helper unit");
    }

    let cfg = HostConfig::new(&binary, &host_dir).with_rebuild(RebuildPolicy::Allow);
    let host = ensure(&cfg).expect("real gcc build and verify");
    let want = source_fingerprint(&host_dir).expect("want");
    assert_eq!(host.build_id(), &want);
    assert_eq!(reported_build_id(&binary).as_deref(), Some(want.as_str()));
}
