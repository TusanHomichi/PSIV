//! Shared hermetic real-Git checkout fixture for `run_root*` integration tests.
//!
//! Mirrors `tests/scratch_git.py` and `rust/psiv-check/tests/common/mod.rs`:
//! real `git init` with `maintenance.auto = false`, isolated `HOME` and empty
//! global/system Git config, and `psiv_testkit::scratch_dir` scratch roots.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use psiv_native_verify::run_root::{
    BuildProfile, RunRoot, RunRootError, RunRootOptions, create_run_root, library_path,
};

pub struct Checkout {
    pub _scratch: psiv_testkit::TempDir,
    pub dir: PathBuf,
    pub home: PathBuf,
    pub source: PathBuf,
    pub library: PathBuf,
    pub packs: PathBuf,
    pub pack_is_symlink: bool,
}

impl Checkout {
    pub fn new(label: &str) -> Self {
        let scratch = psiv_testkit::scratch_dir(label);
        let dir = scratch.path().to_path_buf();
        let home = dir.join("home");
        fs::create_dir_all(&home).expect("create test home");
        fs::write(home.join("gitconfig"), "").expect("create empty gitconfig");

        let source = dir.join("checkout");
        fs::create_dir_all(source.join("godot")).expect("create checkout/godot");
        let mut checkout = Self {
            _scratch: scratch,
            dir: dir.clone(),
            home,
            source: source.clone(),
            library: library_path(&source, BuildProfile::Debug),
            packs: dir.join("packs"),
            pack_is_symlink: false,
        };

        checkout.git(&["init", "-q"]);
        checkout.git(&["config", "maintenance.auto", "false"]);
        write_file(
            &checkout.source.join("godot/project.godot"),
            b"[application]\n",
        );
        write_file(
            &checkout.source.join("godot/psiv.gdextension"),
            b"[configuration]\n",
        );
        write_file(&checkout.library, b"library v1");

        for version in ["v1", "v2"] {
            write_file(
                &checkout.packs.join(version).join("manifest.json"),
                version.as_bytes(),
            );
        }
        let pack_link = checkout.source.join("runtime-pack");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(checkout.packs.join("v1"), &pack_link)
                .expect("symlink default runtime-pack");
            checkout.pack_is_symlink = true;
        }
        #[cfg(windows)]
        {
            checkout.pack_is_symlink =
                match std::os::windows::fs::symlink_dir(checkout.packs.join("v1"), &pack_link) {
                    Ok(()) => true,
                    Err(error)
                        if error.kind() == std::io::ErrorKind::PermissionDenied
                            || error.raw_os_error() == Some(1314) =>
                    {
                        write_file(&pack_link.join("manifest.json"), b"v1");
                        false
                    }
                    Err(error) => panic!("symlink default runtime-pack: {error}"),
                };
        }

        checkout
    }

    pub fn git(&self, args: &[&str]) -> String {
        let mut command = Command::new("git");
        for name in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_OBJECT_DIRECTORY",
            "GIT_COMMON_DIR",
        ] {
            command.env_remove(name);
        }
        command
            .current_dir(&self.source)
            .args(args)
            .env("HOME", &self.home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.home.join("gitconfig"))
            .env("GIT_CEILING_DIRECTORIES", &self.dir);
        let output = command.output().expect("run git");
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    pub fn options(&self) -> RunRootOptions {
        RunRootOptions::new(&self.source)
    }

    pub fn create(&self, name: &str) -> Result<RunRoot, RunRootError> {
        create_run_root(&self.dir.join(name), &self.options())
    }

    pub fn default_pack_target(&self) -> PathBuf {
        if self.pack_is_symlink {
            self.packs.join("v1")
        } else {
            self.source.join("runtime-pack")
        }
    }

    pub fn remove_default_pack(&self) {
        let pack = self.source.join("runtime-pack");
        let meta = fs::symlink_metadata(&pack).expect("inspect default runtime-pack");
        if meta.file_type().is_symlink() {
            #[cfg(windows)]
            fs::remove_file(&pack)
                .or_else(|_| fs::remove_dir(&pack))
                .expect("unlink default runtime-pack");
            #[cfg(not(windows))]
            fs::remove_file(&pack).expect("unlink default runtime-pack");
        } else if meta.is_dir() {
            fs::remove_dir_all(&pack).expect("remove default runtime-pack directory");
        } else {
            fs::remove_file(&pack).expect("remove default runtime-pack file");
        }
    }

    pub fn replace_pack_with_real_dir(&self, manifest: &str) {
        let pack = self.source.join("runtime-pack");
        if fs::symlink_metadata(&pack).is_ok() {
            self.remove_default_pack();
        }
        fs::create_dir(&pack).expect("create real runtime-pack directory");
        write_file(&pack.join("manifest.json"), manifest.as_bytes());
    }
}

pub fn write_file(path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(path, bytes).expect("write test file");
}

pub fn sorted_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .expect("read_dir")
        .map(|entry| {
            entry
                .expect("dir entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}
