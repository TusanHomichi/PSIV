//! Preflight toolchain checks, parallelism/environment shaping, receipt path
//! derivation, and post-admission Git inspection for `psiv-gate gate`.

use super::{Git, supervise};
use nix::unistd::{AccessFlags, access};
use psiv_gate::lock_reporting::RUNNER_WAIT_ENV;
use psiv_gate::procfs::{PROC_ROOT, online_cpus};
use psiv_gate::tree_rss::format_utc;
use std::collections::{BTreeMap, HashSet};
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::SystemTime;

/// Gate declined to start (CLI error, busy lock, parent/nested policy refusal).
pub(super) const EXIT_REFUSED: u8 = 2;

/// Environment lacks the gate's toolchain, so nothing was run.
pub(super) const EXIT_UNEQUIPPED: u8 = 126;

/// Build jobs and test threads measured to fit the exclusive class (#157).
pub(super) const GATE_MEASURED_PARALLELISM: usize = 8;

/// Caller override for this run's receipt directory; hidden from commands.
pub(super) const RECEIPT_ENV: &str = "PSIV_GATE_RECEIPT";

/// Executable override exported to lane commands so nested helpers reuse this binary.
pub(super) const GATE_BINARY_ENV: &str = "PSIV_GATE_BINARY";

/// Python modules the gate's commands import, paired with their installed names.
pub(super) const GATE_PYTHON_MODULES: [(&str, &str); 2] =
    [("PIL.Image", "Pillow"), ("numpy", "NumPy")];

/// Rust toolchain commands probed in order (catches rustup shims without components).
pub(super) const GATE_RUST_PROBES: [(&str, &[&str]); 3] = [
    ("cargo", &["cargo", "--version"]),
    ("rustfmt", &["cargo", "fmt", "--version"]),
    ("clippy", &["cargo", "clippy", "--version"]),
];

const IMPORT_PROBE: &str = concat!(
    "import importlib, sys\n",
    "for name in sys.argv[1:]:\n",
    "    try:\n",
    "        importlib.import_module(name)\n",
    "    except Exception:\n",
    "        print(name)\n",
);

/// Cores this process may run on, at least 1.
pub(super) fn available_cores() -> usize {
    thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or_else(|_| online_cpus(Path::new(PROC_ROOT)).unwrap_or(1))
        .max(1)
}

/// Build jobs and test threads for `cores`: cargo's default, capped at the measurement.
pub(super) fn cargo_parallelism(cores: usize) -> usize {
    cores.clamp(1, GATE_MEASURED_PARALLELISM)
}

/// Environment with `CARGO_BUILD_JOBS` and `RUST_TEST_THREADS` set to
/// `cargo_parallelism(cores)`, without `PROJ_WAIT_DIR` or `PSIV_GATE_RECEIPT`.
pub(super) fn gate_environment<I, K, V>(environ: I, cores: usize) -> BTreeMap<OsString, OsString>
where
    I: IntoIterator<Item = (K, V)>,
    K: Into<OsString>,
    V: Into<OsString>,
{
    let count = OsString::from(cargo_parallelism(cores).to_string());
    let mut env = BTreeMap::new();
    for (key, value) in environ {
        let key = key.into();
        if key == OsStr::new(RUNNER_WAIT_ENV) || key == OsStr::new(RECEIPT_ENV) {
            continue;
        }
        env.insert(key, value.into());
    }
    env.insert(OsString::from("CARGO_BUILD_JOBS"), count.clone());
    env.insert(OsString::from("RUST_TEST_THREADS"), count);
    env
}

/// `YYYYmmddTHHMMSSZ`, the UTC stamp a default receipt directory is named with.
pub(super) fn utc_stamp(when: SystemTime) -> String {
    format_utc(when).replace(['-', ':'], "")
}

/// Where this run's receipt goes: `receipt_override` relative to `root` when
/// non-empty, else `<root>/build/gate/<stamp>-<short_sha>[-fast]`.
pub(super) fn receipt_dir_for(
    root: &Path,
    fast: bool,
    receipt_override: Option<&OsStr>,
    short_sha: &str,
    when: SystemTime,
) -> io::Result<PathBuf> {
    let raw = if let Some(asked) = receipt_override.filter(|v| !v.is_empty()) {
        root.join(asked)
    } else {
        let suffix = if fast { "-fast" } else { "" };
        root.join("build")
            .join("gate")
            .join(format!("{}-{short_sha}{suffix}", utc_stamp(when)))
    };
    std::path::absolute(raw)
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    meta.is_file()
        && (meta.permissions().mode() & 0o111) != 0
        && access(path, AccessFlags::X_OK).is_ok()
}

/// Locate `program` on `path_var` (no fallback when unset or empty), requiring
/// an executable regular file.
pub(super) fn find_in_path(program: &OsStr, path_var: Option<&OsStr>) -> Option<PathBuf> {
    if program.is_empty() {
        return None;
    }
    if program.as_encoded_bytes().contains(&b'/') {
        let candidate = PathBuf::from(program);
        return is_executable_file(&candidate).then_some(candidate);
    }
    let path_var = path_var.filter(|p| !p.is_empty())?;
    for dir in env::split_paths(path_var) {
        let candidate = if dir.as_os_str().is_empty() {
            PathBuf::from(program)
        } else {
            dir.join(program)
        };
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

/// Run `cmd` with null stdin and captured pipes while remaining interruptible
/// by `supervise::stopped()`. Returns `Ok(None)` when spawning fails.
pub(super) fn run_cancellable(cmd: &mut Command) -> io::Result<Option<Output>> {
    supervise::check_stop()?;
    let mut child = match cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(_) => return Ok(None),
    };
    fn capture(mut pipe: impl Read) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        pipe.read_to_end(&mut bytes)?;
        Ok(bytes)
    }
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let (status, stdout, stderr) = thread::scope(|scope| {
        let out = scope.spawn(|| capture(stdout));
        let err = scope.spawn(|| capture(stderr));
        let status = supervise::finish_probe(&mut child);
        (status, out.join(), err.join())
    });
    supervise::check_stop()?;
    Ok(Some(Output {
        status: status?,
        stdout: stdout.map_err(|_| io::Error::other("probe stdout reader failed"))??,
        stderr: stderr.map_err(|_| io::Error::other("probe stderr reader failed"))??,
    }))
}

fn probe(
    argv: &[&str],
    env: &BTreeMap<OsString, OsString>,
    root: &Path,
) -> io::Result<Option<Output>> {
    supervise::check_stop()?;
    let Some((&head, tail)) = argv.split_first() else {
        return Ok(None);
    };
    let Some(program) = find_in_path(
        OsStr::new(head),
        env.get(OsStr::new("PATH")).map(OsString::as_os_str),
    ) else {
        return Ok(None);
    };
    let mut cmd = Command::new(program);
    cmd.args(tail).current_dir(root).env_clear().envs(env);
    run_cancellable(&mut cmd)
}

/// Missing toolchain components in check order, using the environment and
/// directory the gate's commands receive.
pub(super) fn toolchain_missing(
    env: &BTreeMap<OsString, OsString>,
    root: &Path,
) -> io::Result<Vec<String>> {
    toolchain_missing_with(env, root, &GATE_PYTHON_MODULES, &GATE_RUST_PROBES)
}

pub(super) fn toolchain_missing_with(
    env: &BTreeMap<OsString, OsString>,
    root: &Path,
    modules: &[(&str, &str)],
    rust: &[(&str, &[&str])],
) -> io::Result<Vec<String>> {
    let mut py_argv = Vec::with_capacity(3 + modules.len());
    py_argv.extend(["python3", "-c", IMPORT_PROBE]);
    py_argv.extend(modules.iter().map(|(import_name, _)| *import_name));
    let mut missing = match probe(&py_argv, env, root)? {
        None => vec!["python3".into()],
        Some(output) => {
            if output.status.success() {
                let stdout = String::from_utf8_lossy(&output.stdout);
                let failed: HashSet<&str> = stdout.split_whitespace().collect();
                modules
                    .iter()
                    .filter(|(import_name, _)| failed.contains(import_name))
                    .map(|(_, installed)| (*installed).to_owned())
                    .collect()
            } else {
                // A crashing probe cannot say which import failed, so none counts.
                modules
                    .iter()
                    .map(|(_, installed)| (*installed).to_owned())
                    .collect()
            }
        }
    };
    for &(name, argv) in rust {
        let ran = probe(argv, env, root)?;
        if ran.is_none_or(|out| !out.status.success()) {
            missing.push(name.to_owned());
        }
    }
    Ok(missing)
}

fn run_git(
    root: &Path,
    env: &BTreeMap<OsString, OsString>,
    args: &[&str],
) -> io::Result<Result<Output, String>> {
    supervise::check_stop()?;
    let Some(program) = find_in_path(
        OsStr::new("git"),
        env.get(OsStr::new("PATH")).map(OsString::as_os_str),
    ) else {
        return Ok(Err("git not found on PATH".into()));
    };
    let mut cmd = Command::new(program);
    cmd.args(args).current_dir(root).env_clear().envs(env);
    match run_cancellable(&mut cmd)? {
        Some(output) => Ok(Ok(output)),
        None => Ok(Err("failed to execute git".into())),
    }
}

/// Candidate SHA, dirty flag and `git status --porcelain` lines of `root`.
/// Called only after both locks are held so the receipt matches the admitted tree.
pub(super) fn git_info(root: &Path, env: &BTreeMap<OsString, OsString>) -> io::Result<Git> {
    let head_out = match run_git(root, env, &["rev-parse", "HEAD"])? {
        Ok(out) => out,
        Err(reason) => {
            return Ok(Git {
                candidate_sha: None,
                short_sha: "nogit".into(),
                dirty: None,
                dirty_paths: Vec::new(),
                git_error: Some(reason),
            });
        }
    };
    let head = String::from_utf8_lossy(&head_out.stdout).trim().to_owned();
    if !head_out.status.success() || head.is_empty() {
        let stderr = String::from_utf8_lossy(&head_out.stderr).trim().to_owned();
        return Ok(Git {
            candidate_sha: None,
            short_sha: "nogit".into(),
            dirty: None,
            dirty_paths: Vec::new(),
            git_error: Some(if stderr.is_empty() {
                "git cannot describe this tree".into()
            } else {
                stderr
            }),
        });
    }

    let short_sha = match run_git(root, env, &["rev-parse", "--short", "HEAD"])? {
        Ok(out) if out.status.success() => {
            let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            if s.is_empty() {
                head.chars().take(7).collect()
            } else {
                s
            }
        }
        _ => head.chars().take(7).collect(),
    };

    let status_out = match run_git(root, env, &["status", "--porcelain"])? {
        Ok(out) => out,
        Err(reason) => {
            return Ok(Git {
                candidate_sha: Some(head),
                short_sha,
                dirty: None,
                dirty_paths: Vec::new(),
                git_error: Some(reason),
            });
        }
    };
    if !status_out.status.success() {
        let stderr = String::from_utf8_lossy(&status_out.stderr)
            .trim()
            .to_owned();
        return Ok(Git {
            candidate_sha: Some(head),
            short_sha,
            dirty: None,
            dirty_paths: Vec::new(),
            git_error: Some(if stderr.is_empty() {
                "git status failed".into()
            } else {
                stderr
            }),
        });
    }
    let dirty_paths: Vec<String> = String::from_utf8_lossy(&status_out.stdout)
        .lines()
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect();
    Ok(Git {
        candidate_sha: Some(head),
        short_sha,
        dirty: Some(!dirty_paths.is_empty()),
        dirty_paths,
        git_error: None,
    })
}
