//! Live Linux counterparts to the launcher fixtures. These need a locally
//! built extension and pinned engine. Run the entire case under one Godot slot,
//! including the unprepared control which deliberately bypasses the launcher.

use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::io;
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use psiv_gate::procfs;
use psiv_gate::reservation::{Request, Reservation, is_heavy_lock_marked};
use psiv_native_verify::certification::admission::{
    GateAdmission, build_pdeathsig_command, query_heavy_lock_path,
};
use psiv_native_verify::godot::VERSION_FILE;
use psiv_native_verify::run_root::{
    BuildProfile, EXTENSION_INDEX, LIBRARY_NAME, library_path, repo_godot_files,
};
use psiv_native_verify::tape::evidence::parse_mapped_extension_from_maps;
use psiv_testkit::{repo_root, scratch_dir};
use rustix::process::Signal;

use crate::signal_helpers::{BIN, send_signal, setup_real_gate_wrapper, wait_child_output_for};

fn output(command: &mut Command, seconds: u64) -> Output {
    let child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    wait_child_output_for(child, Duration::from_secs(seconds))
}

fn supervised(program: &Path) -> Command {
    build_pdeathsig_command(Some(Path::new(BIN)), program)
}

fn launcher(root: &Path) -> Command {
    let mut launch = supervised(Path::new(BIN));
    launch.current_dir(root).arg("godot");
    launch
}

fn library(root: &Path) -> PathBuf {
    library_path(root, BuildProfile::Debug)
}

struct Live<'a> {
    root: &'a Path,
    godot: &'a Path,
    work: &'a Path,
}

impl Live<'_> {
    fn isolate(&self, command: &mut Command) {
        for (name, _) in env::vars_os() {
            if let Some(key) = name.to_str()
                && (key.starts_with("PSIV_DEBUG_")
                    || matches!(key, "PSIV_LOAD_SLOT" | "PSIV_NATIVE_TAPE"))
            {
                command.env_remove(name);
            }
        }
        command
            .env("PSIV_GODOT", self.godot)
            .env("PSIV_SAVE_DIR", self.work.join("saves"))
            .env("PSIV_SETTINGS", self.work.join("settings.json"))
            .env("XDG_DATA_HOME", self.work.join("data"))
            .env("XDG_CONFIG_HOME", self.work.join("config"))
            .env("XDG_CACHE_HOME", self.work.join("cache"));
    }

    fn run_headless(&self, project: &Path) -> Output {
        let mut game = supervised(self.godot);
        self.isolate(&mut game);
        output(
            game.args(["--headless", "--path"])
                .arg(project)
                .args(["--quit-after", "30"]),
            120,
        )
    }
}

fn with_engine(test: &str, check: fn(&Live<'_>)) {
    // A gate may give this test binary a single slot. The two cases must
    // also never compete for the same lock from different libtest threads.
    static SLOT: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _slot = SLOT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = repo_root();
    if !library(&root).is_file() {
        eprintln!("no local debug extension for {test}");
        return;
    }
    let resolve = output(launcher(&root).arg("--root").arg(&root), 60);
    if !resolve.status.success() && env::var_os("PSIV_GODOT").is_none_or(|value| value.is_empty()) {
        eprintln!(
            "no pinned Godot for {test}: {}",
            String::from_utf8_lossy(&resolve.stderr)
        );
        return;
    }
    assert!(resolve.status.success(), "{resolve:?}");
    let godot = PathBuf::from(String::from_utf8(resolve.stdout).unwrap().trim());
    assert!(godot.is_absolute() && godot.is_file(), "{godot:?}");

    let scratch = scratch_dir("godot-live");
    let work = scratch.path().canonicalize().unwrap();
    let lock = query_heavy_lock_path(&GateAdmission::InProcess, &root).unwrap();
    let request = Request {
        class: "godot",
        slots: 1,
        priority: false,
    };
    if !is_heavy_lock_marked(&lock) {
        assert!(
            env::var_os("PSIV_LIVE_TEST_SLOT").is_none(),
            "slot marker missing"
        );
        // Keep supervision (including the subreaper) out of the parent
        // process, where unrelated CLI tests can be running in parallel.
        let wrapper = setup_real_gate_wrapper(&work);
        let mut child = supervised(Path::new("/bin/sh"));
        child
            .current_dir(&root)
            .arg(wrapper)
            .args(["lock", "run", "--class", "godot", "--slots", "1", "--"])
            .arg(env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env("PSIV_GODOT", &godot)
            .env("PSIV_LIVE_TEST_SLOT", "1");
        let result = output(&mut child, 420);
        let log = String::from_utf8_lossy(&result.stdout);
        assert!(
            result.status.success()
                && log.contains("1 passed")
                && String::from_utf8_lossy(&result.stderr).contains("live engine check complete"),
            "{result:?}"
        );
        eprintln!("live engine check complete: {test} (standalone)");
        return;
    }
    if matches!(
        env::var("PSIV_HEAVY_LOCK_CLASS").as_deref(),
        Ok("build" | "python" | "extension" | "pack")
    ) {
        eprintln!("the enclosing class has no Godot slot for {test}");
        return;
    }
    Reservation::verify_inherited(&lock, request).unwrap();
    fs::create_dir(work.join("saves")).unwrap();
    check(&Live {
        root: &root,
        godot: &godot,
        work: &work,
    });
    eprintln!("live engine check complete: {test}");
}

#[test]
fn game_classes_need_a_prepared_project() {
    with_engine("live::game_classes_need_a_prepared_project", |session| {
        let clone = session.work.join("clone");
        for name in repo_godot_files(session.root).unwrap() {
            let path = clone.join(&name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::copy(session.root.join(name), path).unwrap();
        }
        fs::create_dir_all(library(&clone).parent().unwrap()).unwrap();
        symlink(library(session.root), library(&clone)).unwrap();
        let project = clone.join("godot");
        let text = |o: &Output| {
            format!(
                "{}\n{}",
                String::from_utf8_lossy(&o.stdout),
                String::from_utf8_lossy(&o.stderr)
            )
        };
        let missing = "Cannot get class 'Field'";
        let before = text(&session.run_headless(&project));
        assert!(before.contains(missing), "{before}");

        fs::copy(session.root.join(VERSION_FILE), clone.join(VERSION_FILE)).unwrap();
        let mut prepare = launcher(session.root);
        session.isolate(&mut prepare);
        let result = output(prepare.args(["prepare", "--root"]).arg(&clone), 60);
        assert!(result.status.success(), "{result:?}");
        assert_eq!(
            fs::read_to_string(project.join(EXTENSION_INDEX)).unwrap(),
            "res://psiv.gdextension\n"
        );
        let after = session.run_headless(&project);
        assert!(
            after.status.success() && !text(&after).contains(missing),
            "{}",
            text(&after)
        );
    });
}

fn mapped_libraries(pid: u32) -> io::Result<BTreeSet<(String, u64)>> {
    let mut mapped = BTreeSet::new();
    let children = procfs::below(pid, Path::new("/proc"))?;
    for child in std::iter::once(pid).chain(children.into_keys()) {
        let Ok(maps) = fs::read_to_string(format!("/proc/{child}/maps")) else {
            continue;
        };
        for line in maps.lines().filter(|line| line.contains(LIBRARY_NAME)) {
            // Preserve spaces in paths and a kernel " (deleted)" suffix.
            if let Some(start) = line.find('/') {
                let path = Path::new(&line[start..]);
                let record = parse_mapped_extension_from_maps(child, line, path, String::new())
                    .ok_or_else(|| io::Error::other("malformed extension mapping"))?;
                mapped.insert((record.path, record.inode));
            }
        }
    }
    Ok(mapped)
}

#[test]
fn real_engine_maps_only_the_run_root_library() {
    with_engine(
        "live::real_engine_maps_only_the_run_root_library",
        |session| {
            let run = session.work.join("run");
            let mut command = launcher(session.root);
            session.isolate(&mut command);
            let mut child = command
                .args(["run", "--root"])
                .arg(session.root)
                .arg("--dir")
                .arg(&run)
                .args([
                    "--",
                    "--headless",
                    "--audio-driver",
                    "Dummy",
                    "--quit-after",
                    "100000",
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(60);
            let result = loop {
                let mapped = mapped_libraries(child.id());
                if !matches!(&mapped, Ok(rows) if rows.is_empty()) || Instant::now() >= deadline {
                    break mapped;
                }
                if let Some(status) = child.try_wait().unwrap() {
                    panic!("launcher exited before mapping the extension: {status}");
                }
                std::thread::sleep(Duration::from_millis(50));
            };
            let expected = library(&run);
            let meta = fs::metadata(&expected);
            send_signal(child.id(), Signal::TERM);
            wait_child_output_for(child, Duration::from_secs(15));
            let snapshot = meta.unwrap();
            let original = fs::metadata(library(session.root)).unwrap();
            assert_ne!(
                (snapshot.dev(), snapshot.ino()),
                (original.dev(), original.ino()),
                "the run root aliases the checkout library"
            );
            assert_eq!(
                result.unwrap(),
                BTreeSet::from([(expected.to_str().unwrap().to_owned(), snapshot.ino())])
            );
            assert!(!run.exists(), "run root was not cleaned up");
        },
    );
}
