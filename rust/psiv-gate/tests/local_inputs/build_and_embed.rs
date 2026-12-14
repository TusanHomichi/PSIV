//! Build command, synthetic Cargo target isolation, embed audit, and CLI tests.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::ffi::OsString;
use std::fs::{self, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, UNIX_EPOCH};

use psiv_gate::admission::{HEAVY_LOCK_NAME, numbered_path};
use psiv_gate::local_inputs::{
    BuildOptions, CARGO_TARGET, ENTRIES, EXIT_OK, EXIT_REFUSED, Entry, LinkOptions, ROM_NAME,
    USED_FILE, build_with_lock_options, link_with, run_cli_in, snapshot, snapshot_trees,
};
use psiv_testkit::{TempDir, repo_root, scratch_dir};
use regex::Regex;
use serde_json::Value;

use super::support::{
    BuildCommandFixture, Builds, EXE, ScratchRepo, TIMEOUT, assert_unlocked, clean_lock_env, git,
    init_scratch_git, set_mtime, write_poison_heavy_lock,
};

// ---------------------------------------------------------------------------
// BuildCommandCase
// ---------------------------------------------------------------------------

#[test]
fn build_command_runs_in_snapshot_under_worktrees_heavy_lock() {
    let fx = BuildCommandFixture::new("li-build-cmd");
    let ready = fx.repo.root.join("cargo-ready");
    let release = fx.repo.root.join("cargo-release");
    let expected_lock = fs::canonicalize(&fx.repo.main)
        .unwrap()
        .join("build")
        .join(HEAVY_LOCK_NAME);

    let opts = BuildOptions {
        heavy_lock_env: Some(None),
        extra_env: fx.base_env(&[
            ("PSIV_FAKE_CARGO_NEST_BIN", Some(OsString::from(EXE))),
            (
                "PSIV_FAKE_CARGO_READY",
                Some(ready.as_os_str().to_os_string()),
            ),
            (
                "PSIV_FAKE_CARGO_WAIT_FOR",
                Some(release.as_os_str().to_os_string()),
            ),
        ]),
        ..BuildOptions::default()
    };

    let tree = fx.tree.clone();
    let source = fx.source.clone();
    let output = fx.output.clone();
    let worker = thread::spawn(move || {
        for entry in ENTRIES {
            build_with_lock_options(entry, &tree, &source, &output, &opts).unwrap();
        }
    });

    let deadline = Instant::now() + TIMEOUT;
    while !ready.exists() {
        assert!(Instant::now() < deadline, "fake cargo never started");
        thread::sleep(Duration::from_millis(10));
    }

    // While the pack command runs in the non-git snapshot, the main checkout's
    // shared heavy lock is actively held in shared (`build`) mode with its class file.
    let probe = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&expected_lock)
        .unwrap();
    assert!(
        matches!(probe.try_lock(), Err(TryLockError::WouldBlock)),
        "heavy lock must be held while build command is running"
    );
    {
        let shared_probe = OpenOptions::new().read(true).open(&expected_lock).unwrap();
        shared_probe
            .try_lock_shared()
            .expect("build-class heavy lock must use shared flock on main lock file");
    }
    let class0 = numbered_path(&expected_lock, "class", 0);
    let class_probe = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&class0)
        .unwrap();
    assert!(
        matches!(class_probe.try_lock(), Err(TryLockError::WouldBlock)),
        "build-class reservation must hold its class file"
    );
    assert_eq!(fs::read_to_string(&class0).unwrap().trim(), "none build");
    drop(probe);
    drop(class_probe);

    fs::write(&release, "go").unwrap();
    worker.join().unwrap();

    // After return, the heavy lock and its class reservation are released.
    assert_unlocked(&expected_lock);
    assert_unlocked(&class0);
    assert!(
        !fx.poison_marker.exists(),
        "candidate tools/heavy_lock.py must never be executed"
    );

    let rom = fx.source.join(ROM_NAME).to_string_lossy().into_owned();
    let output_s = fx.output.to_string_lossy().into_owned();
    let expected_lock_s = expected_lock.to_string_lossy().into_owned();
    let target = fx.source.join(CARGO_TARGET).to_string_lossy().into_owned();
    assert_eq!(
        PathBuf::from(fx.recorded("cwd").trim()),
        fs::canonicalize(&fx.source).unwrap()
    );
    assert_eq!(fx.recorded("heavy_lock"), expected_lock_s);
    assert_eq!(fx.recorded("held"), expected_lock_s);
    assert_eq!(fx.recorded("class"), "build");
    assert_eq!(fx.recorded("slots"), "0");
    assert_eq!(fx.recorded("cargo_target"), target);
    assert!(Path::new(&target).starts_with(&fx.source));
    assert_eq!(
        fx.recorded_argv(),
        vec![
            "run",
            "--release",
            "--locked",
            "--quiet",
            "--manifest-path",
            "rust/Cargo.toml",
            "-p",
            "psiv-pack",
            "--",
            rom.as_str(),
            output_s.as_str(),
        ]
    );
    // Child tree retains the build-class grant even from the non-git snapshot.
    assert_eq!(fx.recorded("nest_build"), "ok");
    assert_eq!(fx.recorded("nest_python_rc"), "2");
    assert!(
        fx.recorded("nest_python_err")
            .contains("build-class holder"),
        "stderr: {}",
        fx.recorded("nest_python_err")
    );

    // A second linked worktree with its own non-git snapshot resolves to the
    // exact same shared heavy lock under the main checkout.
    let second = fx.repo.worktree("second");
    write_poison_heavy_lock(&second, &fx.poison_marker);
    let source2 = fx.repo.root.join("source-two");
    fs::create_dir(&source2).unwrap();
    let _ = fs::remove_dir_all(&fx.record_dir);
    let opts2 = BuildOptions {
        heavy_lock_env: Some(None),
        extra_env: fx.base_env(&[]),
        ..BuildOptions::default()
    };
    build_with_lock_options(&ENTRIES[0], &second, &source2, &fx.output, &opts2).unwrap();
    assert_eq!(fx.recorded("heavy_lock"), expected_lock_s);
    assert_eq!(fx.recorded("held"), expected_lock_s);
    assert!(!fx.poison_marker.exists());
    assert_unlocked(&expected_lock);
}

#[test]
fn build_command_override_keeps_naming_callers_lock_from_snapshot() {
    let fx = BuildCommandFixture::new("li-build-override");
    let caller = fx.repo.root.join("caller");
    fs::create_dir(&caller).unwrap();
    let canonical_root = fs::canonicalize(&fx.repo.root).unwrap();
    let canonical_caller = fs::canonicalize(&caller).unwrap();
    let abs_override = fx.repo.root.join("elsewhere/heavy.lock");
    let abs_expected = canonical_root
        .join("elsewhere/heavy.lock")
        .to_string_lossy()
        .into_owned();
    let rel_expected = canonical_caller
        .join("custom.lock")
        .to_string_lossy()
        .into_owned();

    for (override_val, expected) in [
        (abs_override.as_os_str().to_os_string(), abs_expected),
        (OsString::from("custom.lock"), rel_expected),
    ] {
        let _ = fs::remove_dir_all(&fx.record_dir);
        let opts = BuildOptions {
            caller_cwd: Some(caller.clone()),
            heavy_lock_env: Some(Some(override_val)),
            extra_env: fx.base_env(&[]),
            ..BuildOptions::default()
        };
        for entry in ENTRIES {
            build_with_lock_options(entry, &fx.tree, &fx.source, &fx.output, &opts).unwrap();
        }
        assert_eq!(fx.recorded("heavy_lock"), expected);
        assert_eq!(fx.recorded("held"), expected);
        assert_eq!(fx.recorded("class"), "build");
        assert!(!fx.poison_marker.exists());
        assert_unlocked(Path::new(&expected));
    }
}

// ---------------------------------------------------------------------------
// CargoTargetCase (synthetic zero-dep Cargo workspace; no private/local inputs)
// ---------------------------------------------------------------------------

struct CargoTargetFixture {
    _dir: TempDir,
    root: PathBuf,
    repo: PathBuf,
    lib_rs: PathBuf,
    runtime_rs: PathBuf,
    entry: &'static Entry,
}

impl CargoTargetFixture {
    fn new(label: &str) -> Self {
        let dir = scratch_dir(label);
        let root = dir.path().to_path_buf();
        let repo = root.join("repo");
        let rust = repo.join("rust");

        for crate_name in ["psiv-core", "psiv-data", "psiv-pack", "psiv-runtime"] {
            fs::create_dir_all(rust.join(crate_name).join("src")).unwrap();
        }
        fs::create_dir_all(repo.join("oracle/fixtures")).unwrap();
        fs::write(repo.join("oracle/fixtures/receipt.json"), "{}\n").unwrap();

        fs::write(
            rust.join("Cargo.toml"),
            "[workspace]\nmembers = [\"psiv-core\", \"psiv-data\", \"psiv-pack\", \"psiv-runtime\"]\nresolver = \"2\"\n",
        )
        .unwrap();
        fs::write(
            rust.join("psiv-core/Cargo.toml"),
            "[package]\nname = \"psiv-core\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        fs::write(
            rust.join("psiv-core/src/lib.rs"),
            "pub const CORE: u8 = 1;\n",
        )
        .unwrap();
        fs::write(
            rust.join("psiv-data/Cargo.toml"),
            "[package]\nname = \"psiv-data\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        let lib_rs = rust.join("psiv-data/src/lib.rs");
        fs::write(&lib_rs, "pub const REVISION: &str = \"a\";\n").unwrap();
        fs::write(
            rust.join("psiv-runtime/Cargo.toml"),
            "[package]\nname = \"psiv-runtime\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\npsiv-data = { path = \"../psiv-data\" }\n",
        )
        .unwrap();
        let runtime_rs = rust.join("psiv-runtime/src/lib.rs");
        fs::write(&runtime_rs, "pub use psiv_data::REVISION;\n").unwrap();
        fs::write(
            rust.join("psiv-pack/Cargo.toml"),
            "[package]\nname = \"psiv-pack\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\npsiv-runtime = { path = \"../psiv-runtime\" }\n",
        )
        .unwrap();
        fs::write(
            rust.join("psiv-pack/src/main.rs"),
            "fn main() {\n    let out = std::env::args().nth(2).unwrap();\n    std::fs::create_dir_all(&out).unwrap();\n    std::fs::write(format!(\"{out}/revision\"), psiv_runtime::REVISION).unwrap();\n}\n",
        )
        .unwrap();

        let lockfile = Command::new("cargo")
            .args([
                "generate-lockfile",
                "--offline",
                "--manifest-path",
                rust.join("Cargo.toml").to_str().unwrap(),
            ])
            .output()
            .expect("cargo generate-lockfile");
        assert!(
            lockfile.status.success(),
            "cargo generate-lockfile failed: {}",
            String::from_utf8_lossy(&lockfile.stderr)
        );

        init_scratch_git(&repo);
        // Plant a poison candidate heavy_lock.py to prove real Cargo builds ignore it.
        fs::create_dir(repo.join("tools")).unwrap();
        fs::write(
            repo.join("tools/heavy_lock.py"),
            "import sys; sys.exit(99)\n",
        )
        .unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "a"]);

        let entry = ENTRIES.iter().find(|e| e.name == "runtime-pack").unwrap();
        Self {
            _dir: dir,
            root,
            repo,
            lib_rs,
            runtime_rs,
            entry,
        }
    }

    fn take_snapshot(&self, revision: &str) -> PathBuf {
        if revision != "a" {
            fs::write(
                &self.lib_rs,
                format!("pub const REVISION: &str = \"{revision}\";\n"),
            )
            .unwrap();
            git(&self.repo, &["commit", "-q", "-am", revision]);
        }
        let trees = self.entry.trees_at(&self.repo).unwrap();
        let source = self.root.join(format!("source-{revision}"));
        let ids = snapshot_trees(self.entry, &self.repo, &trees).unwrap();
        snapshot(
            &self.repo,
            &ids,
            &self.repo.join("oracle/fixtures/receipt.json"),
            &source,
        )
        .unwrap();
        source
    }

    fn build_both(&self, cargo_target: PathBuf) -> BTreeMap<String, String> {
        let sources: Vec<(&str, PathBuf)> = ["a", "b"]
            .into_iter()
            .map(|rev| (rev, self.take_snapshot(rev)))
            .collect();
        let mut extra_env = clean_lock_env();
        extra_env.push((OsString::from("RUSTC_WRAPPER"), Some(OsString::new())));
        let opts = BuildOptions {
            cargo_target,
            heavy_lock_env: Some(None),
            extra_env,
            ..BuildOptions::default()
        };
        let mut built = BTreeMap::new();
        for (rev, source) in sources {
            let output = self.root.join(format!("pack-{rev}"));
            build_with_lock_options(self.entry, &self.repo, &source, &output, &opts).unwrap();
            built.insert(
                rev.to_owned(),
                fs::read_to_string(output.join("revision")).unwrap(),
            );
        }
        built
    }
}

#[test]
fn cargo_target_changing_only_runtime_rebuilds_cached_pack() {
    let fx = CargoTargetFixture::new("li-cargo-runtime");
    fs::write(fx.repo.join(ROM_NAME), b"synthetic").unwrap();
    let mut extra_env = clean_lock_env();
    extra_env.push((OsString::from("RUSTC_WRAPPER"), Some(OsString::new())));
    let build_opts = BuildOptions {
        heavy_lock_env: Some(None),
        extra_env,
        ..BuildOptions::default()
    };
    let link_opts = LinkOptions {
        build_options: build_opts.clone(),
        reporter: Some(Arc::new(|_| {})),
        ..LinkOptions::default()
    };

    for expected in ["a", "b"] {
        if expected == "b" {
            fs::write(&fx.runtime_rs, "pub const REVISION: &str = \"b\";\n").unwrap();
            git(&fx.repo, &["commit", "-qam", "edit only the runtime"]);
        }
        let worktree = fx.root.join(expected);
        git(
            &fx.repo,
            &[
                "worktree",
                "add",
                "--detach",
                worktree.to_str().unwrap(),
                "HEAD",
            ],
        );
        link_with(&worktree, &link_opts, |e, w, s, o| {
            build_with_lock_options(e, w, s, o, &build_opts)
        })
        .unwrap();
        assert_eq!(
            fs::read_to_string(worktree.join("runtime-pack/revision")).unwrap(),
            expected
        );
    }
}

#[test]
fn cargo_target_each_pack_comes_from_its_own_revision() {
    let fx = CargoTargetFixture::new("li-cargo-isolated");
    let built = fx.build_both(PathBuf::from(CARGO_TARGET));
    assert_eq!(
        built,
        BTreeMap::from([
            ("a".to_owned(), "a".to_owned()),
            ("b".to_owned(), "b".to_owned()),
        ])
    );
}

#[test]
fn cargo_target_negative_control_shared_target_builds_wrong_revision() {
    let fx = CargoTargetFixture::new("li-cargo-shared");
    let shared = fx.root.join("shared-target");
    let built = fx.build_both(shared);
    assert_eq!(
        built,
        BTreeMap::from([
            ("a".to_owned(), "a".to_owned()),
            ("b".to_owned(), "a".to_owned()),
        ])
    );
}

// ---------------------------------------------------------------------------
// EmbedCase (reads only tracked Rust source files and Cargo metadata)
// ---------------------------------------------------------------------------

fn strip_cfg_test(text: &str) -> String {
    let cfg_re = Regex::new(r"^\s*#\[cfg\(test\)\]\s*$").unwrap();
    let skip_re = Regex::new(r"^\s*(#\[|//|$)").unwrap();
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if cfg_re.is_match(lines[i]) {
            i += 1;
            while i < lines.len() && skip_re.is_match(lines[i]) {
                i += 1;
            }
            if i < lines.len() {
                if lines[i].trim_end().ends_with(';') {
                    i += 1;
                } else {
                    let mut depth = lines[i].matches('{').count() as isize
                        - lines[i].matches('}').count() as isize;
                    i += 1;
                    while i < lines.len() && depth > 0 {
                        depth += lines[i].matches('{').count() as isize
                            - lines[i].matches('}').count() as isize;
                        i += 1;
                    }
                }
            }
            continue;
        }
        out.push(lines[i]);
        i += 1;
    }
    out.join("\n")
}

fn production_files(crate_dir: &Path) -> Vec<(PathBuf, String)> {
    let mod_re = Regex::new(
        r#"(?:#\[path\s*=\s*"([^"]+)"\]\s*)?(?:pub(?:\([^)]*\))?\s+)?mod\s+([A-Za-z0-9_]+)\s*;"#,
    )
    .unwrap();
    let src = crate_dir.join("src");
    let mut queue = VecDeque::new();
    for entry in [src.join("lib.rs"), src.join("main.rs")] {
        if entry.is_file() {
            queue.push_back(entry);
        }
    }
    let mut seen = BTreeSet::new();
    let mut result = Vec::new();
    while let Some(path) = queue.pop_front() {
        if !seen.insert(path.clone()) || !path.is_file() {
            continue;
        }
        let text = strip_cfg_test(&fs::read_to_string(&path).unwrap());
        let file_name = path.file_name().unwrap().to_str().unwrap();
        let base = if matches!(file_name, "lib.rs" | "main.rs" | "mod.rs") {
            path.parent().unwrap().to_path_buf()
        } else {
            path.with_extension("")
        };
        for caps in mod_re.captures_iter(&text) {
            if let Some(explicit) = caps.get(1) {
                queue.push_back(path.parent().unwrap().join(explicit.as_str()));
            } else {
                let name = caps.get(2).unwrap().as_str();
                let cand = base.join(format!("{name}.rs"));
                if cand.is_file() {
                    queue.push_back(cand);
                } else {
                    queue.push_back(base.join(name).join("mod.rs"));
                }
            }
        }
        result.push((path, text));
    }
    result
}

fn find_unkeyed_embeds(root: &Path, crates: &[String], keyed: &[&str]) -> Vec<String> {
    let include_re = Regex::new(r#"include_(?:str|bytes)!\(\s*"([^"]+)""#).unwrap();
    let root_canon = fs::canonicalize(root).unwrap();
    let mut found = Vec::new();
    for crate_rel in crates {
        for (path, text) in production_files(&root.join(crate_rel)) {
            for caps in include_re.captures_iter(&text) {
                let target = caps.get(1).unwrap().as_str();
                let resolved = fs::canonicalize(path.parent().unwrap().join(target)).unwrap();
                let relative = resolved
                    .strip_prefix(&root_canon)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                let is_keyed = keyed.iter().any(|&k| {
                    relative == k
                        || relative
                            .strip_prefix(k)
                            .is_some_and(|rest| rest.starts_with('/'))
                });
                if !is_keyed {
                    let rel_path = path
                        .strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/");
                    found.push(format!("{rel_path}: {target}"));
                }
            }
        }
    }
    found
}

#[test]
fn embed_every_embedded_file_is_keyed() {
    let root = repo_root();
    let pack = ENTRIES.iter().find(|e| e.name == "runtime-pack").unwrap();

    let output = Command::new("cargo")
        .args([
            "metadata",
            "--offline",
            "--locked",
            "--format-version",
            "1",
            "--no-deps",
            "--manifest-path",
            "rust/Cargo.toml",
        ])
        .current_dir(&root)
        .output()
        .expect("cargo metadata");
    assert!(
        output.status.success(),
        "cargo metadata failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let metadata: Value = serde_json::from_slice(&output.stdout).unwrap();
    let mut packages: HashMap<PathBuf, &Value> = HashMap::new();
    for pkg in metadata["packages"].as_array().unwrap() {
        let manifest = PathBuf::from(pkg["manifest_path"].as_str().unwrap());
        let dir = fs::canonicalize(manifest.parent().unwrap()).unwrap();
        packages.insert(dir, pkg);
    }

    let mut pending = vec![fs::canonicalize(root.join("rust/psiv-pack")).unwrap()];
    let mut reached = BTreeSet::new();
    while let Some(path) = pending.pop() {
        if !reached.insert(path.clone()) {
            continue;
        }
        for dep in packages[&path]["dependencies"].as_array().unwrap() {
            if dep["kind"].as_str() == Some("dev") {
                continue;
            }
            if let Some(dep_path) = dep["path"].as_str() {
                pending.push(fs::canonicalize(dep_path).unwrap());
            }
        }
    }

    let root_canon = fs::canonicalize(&root).unwrap();
    let crates: Vec<String> = reached
        .into_iter()
        .map(|p| {
            p.strip_prefix(&root_canon)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/")
        })
        .collect();
    let expected_crates: Vec<String> = pack
        .trees
        .iter()
        .copied()
        .filter(|t| t.starts_with("rust/") && !t.ends_with(".toml") && !t.ends_with(".lock"))
        .map(str::to_owned)
        .collect();
    assert_eq!(crates, expected_crates);
    assert_eq!(
        find_unkeyed_embeds(&root, &crates, pack.trees),
        Vec::<String>::new()
    );
}

#[test]
fn embed_negative_control_unkeyed_embed_is_named() {
    let dir = scratch_dir("li-embed-neg");
    let root = dir.path();
    fs::create_dir_all(root.join("rust/psiv-pack/src")).unwrap();
    fs::create_dir_all(root.join("docs")).unwrap();
    fs::write(root.join("docs/a.md"), "x\n").unwrap();
    fs::write(
        root.join("rust/psiv-pack/src/lib.rs"),
        "const A: &str = include_str!(\"../../../docs/a.md\");\n\
         const B: &[u8] = include_bytes!(\n    \"lib.rs\");\n\
         #[cfg(test)]\nmod tests {\n\
             const T: &str = include_str!(\"../../../docs/a.md\");\n}\n",
    )
    .unwrap();

    assert_eq!(
        find_unkeyed_embeds(root, &["rust/psiv-pack".to_owned()], &["rust/psiv-pack"]),
        vec!["rust/psiv-pack/src/lib.rs: ../../../docs/a.md"]
    );
}

// ---------------------------------------------------------------------------
// CLI subcommand tests
// ---------------------------------------------------------------------------

#[test]
fn cli_link_and_prune_subcommands_and_error_handling() {
    let repo = ScratchRepo::new("li-cli-api");
    let worktree = repo.worktree("first");
    let builds = Builds::new();

    // --help
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = run_cli_in(
        &worktree,
        &["--help".to_owned()],
        &LinkOptions::default(),
        |e, w, s, o| builds.run(e, w, s, o),
        &mut out,
        &mut err,
    );
    assert_eq!(code, EXIT_OK);
    assert!(String::from_utf8_lossy(&out).contains("link"));
    assert!(String::from_utf8_lossy(&out).contains("prune"));

    // unknown subcommand -> exit 2
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = run_cli_in(
        &worktree,
        &["bogus".to_owned()],
        &LinkOptions::default(),
        |e, w, s, o| builds.run(e, w, s, o),
        &mut out,
        &mut err,
    );
    assert_eq!(code, EXIT_REFUSED);
    assert!(String::from_utf8_lossy(&err).contains("unknown command"));

    // link -> exit 0
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = run_cli_in(
        &worktree,
        &["link".to_owned()],
        &LinkOptions::default(),
        |e, w, s, o| builds.run(e, w, s, o),
        &mut out,
        &mut err,
    );
    assert_eq!(code, EXIT_OK, "stderr: {}", String::from_utf8_lossy(&err));
    assert!(String::from_utf8_lossy(&out).contains("local inputs: reference: linked"));

    // age the built entry and prune via CLI -> exit 0
    let entry = repo.entry_of(&worktree, "runtime-pack");
    set_mtime(&entry.join(USED_FILE), UNIX_EPOCH);
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = run_cli_in(
        &worktree,
        &["prune".to_owned()],
        &LinkOptions::default(),
        |e, w, s, o| builds.run(e, w, s, o),
        &mut out,
        &mut err,
    );
    assert_eq!(code, EXIT_OK, "stderr: {}", String::from_utf8_lossy(&err));
    assert!(String::from_utf8_lossy(&out).contains("local inputs: removed"));
    assert!(fs::symlink_metadata(&entry).is_err());
}
