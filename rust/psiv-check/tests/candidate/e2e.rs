//! Linux end-to-end tests for `psiv-check candidate` using real in-process
//! `psiv_gate::reservation` / `supervise`, pure-Rust sibling helpers, and
//! POSIX `/bin/sh` synthetic tool binaries (zero Python dependency).

#[path = "e2e/controls.rs"]
mod controls;

use super::{clean_repo, read_single_receipt, sha256_hex};
use crate::common::Repo;

use std::fs::{self, OpenOptions};
use std::io::{self, BufRead as _, BufReader, Read as _, Write as _};
use std::os::linux::net::SocketAddrExt as _;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::{SocketAddr, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use psiv_check::candidate::{GATE_BINARY_ENV, HEAVY_LOCK_ENV, NATIVE_VERIFY_BINARY_ENV};

const HOLD_LOCK_ENV: &str = "PSIV_CANDIDATE_TEST_HOLD_LOCK";
const STALL_ADDR_ENV: &str = "FAKE_STALL_ADDR";
const TEST_EXE_ENV: &str = "FAKE_TEST_EXE";
const READY_TIMEOUT: Duration = Duration::from_secs(10);
const WAIT_TIMEOUT: Duration = Duration::from_secs(15);

fn write_executable(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("mkdir parent");
    }
    fs::write(path, content).expect("write script");
    let mut perms = fs::metadata(path).expect("meta").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms).expect("chmod");
}

fn send_signal(pid: u32, signal: &str) -> bool {
    let script = format!("kill -{signal} \"$1\" 2>/dev/null");
    Command::new("/bin/sh")
        .args(["-c", &script, "_", &pid.to_string()])
        .status()
        .is_ok_and(|status| status.success())
}

/// Self-exec helper test invoked as a sibling process to hold an exclusive
/// advisory `flock(2)` without being an ancestor of `psiv-check candidate`.
#[test]
fn lock_holder_helper() {
    let Some(lock_path) = std::env::var_os(HOLD_LOCK_ENV) else {
        return;
    };
    let path = PathBuf::from(lock_path);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("mkdir lock parent");
    }
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&path)
        .expect("open lock");
    file.try_lock().expect("try_lock sibling holder");
    let mut stdout = io::stdout();
    writeln!(stdout, "LOCKED").expect("write ready");
    stdout.flush().expect("flush ready");
    let mut buf = Vec::new();
    let _ = io::stdin().read_to_end(&mut buf);
    drop(file);
}

/// Self-exec helper test invoked by synthetic `git status` or `cargo` to signal
/// event-based readiness over an abstract Unix socket and block until killed or
/// the test closes the socket (no external `sleep` binary required).
#[test]
fn stall_helper() {
    let Some(addr_name) = std::env::var_os(STALL_ADDR_ENV) else {
        return;
    };
    let addr = SocketAddr::from_abstract_name(addr_name.as_bytes()).expect("abstract stall addr");
    let mut stream = UnixStream::connect_addr(&addr).expect("connect stall socket");
    writeln!(stream, "{}", std::process::id()).expect("write stall pid");
    stream.flush().expect("flush stall pid");
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let mut byte = [0u8; 1];
    let _ = stream.read(&mut byte);
}

struct SiblingLockHolder {
    child: Option<Child>,
    stdout: Option<BufReader<std::process::ChildStdout>>,
}

impl SiblingLockHolder {
    fn start(lock_path: &Path) -> Self {
        let exe = std::env::current_exe().expect("current test exe");
        let mut child = Command::new(exe)
            .args(["--exact", "e2e::lock_holder_helper", "--nocapture"])
            .env_remove(STALL_ADDR_ENV)
            .env(HOLD_LOCK_ENV, lock_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn lock holder helper");
        let stdout = child.stdout.take().expect("helper stdout");
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        loop {
            line.clear();
            let n = reader.read_line(&mut line).expect("read helper ready");
            assert!(n > 0, "lock holder exited before signaling LOCKED");
            if line.trim() == "LOCKED" {
                break;
            }
        }
        Self {
            child: Some(child),
            stdout: Some(reader),
        }
    }

    fn release(mut self) {
        let mut child = self.child.take().expect("active lock holder");
        drop(child.stdin.take());
        if let Some(mut stdout) = self.stdout.take() {
            let mut drain = String::new();
            let _ = stdout.read_to_string(&mut drain);
        }
        let status = child.wait().expect("wait lock holder");
        assert!(status.success(), "lock holder failed: {status}");
    }
}

impl Drop for SiblingLockHolder {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            drop(child.stdin.take());
            drop(self.stdout.take());
            let deadline = Instant::now() + Duration::from_secs(1);
            while Instant::now() < deadline {
                if child.try_wait().ok().flatten().is_some() {
                    return;
                }
                thread::sleep(Duration::from_millis(20));
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Terminates and reaps a spawned child if a test panics before taking it.
struct ChildCleanupGuard(Option<Child>);

impl ChildCleanupGuard {
    fn new(child: Child) -> Self {
        Self(Some(child))
    }

    fn child_mut(&mut self) -> &mut Child {
        self.0.as_mut().expect("active child")
    }

    fn take(&mut self) -> Child {
        self.0.take().expect("active child")
    }
}

impl Drop for ChildCleanupGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take()
            && child.try_wait().ok().flatten().is_none()
        {
            let _ = send_signal(child.id(), "TERM");
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                if child.try_wait().ok().flatten().is_some() {
                    return;
                }
                thread::sleep(Duration::from_millis(20));
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn join_pipe_bounded(handle: thread::JoinHandle<Vec<u8>>, label: &str) -> Vec<u8> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(handle.join().unwrap_or_default());
    });
    rx.recv_timeout(Duration::from_secs(2))
        .unwrap_or_else(|_| panic!("{label} pipe did not close after child exited"))
}

/// Fake `cargo` in POSIX `/bin/sh` that validates release build flags
/// (`--release`, `--locked`, `--target-dir`, `--message-format=json-render-diagnostics`),
/// records lock/build env, writes synthetic POSIX `/bin/sh` executables for the
/// requested `-p` packages into `<target>/release/`, writes diagnostics to
/// stderr, and emits real Cargo `compiler-artifact` + `build-finished` JSON
/// lines to stdout.
///
/// Env controls:
/// - `FAKE_TRACE`: trace file recording invocations
/// - `FAKE_BUILD_MODE`:
///   - `ok` (default): writes executable `psiv-campaign`, `psiv-native-verify`, `psiv-gate`
///   - `nonexec`: writes `psiv-campaign` with mode 0644, others executable
///   - `divert_verify`: writes campaign/gate, leaves `psiv-native-verify` untouched and reports a diverted executable
///   - `omit_verify`: writes campaign/gate, leaves `psiv-native-verify` untouched and omits its JSON artifact
///   - `silent`: exits 0 without writing binaries or emitting JSON
///   - `signal`: kills self with `SIGTERM`
///   - `spawn_orphan`: spawns detached `stall_helper`, records its PID in `FAKE_ORPHAN_PID`, writes binaries/JSON, exits 0
///   - `wait_signal`: execs `stall_helper` (signals `FAKE_STALL_ADDR`, blocks until killed)
/// - `FAKE_ROUTE_SIGNAL`: if `1`, generated `psiv-campaign run` kills itself with `SIGTERM`
const FAKE_CARGO_SH: &str = r#"#!/bin/sh
set -eu
trace="${FAKE_TRACE:-}"
pkgs=""
has_release=0
has_locked=0
target_dir_arg=""
msgfmt=""
while [ "$#" -gt 0 ]; do
  case "$1" in
    --release)
      has_release=1
      shift
      ;;
    --locked)
      has_locked=1
      shift
      ;;
    -p)
      if [ "$#" -lt 2 ]; then
        printf 'missing package after -p\n' >&2
        exit 94
      fi
      pkgs="${pkgs}${pkgs:+,}${2}"
      shift 2
      ;;
    --target-dir)
      if [ "$#" -lt 2 ]; then
        printf 'missing dir after --target-dir\n' >&2
        exit 94
      fi
      target_dir_arg="$2"
      shift 2
      ;;
    --target-dir=*)
      target_dir_arg="${1#--target-dir=}"
      shift
      ;;
    --message-format=*)
      msgfmt="${1#--message-format=}"
      shift
      ;;
    --message-format)
      if [ "$#" -lt 2 ]; then
        printf 'missing format after --message-format\n' >&2
        exit 94
      fi
      msgfmt="$2"
      shift 2
      ;;
    *)
      shift
      ;;
  esac
done

if [ -n "$trace" ]; then
  printf 'BUILD: jobs=%s target_arg=%s target_env=%s locked=%s msgfmt=%s class=%s held=%s pkgs=%s\n' \
    "${CARGO_BUILD_JOBS:-}" "$target_dir_arg" "${CARGO_TARGET_DIR:-}" "$has_locked" "$msgfmt" \
    "${PSIV_HEAVY_LOCK_CLASS:-}" "${PSIV_HEAVY_LOCK_HELD:-}" "$pkgs" >> "$trace"
fi

if [ "$has_release" -ne 1 ] || [ "$has_locked" -ne 1 ] || [ -z "$target_dir_arg" ] || [ "$msgfmt" != "json-render-diagnostics" ]; then
  printf 'unexpected cargo flags: release=%s locked=%s target_dir=%s msgfmt=%s\n' \
    "$has_release" "$has_locked" "$target_dir_arg" "$msgfmt" >&2
  exit 95
fi

# Both the executable and the workspace objects that produced it belong
# to this run, even with a shared target or a conflicting caller setting.
if [ "${CARGO_BUILD_BUILD_DIR:-}" != "$target_dir_arg" ]; then
  printf 'candidate build used a shared intermediate directory\n' >&2
  exit 94
fi

mode="${FAKE_BUILD_MODE:-ok}"
if [ "$mode" = "signal" ]; then
  kill -TERM $$
fi
if [ "$mode" = "wait_signal" ]; then
  exec "$FAKE_TEST_EXE" --exact e2e::stall_helper --nocapture
fi

printf 'cargo build stderr\n' >&2

if [ "$mode" = "spawn_orphan" ]; then
  "$FAKE_TEST_EXE" --exact e2e::stall_helper --nocapture </dev/null >/dev/null 2>&1 &
  orphan_pid=$!
  if [ -n "${FAKE_ORPHAN_PID:-}" ]; then
    printf '%s\n' "$orphan_pid" > "$FAKE_ORPHAN_PID"
  fi
fi

root="$(pwd -P)"
case "$target_dir_arg" in
  /*) abs_target="$target_dir_arg" ;;
  *) abs_target="$root/$target_dir_arg" ;;
esac
release_dir="$abs_target/release"
# Leave unproved products in the destination so these negative controls
# require artifact verification even with per-run target directories.
case "$mode" in
  silent|divert_verify|omit_verify)
    mkdir -p "$release_dir"
    cp "$CARGO_TARGET_DIR"/release/* "$release_dir/"
    if [ "$mode" = "divert_verify" ]; then
      mkdir -p "$abs_target/diverted"
      cp "$CARGO_TARGET_DIR/diverted/psiv-native-verify" "$abs_target/diverted/"
    fi
    if [ "$mode" = "silent" ]; then exit 0; fi
    ;;
esac

if [ "$mode" = "ok" ] || [ "$mode" = "nonexec" ] || [ "$mode" = "spawn_orphan" ] || [ "$mode" = "divert_verify" ] || [ "$mode" = "omit_verify" ]; then
  mkdir -p "$release_dir"
  OLD_IFS="$IFS"
  IFS=','
  for pkg in $pkgs; do
    IFS="$OLD_IFS"
    case "$pkg" in
      psiv-campaign)
        cat > "$release_dir/psiv-campaign" <<'EOF'
#!/bin/sh
set -eu
if [ -n "${FAKE_TRACE:-}" ]; then
  printf 'CAMPAIGN: held=%s' "${PSIV_HEAVY_LOCK_HELD:-}" >> "$FAKE_TRACE"
  for a in "$@"; do printf ' [%s]' "$a" >> "$FAKE_TRACE"; done
  printf '\n' >> "$FAKE_TRACE"
fi
if [ -n "${FAKE_ORPHAN_PID:-}" ] && [ -f "$FAKE_ORPHAN_PID" ]; then
  pid="$(cat "$FAKE_ORPHAN_PID")"
  if kill -0 "$pid" 2>/dev/null; then
    printf 'orphan pid %s still alive at campaign step!\n' "$pid" >&2
    exit 91
  fi
fi
cmd="${1:-}"
shift || true
case "$cmd" in
  run)
    # Simulate another checkout replacing all three release programs while
    # this checkout is still running its first verified program.
    if [ -n "${FAKE_REPLACE_DURING_RUN:-}" ]; then
      dst="$CARGO_TARGET_DIR/release"
      mkdir -p "$dst"
      for pkg in psiv-campaign psiv-native-verify psiv-gate; do
        printf '%s\n' '#!/bin/sh' 'echo replaced >> "$FAKE_REPLACE_DURING_RUN"' > "$dst/$pkg.replacement"
        chmod 755 "$dst/$pkg.replacement"
        mv -f "$dst/$pkg.replacement" "$dst/$pkg"
      done
    fi
    if [ "${FAKE_ROUTE_SIGNAL:-0}" = "1" ]; then
      kill -TERM $$
    fi
    save_dir=""
    tape=""
    report=""
    while [ "$#" -gt 0 ]; do
      case "$1" in
        --save-dir) save_dir="$2"; shift 2 ;;
        --tape) tape="$2"; shift 2 ;;
        --report) report="$2"; shift 2 ;;
        *) shift ;;
      esac
    done
    mkdir -p "$save_dir"
    printf '{"result":"completed","digest":"abc123"}\n' > "$report"
    printf 'tape-bytes' > "$tape"
    printf 'chapter one: 12 frames, 0 battles\n'
    printf 'chapter two: 8 frames, 1 battles\n'
    exit 0
    ;;
  resume-check)
    printf 'resume check: 2 of 2 resumes completed; summary=build/resume/run1\n'
    exit 0
    ;;
  *)
    exit 9
    ;;
esac
EOF
        if [ "$mode" = "nonexec" ]; then
          chmod 644 "$release_dir/psiv-campaign"
        else
          chmod 755 "$release_dir/psiv-campaign"
        fi
        printf '{"reason":"compiler-artifact","manifest_path":"%s","target":{"name":"psiv-campaign"},"executable":"%s/psiv-campaign"}\n' \
          "$root/rust/$pkg/Cargo.toml" "$release_dir"
        ;;
      psiv-native-verify)
        if [ "$mode" = "divert_verify" ]; then
          printf '{"reason":"compiler-artifact","manifest_path":"%s","target":{"name":"psiv-native-verify"},"executable":"%s/diverted/psiv-native-verify"}\n' \
            "$root/rust/$pkg/Cargo.toml" "$abs_target"
        elif [ "$mode" = "omit_verify" ]; then
          :
        else
          cat > "$release_dir/psiv-native-verify" <<'EOF'
#!/bin/sh
set -eu
if [ -n "${FAKE_TRACE:-}" ]; then
  printf 'VERIFY: held=%s' "${PSIV_HEAVY_LOCK_HELD:-}" >> "$FAKE_TRACE"
  for a in "$@"; do printf ' [%s]' "$a" >> "$FAKE_TRACE"; done
  printf '\n' >> "$FAKE_TRACE"
fi
if [ "${1:-}" != "flash-attack" ]; then
  printf 'unexpected verify args\n' >&2
  exit 92
fi
if [ "$#" -eq 1 ]; then
  :
elif [ "$#" -eq 3 ] && [ "${2:-}" = "--gate-bin" ] && [ -n "${3:-}" ]; then
  if [ ! -x "$3" ]; then
    printf 'flash attack: refused, --gate-bin is not an executable file: %s\n' "$3" >&2
    exit 2
  fi
else
  printf 'unexpected verify args\n' >&2
  exit 92
fi
printf 'flash-attack ok; receipt=build/flash-attack/fa1\n'
exit 0
EOF
          chmod 755 "$release_dir/psiv-native-verify"
          printf '{"reason":"compiler-artifact","manifest_path":"%s","target":{"name":"psiv-native-verify"},"executable":"%s/psiv-native-verify"}\n' \
            "$root/rust/$pkg/Cargo.toml" "$release_dir"
        fi
        ;;
      psiv-gate)
        cat > "$release_dir/psiv-gate" <<'EOF'
#!/bin/sh
set -eu
if [ -n "${FAKE_TRACE:-}" ]; then
  printf 'GATE: held=%s' "${PSIV_HEAVY_LOCK_HELD:-}" >> "$FAKE_TRACE"
  for a in "$@"; do printf ' [%s]' "$a" >> "$FAKE_TRACE"; done
  printf '\n' >> "$FAKE_TRACE"
fi
if [ "${1:-}" != "gate" ] || [ "${2:-}" != "--wait" ]; then
  printf 'unexpected gate args\n' >&2
  exit 93
fi
printf 'gate ok; receipt=build/gate/g1\n'
exit 0
EOF
        chmod 755 "$release_dir/psiv-gate"
        printf '{"reason":"compiler-artifact","manifest_path":"%s","target":{"name":"psiv-gate"},"executable":"%s/psiv-gate"}\n' \
          "$root/rust/$pkg/Cargo.toml" "$release_dir"
        ;;
    esac
  done
  IFS="$OLD_IFS"
  printf '{"reason":"build-finished","success":true}\n'
fi
exit 0
"#;

const POISON_SH: &str = r#"#!/bin/sh
printf 'POISON: unexpected PATH binary %s invoked!\n' "$0" >&2
exit 99
"#;

fn setup_fake_bin(repo: &Repo, include_poison: bool) -> PathBuf {
    let fake_bin = repo.scratch.path.join("fake bin dir");
    write_executable(&fake_bin.join("cargo"), FAKE_CARGO_SH);
    if include_poison {
        write_executable(&fake_bin.join("python3"), POISON_SH);
        write_executable(&fake_bin.join("psiv-gate"), POISON_SH);
        write_executable(&fake_bin.join("psiv-native-verify"), POISON_SH);
    }
    fake_bin
}

fn candidate_command(
    repo: &Repo,
    fake_bin: &Path,
    lock_path: &Path,
    args: &[&str],
    extra_env: &[(&str, &str)],
) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_psiv-check"));
    command.current_dir(&repo.root).arg("candidate").args(args);
    for (key, _) in std::env::vars_os() {
        if let Some(name) = key.to_str()
            && (name.starts_with("PSIV_")
                || name.starts_with("CARGO_")
                || name.starts_with("FAKE_")
                || name.starts_with("GH_")
                || name.starts_with("GITHUB_")
                || name == "PROJ_WAIT_DIR")
        {
            command.env_remove(&key);
        }
    }
    repo.scratch.hermetic(&mut command);
    let old_path = std::env::var_os("PATH").unwrap_or_default();
    let mut paths = vec![fake_bin.to_path_buf()];
    paths.extend(std::env::split_paths(&old_path));
    let new_path = std::env::join_paths(paths).expect("join PATH");
    command
        .env("PATH", new_path)
        .env("XDG_CONFIG_HOME", repo.scratch.path.join("home/.config"))
        .env("XDG_CACHE_HOME", repo.scratch.path.join("home/.cache"))
        .env(HEAVY_LOCK_ENV, lock_path)
        .env(
            TEST_EXE_ENV,
            std::env::current_exe().expect("current test exe"),
        );
    for (k, v) in extra_env {
        command.env(k, v);
    }
    command
}

fn expected_product_path(repo: &Repo, base: &str) -> String {
    let path = read_single_receipt(repo).0;
    let run = path
        .parent()
        .unwrap()
        .file_name()
        .unwrap()
        .to_str()
        .unwrap();
    format!("{base}/psiv-candidate/{run}")
}

fn run_candidate_cli(
    repo: &Repo,
    fake_bin: &Path,
    lock_path: &Path,
    args: &[&str],
    extra_env: &[(&str, &str)],
) -> Output {
    candidate_command(repo, fake_bin, lock_path, args, extra_env)
        .output()
        .expect("spawn psiv-check candidate")
}

#[test]
fn e2e_candidate_wraps_only_build_streams_live_wait_honors_target_dir_with_spaces_and_never_uses_path()
 {
    let repo = clean_repo("e2e-pass");
    let fake_bin = setup_fake_bin(&repo, true);
    let lock_path = repo.scratch.path.join("heavy.lock");
    let trace = repo.scratch.path.join("trace.log");

    // Hold the heavy lock in a sibling process until the live stderr wait
    // diagnostic arrives, then release it immediately (event-driven, no sleep).
    let holder = SiblingLockHolder::start(&lock_path);
    let target_rel = "build/target dir with spaces";
    let mut guard = ChildCleanupGuard::new(
        candidate_command(
            &repo,
            &fake_bin,
            &lock_path,
            &["--expect-digest", "abc123", "--expect-chapters", "2"],
            &[
                ("FAKE_TRACE", trace.to_str().expect("utf8")),
                ("CARGO_TARGET_DIR", target_rel),
                ("CARGO_BUILD_BUILD_DIR", "build/shared-objects"),
            ],
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn psiv-check candidate"),
    );

    let mut child_stdout = guard.child_mut().stdout.take().expect("piped stdout");
    let child_stderr = guard.child_mut().stderr.take().expect("piped stderr");
    let out_thread = thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = child_stdout.read_to_end(&mut buf);
        buf
    });
    let (wait_tx, wait_rx) = mpsc::channel();
    let err_thread = thread::spawn(move || {
        let mut reader = BufReader::new(child_stderr);
        let mut collected = Vec::new();
        let mut notified = false;
        let mut line = Vec::new();
        loop {
            line.clear();
            match reader.read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if !notified && String::from_utf8_lossy(&line).contains("waiting") {
                        notified = true;
                        let _ = wait_tx.send(());
                    }
                    collected.extend_from_slice(&line);
                }
            }
        }
        collected
    });

    let saw_live_wait = wait_rx.recv_timeout(READY_TIMEOUT).is_ok();
    holder.release();

    let mut child = guard.take();
    let deadline = Instant::now() + WAIT_TIMEOUT;
    let status = loop {
        if let Some(status) = child.try_wait().expect("try_wait candidate") {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("candidate did not finish within {WAIT_TIMEOUT:?}");
        }
        thread::sleep(Duration::from_millis(20));
    };
    let stdout_bytes = join_pipe_bounded(out_thread, "stdout");
    let stderr_bytes = join_pipe_bounded(err_thread, "stderr");

    let stdout = String::from_utf8_lossy(&stdout_bytes);
    let stderr = String::from_utf8_lossy(&stderr_bytes);
    assert_eq!(
        status.code(),
        Some(0),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(!stderr.contains("POISON"), "stderr:\n{stderr}");

    // Real heavy-lock wait diagnostic streamed live on stderr and did NOT leak into build.log.
    assert!(
        saw_live_wait && stderr.contains("waiting"),
        "expected live heavy-lock wait diagnostic on stderr:\n{stderr}"
    );

    let canonical_lock = fs::canonicalize(&lock_path).expect("canonical lock");
    let target_arg = expected_product_path(&repo, target_rel);
    let trace_text = fs::read_to_string(&trace).expect("read trace");
    let trace_lines: Vec<&str> = trace_text.lines().collect();
    assert_eq!(trace_lines.len(), 5, "trace:\n{trace_text}");
    assert_eq!(
        trace_lines[0],
        format!(
            "BUILD: jobs=2 target_arg={target_arg} target_env={target_rel} locked=1 msgfmt=json-render-diagnostics class=build held={} pkgs=psiv-campaign,psiv-native-verify,psiv-gate",
            canonical_lock.display()
        )
    );
    // Downstream steps must NOT inherit PSIV_HEAVY_LOCK_HELD from the build step.
    assert!(
        trace_lines[1].starts_with("CAMPAIGN: held= [run] [rust/psiv-campaign/routes/main.json]"),
        "trace:\n{trace_text}"
    );
    assert!(
        trace_lines[2].starts_with("CAMPAIGN: held= [resume-check] [--run]"),
        "trace:\n{trace_text}"
    );
    // Default flash-attack uses linked admission with no --gate-bin argument.
    assert_eq!(trace_lines[3], "VERIFY: held= [flash-attack]");
    assert_eq!(trace_lines[4], "GATE: held= [gate] [--wait]");

    let (receipt_path, receipt) = read_single_receipt(&repo);
    let run_dir = receipt_path.parent().expect("receipt dir");
    let build_log = fs::read_to_string(run_dir.join("build.log")).expect("build.log");
    assert!(build_log.contains("cargo build stderr"));
    assert!(!build_log.contains("compiler-artifact"));
    assert!(!build_log.contains("waiting"));

    // Step 4 ran the real psiv-check executable (`issues --cache ...`) without gh -> skipped.
    let issues_log = fs::read_to_string(run_dir.join("issue-refs.log")).expect("issues log");
    assert!(
        issues_log.contains("issue refs: skipped"),
        "issues log: {issues_log}"
    );
    assert_eq!(receipt.steps[3].exit, 0);
    assert!(receipt.steps[3].command.contains("issues --cache"));

    assert_eq!(receipt.route.result.as_deref(), Some("completed"));
    assert_eq!(receipt.route.digest.as_deref(), Some("abc123"));
    assert_eq!(receipt.route.chapters, Some(2));
    assert_eq!(receipt.route.frames, Some(20));
    assert_eq!(
        receipt.route.tape_sha256.as_deref(),
        Some(sha256_hex(b"tape-bytes").as_str())
    );
    assert_eq!(
        receipt.steps[2].receipt.as_deref(),
        Some("build/resume/run1")
    );
    assert_eq!(
        receipt.steps[4].receipt.as_deref(),
        Some("build/flash-attack/fa1")
    );
    assert_eq!(receipt.steps[5].receipt.as_deref(), Some("build/gate/g1"));
    assert!(receipt.failures.is_empty());
}

#[test]
fn e2e_check_parent_refuses_before_writes_with_negative_control() {
    let repo = clean_repo("e2e-check-parent");
    let fake_bin = setup_fake_bin(&repo, true);
    let lock_path = repo.scratch.path.join("parent-heavy.lock");
    let trace = repo.scratch.path.join("trace.log");

    // Hold a raw flock in this parent process without setting PSIV_HEAVY_LOCK_HELD.
    let held_file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
        .expect("open lock");
    held_file.try_lock().expect("lock parent file");

    let refused = run_candidate_cli(
        &repo,
        &fake_bin,
        &lock_path,
        &[],
        &[("FAKE_TRACE", trace.to_str().expect("utf8"))],
    );
    assert_eq!(
        refused.status.code(),
        Some(2),
        "stderr: {}",
        String::from_utf8_lossy(&refused.stderr)
    );
    let stderr = String::from_utf8_lossy(&refused.stderr);
    let expected_pid = format!("parent pid {}", std::process::id());
    assert!(
        stderr.contains(&expected_pid),
        "expected {expected_pid:?} in stderr:\n{stderr}"
    );
    assert!(!repo.path("build/candidate").exists());
    assert!(!trace.exists(), "no step may run when check-parent refuses");

    // Negative control: release the parent lock, then all 6 steps run and exit 0.
    drop(held_file);
    let passed = run_candidate_cli(
        &repo,
        &fake_bin,
        &lock_path,
        &[],
        &[("CARGO_TARGET_DIR", "build/clean-target")],
    );
    assert_eq!(
        passed.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&passed.stdout),
        String::from_utf8_lossy(&passed.stderr)
    );
}

#[test]
fn e2e_overrides_refuse_invalid_paths_at_preflight_and_bypass_package_builds_when_valid() {
    let repo = clean_repo("e2e-overrides");
    let fake_bin = setup_fake_bin(&repo, true);
    let lock_path = repo.scratch.path.join("override.lock");
    let trace = repo.scratch.path.join("trace.log");
    let nonexec = repo.scratch.path.join("not-executable");
    fs::write(&nonexec, "#!/bin/sh\nexit 0\n").expect("write nonexec");
    fs::set_permissions(&nonexec, fs::Permissions::from_mode(0o644)).expect("chmod 644");
    let dir_path = repo.scratch.path.join("a-dir");
    fs::create_dir_all(&dir_path).expect("mkdir");

    let bad_cases = [
        (GATE_BINARY_ENV, ""),
        (GATE_BINARY_ENV, "   "),
        (GATE_BINARY_ENV, "psiv-gate"),
        (GATE_BINARY_ENV, nonexec.to_str().expect("utf8")),
        (GATE_BINARY_ENV, dir_path.to_str().expect("utf8")),
        (NATIVE_VERIFY_BINARY_ENV, ""),
        (NATIVE_VERIFY_BINARY_ENV, "psiv-native-verify"),
        (NATIVE_VERIFY_BINARY_ENV, nonexec.to_str().expect("utf8")),
    ];
    for (env_key, bad_val) in bad_cases {
        let out = run_candidate_cli(
            &repo,
            &fake_bin,
            &lock_path,
            &[],
            &[
                ("FAKE_TRACE", trace.to_str().expect("utf8")),
                (env_key, bad_val),
            ],
        );
        assert_eq!(
            out.status.code(),
            Some(2),
            "{env_key}={bad_val:?} stderr:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(env_key),
            "{env_key}={bad_val:?} stderr:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!repo.path("build/candidate").exists());
        assert!(!trace.exists(), "bad override must refuse before build");
    }

    // Negative control: explicit valid overrides with spaces skip building
    // psiv-native-verify and psiv-gate and forward explicit PSIV_GATE_BINARY as --gate-bin.
    let override_dir = repo.scratch.path.join("custom overrides");
    let custom_gate = override_dir.join("my psiv-gate");
    let custom_verify = override_dir.join("my psiv-native-verify");
    write_executable(
        &custom_gate,
        r#"#!/bin/sh
set -eu
printf 'CUSTOM_GATE: [%s] [%s]\n' "${1:-}" "${2:-}" >> "$FAKE_TRACE"
printf 'custom gate ok; receipt=build/gate/custom1\n'
"#,
    );
    write_executable(
        &custom_verify,
        r#"#!/bin/sh
set -eu
printf 'CUSTOM_VERIFY: [%s] [%s] [%s]\n' "${1:-}" "${2:-}" "${3:-}" >> "$FAKE_TRACE"
printf 'custom flash ok; receipt=build/flash-attack/custom1\n'
"#,
    );
    let passed = run_candidate_cli(
        &repo,
        &fake_bin,
        &lock_path,
        &[],
        &[
            ("FAKE_TRACE", trace.to_str().expect("utf8")),
            ("CARGO_TARGET_DIR", "build/override-target"),
            (GATE_BINARY_ENV, custom_gate.to_str().expect("utf8")),
            (
                NATIVE_VERIFY_BINARY_ENV,
                custom_verify.to_str().expect("utf8"),
            ),
        ],
    );
    assert_eq!(
        passed.status.code(),
        Some(0),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&passed.stdout),
        String::from_utf8_lossy(&passed.stderr)
    );
    let trace_text = fs::read_to_string(&trace).expect("read trace");
    assert!(
        trace_text.contains(&format!(
            "target_arg={} target_env=build/override-target locked=1 msgfmt=json-render-diagnostics", expected_product_path(&repo, "build/override-target")
        )) && trace_text.contains("pkgs=psiv-campaign\n"),
        "expected build to keep release flags and omit overridden packages:\n{trace_text}"
    );
    assert!(
        trace_text.contains(&format!(
            "CUSTOM_VERIFY: [flash-attack] [--gate-bin] [{}]",
            custom_gate.display()
        )),
        "trace:\n{trace_text}"
    );
    assert!(
        trace_text.contains("CUSTOM_GATE: [gate] [--wait]"),
        "trace:\n{trace_text}"
    );
}
