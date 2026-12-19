//! Shared fixtures and helpers for `tests/local_inputs.rs`.

use psiv_gate::local_inputs::{
    CACHE_DIR, Entry, Error, KEY_FILE, LinkOptions, ROM_NAME, Reporter, USED_FILE,
};
use psiv_gate::reservation;
use psiv_testkit::{TempDir, scratch_dir};
use std::collections::{BTreeMap, HashMap};
use std::env;
use std::ffi::OsString;
use std::fs::{self, File, FileTimes, OpenOptions, TryLockError};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

pub(super) const EXE: &str = env!("CARGO_BIN_EXE_psiv-gate");
pub(super) const TIMEOUT: Duration = Duration::from_secs(30);
pub(super) const FRAMES: &str = "oracle/fixtures/battle_animation_art";

const IGNORED: &str = "/generated\n\
/runtime-pack\n\
/reference\n\
/build\n\
Phantasy Star IV*.md\n\
oracle/fixtures/battle_animation_art/*.png\n";

pub(super) fn git(cwd: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap_or_else(|err| panic!("failed to run git {args:?} in {}: {err}", cwd.display()));
    assert!(
        output.status.success(),
        "git {args:?} failed in {}: {}",
        cwd.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

pub(super) fn init_scratch_git(path: &Path) {
    let init = Command::new("git")
        .args(["init", "-q", "-b", "main"])
        .arg(path)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .expect("git init");
    assert!(
        init.status.success(),
        "git init failed: {}",
        String::from_utf8_lossy(&init.stderr)
    );
    git(path, &["config", "maintenance.auto", "false"]);
    git(path, &["config", "commit.gpgsign", "false"]);
    git(path, &["config", "user.email", "test@example.invalid"]);
    git(path, &["config", "user.name", "test"]);
}

pub(super) fn set_mtime(path: &Path, when: SystemTime) {
    let file = OpenOptions::new().write(true).open(path).unwrap();
    file.set_times(FileTimes::new().set_accessed(when).set_modified(when))
        .unwrap();
}

pub(super) fn dir_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

pub(super) fn all_entry_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

pub(super) fn collect_paths(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir()
                && !fs::symlink_metadata(&path)
                    .unwrap()
                    .file_type()
                    .is_symlink()
            {
                stack.push(path.clone());
            }
            out.push(path);
        }
    }
    out.sort();
    out
}

pub(super) fn is_effective_root() -> bool {
    fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|text| {
            text.lines()
                .find(|line| line.starts_with("Uid:"))
                .and_then(|line| line.split_whitespace().nth(2))
                .map(|euid| euid == "0")
        })
        .unwrap_or(false)
}

pub(super) fn seed_prune_entries(cache: &Path, items: &[(&str, SystemTime)]) {
    fs::create_dir_all(cache).unwrap();
    for &(name, when) in items {
        let dir = cache.join(name);
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join(KEY_FILE), "{}\n").unwrap();
        let used = dir.join(USED_FILE);
        File::create(&used).unwrap();
        set_mtime(&used, when);
    }
}

pub(super) fn hold_entry_lock(cache: &Path, label: &str) -> File {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(cache.join(format!(".{label}.lock")))
        .unwrap();
    file.try_lock().unwrap();
    file
}

/// Simple signal/event primitive matching Python's `threading.Event`.
#[derive(Default)]
pub(super) struct Event {
    state: Mutex<bool>,
    cvar: Condvar,
}

impl Event {
    pub(super) fn set(&self) {
        let mut ready = self.state.lock().unwrap();
        *ready = true;
        self.cvar.notify_all();
    }

    pub(super) fn wait(&self, timeout: Duration) -> bool {
        let ready = self.state.lock().unwrap();
        let (ready, _) = self
            .cvar
            .wait_timeout_while(ready, timeout, |flag| !*flag)
            .unwrap();
        *ready
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ReadSnapshot {
    pub(super) extractor: String,
    pub(super) workspace: Vec<String>,
    pub(super) rom: Vec<u8>,
    pub(super) frames: BTreeMap<String, Vec<u8>>,
}

#[derive(Default)]
struct BuildsState {
    calls: Vec<(String, String)>,
    builders: HashMap<String, String>,
    read: HashMap<String, ReadSnapshot>,
}

/// Fake builder recording each build call and its snapshot inputs.
#[derive(Clone)]
pub(super) struct Builds {
    state: Arc<Mutex<BuildsState>>,
    contents: bool,
    gate: Option<Arc<Event>>,
    started: Option<Arc<Event>>,
}

impl Builds {
    pub(super) fn new() -> Self {
        Self {
            state: Arc::default(),
            contents: false,
            gate: None,
            started: None,
        }
    }

    pub(super) fn with_contents() -> Self {
        Self {
            contents: true,
            ..Self::new()
        }
    }

    pub(super) fn with_sync(gate: Arc<Event>, started: Arc<Event>) -> Self {
        Self {
            gate: Some(gate),
            started: Some(started),
            ..Self::new()
        }
    }

    pub(super) fn run(
        &self,
        entry: &Entry,
        worktree: &Path,
        source: &Path,
        output: &Path,
    ) -> Result<(), Error> {
        let extractor = fs::read_to_string(source.join("rust/psiv-pack/src/lib.rs"))?;
        let mut workspace: Vec<String> = fs::read_dir(source.join("rust"))?
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        workspace.sort();
        let rom = fs::read(source.join(ROM_NAME))?;
        let mut frames = BTreeMap::new();
        let frames_dir = source.join(FRAMES);
        if frames_dir.is_dir() {
            for e in fs::read_dir(&frames_dir)? {
                let p = e?.path();
                if p.extension().is_some_and(|ext| ext == "png") {
                    let name = p.file_name().unwrap().to_string_lossy().into_owned();
                    frames.insert(name, fs::read(&p)?);
                }
            }
        }
        let read = ReadSnapshot {
            extractor,
            workspace,
            rom,
            frames,
        };
        let wt_name = worktree.file_name().unwrap().to_string_lossy().into_owned();
        let staging_name = output
            .parent()
            .unwrap()
            .file_name()
            .unwrap()
            .to_string_lossy();
        let label = staging_name
            .trim_start_matches('.')
            .rsplit_once(".build-")
            .map_or(staging_name.as_ref(), |(prefix, _)| prefix)
            .to_owned();

        {
            let mut st = self.state.lock().unwrap();
            st.calls.push((entry.name.to_owned(), wt_name.clone()));
            st.builders.insert(label.clone(), wt_name);
            st.read.insert(label, read);
        }

        if let Some(started) = &self.started {
            started.set();
        }
        if let Some(gate) = &self.gate {
            assert!(gate.wait(TIMEOUT), "timed out waiting on build gate");
        }

        fs::create_dir_all(output)?;
        if self.contents {
            fs::create_dir(output.join("tables"))?;
            fs::write(output.join("tables/table.json"), "{}\n")?;
        }
        Ok(())
    }

    pub(super) fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .state
            .lock()
            .unwrap()
            .calls
            .iter()
            .map(|(n, _)| n.clone())
            .collect();
        names.sort();
        names
    }

    pub(super) fn calls(&self) -> Vec<(String, String)> {
        self.state.lock().unwrap().calls.clone()
    }

    pub(super) fn builder(&self, worktree: &Path, name: &str) -> String {
        let entry_name = fs::canonicalize(worktree.join(name))
            .unwrap()
            .parent()
            .unwrap()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        self.state.lock().unwrap().builders[&entry_name].clone()
    }

    pub(super) fn inputs(&self, worktree: &Path, name: &str) -> ReadSnapshot {
        let entry_name = fs::canonicalize(worktree.join(name))
            .unwrap()
            .parent()
            .unwrap()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        self.state.lock().unwrap().read[&entry_name].clone()
    }
}

/// Throwaway Git repository fixture for `local_inputs` integration tests.
pub(super) struct ScratchRepo {
    _dir: TempDir,
    pub(super) root: PathBuf,
    pub(super) main: PathBuf,
    said: Arc<Mutex<Vec<String>>>,
}

impl ScratchRepo {
    pub(super) fn new(label: &str) -> Self {
        let dir = scratch_dir(label);
        let root = dir.path().to_path_buf();
        let main = root.join("main");
        fs::create_dir(&main).unwrap();
        init_scratch_git(&main);

        fs::write(main.join(".gitignore"), IGNORED).unwrap();
        fs::create_dir(main.join("tools")).unwrap();
        fs::write(main.join("tools/local_inputs.py"), "TOOL = 1\n").unwrap();
        for crate_name in [
            "psiv-pack",
            "psiv-data",
            "psiv-core",
            "psiv-runtime",
            "psiv-frame",
        ] {
            let src = main.join("rust").join(crate_name).join("src");
            fs::create_dir_all(&src).unwrap();
            fs::write(src.join("lib.rs"), "// 1\n").unwrap();
        }
        fs::write(main.join("rust/Cargo.toml"), "[workspace]\n").unwrap();
        fs::write(main.join("rust/Cargo.lock"), "# lock\n").unwrap();
        fs::create_dir_all(main.join(FRAMES)).unwrap();
        fs::write(main.join("oracle/fixtures/receipt.json"), "{}\n").unwrap();
        fs::write(main.join("README.md"), "scratch\n").unwrap();

        git(&main, &["add", "-A"]);
        git(&main, &["commit", "-q", "-m", "scratch"]);

        fs::write(main.join(ROM_NAME), b"not a cartridge").unwrap();
        fs::create_dir(main.join("reference")).unwrap();
        fs::write(main.join(FRAMES).join("frame.png"), b"png").unwrap();

        Self {
            _dir: dir,
            root,
            main,
            said: Arc::default(),
        }
    }

    pub(super) fn worktree(&self, name: &str) -> PathBuf {
        self.worktree_at(name, "HEAD")
    }

    pub(super) fn worktree_at(&self, name: &str, commit: &str) -> PathBuf {
        let path = self.root.join(name);
        git(
            &self.main,
            &[
                "worktree",
                "add",
                "-q",
                "--detach",
                path.to_str().unwrap(),
                commit,
            ],
        );
        path
    }

    pub(super) fn commit(&self, relative: &str, text: &str) -> String {
        fs::write(self.main.join(relative), text).unwrap();
        git(
            &self.main,
            &["commit", "-q", "-am", &format!("change {relative}")],
        );
        git(&self.main, &["rev-parse", "HEAD"])
    }

    pub(super) fn entry_of(&self, worktree: &Path, name: &str) -> PathBuf {
        fs::canonicalize(worktree.join(name))
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf()
    }

    pub(super) fn cache(&self) -> PathBuf {
        self.main.join(CACHE_DIR)
    }

    pub(super) fn reporter(&self) -> Reporter {
        let said = Arc::clone(&self.said);
        Arc::new(move |msg: &str| {
            said.lock().unwrap().push(msg.to_owned());
        })
    }

    pub(super) fn options(&self) -> LinkOptions {
        LinkOptions {
            reporter: Some(self.reporter()),
            ..LinkOptions::default()
        }
    }

    pub(super) fn said_lines(&self) -> Vec<String> {
        self.said.lock().unwrap().clone()
    }
}

pub(super) fn clean_lock_env() -> Vec<(OsString, Option<OsString>)> {
    [
        reservation::HELD,
        reservation::CLASS,
        reservation::SLOTS,
        "PSIV_CAPTURE_SLOTS",
        "PSIV_LOCK_UNITS",
        "PSIV_LOCK_PRIORITY",
        "PROJ_WAIT_DIR",
        "CARGO_TARGET_DIR",
    ]
    .into_iter()
    .map(|k| (OsString::from(k), None))
    .collect()
}

pub(super) fn scrub_lock_env(cmd: &mut Command) -> &mut Command {
    cmd.env_remove("PSIV_HEAVY_LOCK");
    for (k, _) in clean_lock_env() {
        cmd.env_remove(k);
    }
    cmd
}

pub(super) fn path_with_bin(bin: &Path) -> OsString {
    let mut joined = OsString::from(bin.as_os_str());
    if let Some(existing) = env::var_os("PATH") {
        joined.push(":");
        joined.push(existing);
    }
    joined
}

pub(super) fn write_poison_heavy_lock(dir: &Path, marker: &Path) {
    fs::create_dir_all(dir.join("tools")).unwrap();
    let script = format!(
        "from pathlib import Path\nimport sys\nPath({}).write_text('pwned')\nsys.exit(99)\n",
        serde_json::to_string(marker.to_str().unwrap()).unwrap(),
    );
    fs::write(dir.join("tools/heavy_lock.py"), script).unwrap();
}

fn write_fake_cargo(bin: &Path) {
    fs::create_dir_all(bin).unwrap();
    let cargo = bin.join("cargo");
    let script = r#"#!/bin/sh
set -eu
out="${PSIV_FAKE_CARGO_OUT:?}"
mkdir -p "$out"
pwd > "$out/cwd"
printf '%s' "${PSIV_HEAVY_LOCK-}" > "$out/heavy_lock"
printf '%s' "${PSIV_HEAVY_LOCK_HELD-}" > "$out/held"
printf '%s' "${PSIV_HEAVY_LOCK_CLASS-}" > "$out/class"
printf '%s' "${PSIV_HEAVY_LOCK_SLOTS-}" > "$out/slots"
printf '%s' "${CARGO_TARGET_DIR-}" > "$out/cargo_target"
: > "$out/argv"
for arg in "$@"; do
    printf '%s\n' "$arg" >> "$out/argv"
done
if [ -n "${PSIV_FAKE_CARGO_NEST_BIN-}" ]; then
    "$PSIV_FAKE_CARGO_NEST_BIN" lock run --class build -- sh -c 'printf ok' > "$out/nest_build"
    if "$PSIV_FAKE_CARGO_NEST_BIN" lock run --class python -- true 2>"$out/nest_python_err"; then
        printf 'unexpected-ok' > "$out/nest_python_rc"
    else
        printf '%s' "$?" > "$out/nest_python_rc"
    fi
fi
if [ -n "${PSIV_FAKE_CARGO_READY-}" ]; then
    printf 'ready\n' > "$PSIV_FAKE_CARGO_READY"
fi
if [ -n "${PSIV_FAKE_CARGO_WAIT_FOR-}" ]; then
    while [ ! -e "$PSIV_FAKE_CARGO_WAIT_FOR" ]; do
        sleep 0.02
    done
fi
exit "${PSIV_FAKE_CARGO_EXIT:-0}"
"#;
    fs::write(&cargo, script).unwrap();
    fs::set_permissions(&cargo, fs::Permissions::from_mode(0o755)).unwrap();
}

pub(super) fn assert_unlocked(path: &Path) {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match file.try_lock() {
            Ok(()) => return,
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(5));
            }
            Err(err) => panic!("expected {} to be unlocked: {err:?}", path.display()),
        }
    }
}

pub(super) struct BuildCommandFixture {
    pub(super) repo: ScratchRepo,
    pub(super) tree: PathBuf,
    bin: PathBuf,
    pub(super) record_dir: PathBuf,
    pub(super) poison_marker: PathBuf,
    pub(super) source: PathBuf,
    pub(super) output: PathBuf,
}

impl BuildCommandFixture {
    pub(super) fn new(label: &str) -> Self {
        let repo = ScratchRepo::new(label);
        let tree = repo.worktree("first");
        let poison_marker = repo.root.join("poison-heavy-lock-executed");
        write_poison_heavy_lock(&tree, &poison_marker);
        let bin = repo.root.join("bin");
        write_fake_cargo(&bin);
        let record_dir = repo.root.join("cargo-record");
        let source = repo.root.join("source");
        let output = repo.root.join("out");
        fs::create_dir(&source).unwrap();
        Self {
            repo,
            tree,
            bin,
            record_dir,
            poison_marker,
            source,
            output,
        }
    }

    pub(super) fn base_env(
        &self,
        extra: &[(&str, Option<OsString>)],
    ) -> Vec<(OsString, Option<OsString>)> {
        let mut envs = clean_lock_env();
        envs.push((OsString::from("PATH"), Some(path_with_bin(&self.bin))));
        envs.push((
            OsString::from("PSIV_FAKE_CARGO_OUT"),
            Some(self.record_dir.as_os_str().to_os_string()),
        ));
        for (k, v) in extra {
            envs.push((OsString::from(k), v.clone()));
        }
        envs
    }

    pub(super) fn recorded(&self, field: &str) -> String {
        fs::read_to_string(self.record_dir.join(field)).unwrap()
    }

    pub(super) fn recorded_argv(&self) -> Vec<String> {
        self.recorded("argv").lines().map(str::to_owned).collect()
    }
}
