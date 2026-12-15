//! Hermetic fake-Godot fixture built on `psiv_testkit::scratch_dir`.

use std::fs;
use std::path::{Path, PathBuf};

#[cfg(unix)]
use psiv_native_verify::godot::{GodotEnv, GodotError, GodotExecutable, resolve};
use psiv_native_verify::godot::{VERSION_FILE, VersionProbeError, VersionProbeOutput};

pub struct FakeGodotFixture {
    _scratch: psiv_testkit::TempDir,
    pub dir: PathBuf,
    pub version_file: PathBuf,
}

impl FakeGodotFixture {
    pub fn new(label: &str) -> Self {
        let scratch = psiv_testkit::scratch_dir(label);
        let dir = scratch.path().to_path_buf();
        let version_file = dir.join(VERSION_FILE);
        fs::write(&version_file, "4.7.1\n").expect("write default version file");
        Self {
            _scratch: scratch,
            dir,
            version_file,
        }
    }

    pub fn set_pinned_version(&self, text: &str) {
        fs::write(&self.version_file, text).expect("write version file");
    }

    pub fn write_file(&self, rel: &str, bytes: &[u8]) -> PathBuf {
        let path = self.dir.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent dirs");
        }
        fs::write(&path, bytes).expect("write fixture file");
        path
    }

    pub fn make_executable_placeholder(&self, rel: &str, body: &str) -> PathBuf {
        let path = self.write_file(rel, body.as_bytes());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).expect("stat fake").permissions().mode();
            fs::set_permissions(&path, fs::Permissions::from_mode(mode | 0o100))
                .expect("chmod +x fake");
        }
        path
    }

    #[cfg(unix)]
    pub fn fake_script(&self, rel: &str, output: &str, code: i32) -> PathBuf {
        let script = format!(
            "#!/bin/sh\n[ \"$1\" = --version ] || exit 9\nprintf '%s\\n' '{output}'\nexit {code}\n"
        );
        self.make_executable_placeholder(rel, &script)
    }

    #[cfg(unix)]
    pub fn resolve(&self, env: &GodotEnv) -> Result<GodotExecutable, GodotError> {
        resolve(env, &self.version_file)
    }

    #[cfg(unix)]
    pub fn assert_refused(&self, env: &GodotEnv, expected_substring: &str) {
        let err = self
            .resolve(env)
            .expect_err("expected Godot resolution to fail");
        assert!(
            err.message().contains(expected_substring),
            "expected {:?} in error {:?}",
            expected_substring,
            err.message()
        );
    }

    pub fn path_str(&self, rel: &str) -> String {
        self.dir.join(rel).to_string_lossy().into_owned()
    }
}

pub fn probe_returning(
    output: &str,
    exit_code: Option<i32>,
) -> impl FnMut(&Path) -> Result<VersionProbeOutput, VersionProbeError> + use<> {
    let stdout = output.to_owned();
    move |_| {
        Ok(VersionProbeOutput {
            exit_code,
            stdout: stdout.clone(),
            stderr: String::new(),
        })
    }
}
