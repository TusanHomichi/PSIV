//! Synthetic checkout, Cargo, and helper fixtures for `psiv-gate helpers` tests.

#![allow(
    dead_code,
    reason = "shared fixtures used across the helpers integration test modules"
)]

use psiv_testkit::{TempDir, scratch_dir};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::collections::BTreeMap;
use std::env;
use std::fmt::Write as _;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

pub const EXE: &str = env!("CARGO_BIN_EXE_psiv-gate");

pub const NATIVE: &str = "psiv-native-verify";
pub const SCENE: &str = "psiv-scene-loads";
pub const ORACLE: &str = "psiv-oracle";

pub const ENV_NATIVE: &str = "PSIV_NATIVE_VERIFY_BINARY";
pub const ENV_SCENE: &str = "PSIV_SCENE_LOADS_BINARY";
pub const ENV_ORACLE: &str = "PSIV_ORACLE_BINARY";

pub const MANIFEST: &str = "rust/psiv-native-verify/build-inputs.txt";

const CALL_MARKER: &str = "@@PSIV_HELPERS_CARGO_CALL@@";
const REQUEST_MARKER: &str = "@@PSIV_HELPERS_REQUEST@@";

pub fn root_string(path: &Path) -> &str {
    path.to_str().expect("test paths are UTF-8")
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        write!(hex, "{byte:02x}").expect("write to string");
    }
    hex
}

pub fn identity_for(root: &Path, names: &[String]) -> Value {
    let map: BTreeMap<String, String> = names
        .iter()
        .map(|name| {
            let bytes = fs::read(root.join(name))
                .unwrap_or_else(|error| panic!("read manifest input {name}: {error}"));
            (name.clone(), sha256_hex(&bytes))
        })
        .collect();
    serde_json::to_value(map).expect("serialize identity map")
}

pub fn write_file(path: &Path, contents: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .unwrap_or_else(|error| panic!("create {}: {error}", parent.display()));
    }
    fs::write(path, contents).unwrap_or_else(|error| panic!("write {}: {error}", path.display()));
}

pub fn write_executable(path: &Path, contents: &str) {
    write_file(path, contents.as_bytes());
    let mut permissions = fs::metadata(path).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(path, permissions)
        .unwrap_or_else(|error| panic!("chmod {}: {error}", path.display()));
}

fn sh_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

pub fn write_identity_script(
    path: &Path,
    request_log: &Path,
    response: &str,
    exit_code: i32,
) -> PathBuf {
    write_file(request_log, b"");
    let emit = if response.is_empty() {
        String::new()
    } else {
        format!("printf '%s\\n' {}\n", sh_quote(response))
    };
    let body = format!(
        "#!/bin/sh\n\
         log={log}\n\
         printf '%s\\n' {marker} >> \"$log\"\n\
         cat >> \"$log\"\n\
         printf '\\n' >> \"$log\"\n\
         {emit}\
         exit {exit_code}\n",
        log = sh_quote(root_string(request_log)),
        marker = sh_quote(REQUEST_MARKER),
        emit = emit,
    );
    write_executable(path, &body);
    path.to_path_buf()
}

pub fn write_marker_script(path: &Path, marker: &Path) -> PathBuf {
    let body = format!(
        "#!/bin/sh\nprintf 'invoked\\n' >> {marker}\nexit 0\n",
        marker = sh_quote(root_string(marker)),
    );
    write_executable(path, &body);
    path.to_path_buf()
}

pub fn identity_requests(log: &Path) -> Vec<Value> {
    if !log.exists() {
        return Vec::new();
    }
    let text = fs::read_to_string(log).expect("read identity request log");
    let mut requests = Vec::new();
    let mut current: Option<String> = None;
    for line in text.lines() {
        if line == REQUEST_MARKER {
            if let Some(chunk) = current.take() {
                requests.push(parse_request(&chunk));
            }
            current = Some(String::new());
        } else if let Some(chunk) = current.as_mut() {
            if !chunk.is_empty() {
                chunk.push('\n');
            }
            chunk.push_str(line);
        }
    }
    if let Some(chunk) = current {
        requests.push(parse_request(&chunk));
    }
    requests
}

fn parse_request(chunk: &str) -> Value {
    serde_json::from_str(chunk.trim())
        .unwrap_or_else(|error| panic!("invalid identity request {chunk:?}: {error}"))
}

pub fn assert_identity_requests(log: &Path, count: usize) {
    let requests = identity_requests(log);
    assert_eq!(
        requests.len(),
        count,
        "requests in {}: {requests:?}",
        log.display()
    );
    for request in requests {
        assert_eq!(request, json!({"operation": "identity"}));
    }
}

pub struct Fixture {
    _guard: TempDir,
    pub base: PathBuf,
    pub root: PathBuf,
    pub caller: PathBuf,
    pub bin_dir: PathBuf,
    pub logs: PathBuf,
    pub cargo_log: PathBuf,
    pub lock: PathBuf,
    pub manifest_names: Vec<String>,
    pub identity: Value,
}

impl Fixture {
    pub fn new(label: &str) -> Self {
        let guard = scratch_dir(label);
        let base = fs::canonicalize(guard.path()).expect("canonicalize scratch dir");
        let root = base.join("fixture root with space");
        let caller = base.join("caller cwd");
        let bin_dir = base.join("fake tools");
        let logs = base.join("logs");
        let locks = base.join("locks");
        for dir in [&root, &caller, &bin_dir, &logs, &locks] {
            fs::create_dir_all(dir)
                .unwrap_or_else(|error| panic!("create {}: {error}", dir.display()));
        }

        let manifest_names: Vec<String> = [
            "rust/Cargo.toml",
            "rust/psiv-compare/Cargo.toml",
            "rust/psiv-native-verify/Cargo.toml",
            "rust/psiv-native-verify/build-inputs.txt",
            "rust/psiv-native-verify/src/lib.rs",
            "rust/psiv-oracle/Cargo.toml",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        assert!(
            manifest_names.windows(2).all(|pair| pair[0] < pair[1]),
            "fixture manifest names must be sorted"
        );

        write_file(
            &root.join("rust/Cargo.toml"),
            b"[workspace]\nmembers = [\"psiv-compare\", \"psiv-native-verify\", \"psiv-oracle\"]\nresolver = \"3\"\n",
        );
        write_file(
            &root.join("rust/psiv-native-verify/Cargo.toml"),
            b"[package]\nname = \"psiv-native-verify\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        );
        write_file(
            &root.join("rust/psiv-native-verify/src/lib.rs"),
            b"pub fn fixture() {}\n",
        );
        write_file(
            &root.join("rust/psiv-compare/Cargo.toml"),
            b"[package]\nname = \"psiv-compare\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        );
        write_file(
            &root.join("rust/psiv-oracle/Cargo.toml"),
            b"[package]\nname = \"psiv-oracle\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        );
        write_file(
            &root.join(MANIFEST),
            format!("{}\n", manifest_names.join("\n")).as_bytes(),
        );
        let identity = identity_for(&root, &manifest_names);
        let cargo_log = logs.join("cargo calls.log");
        let lock = locks.join("continuation heavy.lock");
        let fixture = Self {
            _guard: guard,
            base,
            root,
            caller,
            bin_dir,
            logs,
            cargo_log,
            lock,
            manifest_names,
            identity,
        };
        fixture.install_cargo(&CargoPlan {
            build_exit: 96,
            build_stderr: "unexpected fake cargo invocation".to_owned(),
            ..CargoPlan::default()
        });
        fixture
    }

    pub fn root_arg(&self) -> &str {
        root_string(&self.root)
    }

    pub fn default_workspace(&self) -> PathBuf {
        self.root.join("rust/target")
    }

    pub fn helper_target(&self, workspace: &Path) -> PathBuf {
        workspace.join("rust-helpers")
    }

    pub fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(EXE);
        command.arg("helpers").args(args).current_dir(&self.caller);
        let mut paths = vec![self.bin_dir.clone()];
        if let Some(raw) = env::var_os("PATH") {
            paths.extend(env::split_paths(&raw));
        }
        command.env("PATH", env::join_paths(paths).expect("join test PATH"));
        for key in [
            "CARGO_TARGET_DIR",
            "CARGO_BUILD_TARGET_DIR",
            "CARGO_BUILD_TARGET",
            ENV_NATIVE,
            ENV_SCENE,
            ENV_ORACLE,
            "PSIV_HEAVY_LOCK_HELD",
            "PSIV_HEAVY_LOCK_CLASS",
            "PSIV_HEAVY_LOCK_SLOTS",
            "PSIV_CAPTURE_SLOTS",
            "PSIV_LOCK_UNITS",
            "PSIV_LOCK_PRIORITY",
            "PROJ_WAIT_DIR",
        ] {
            command.env_remove(key);
        }
        command.env("PSIV_HEAVY_LOCK", &self.lock);
        command
    }

    pub fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().expect("run psiv-gate helpers")
    }

    pub fn helpers(&self, flags: &[&str], names: &[&str]) -> Output {
        let mut args = vec!["--root", self.root_arg()];
        args.extend_from_slice(flags);
        args.extend_from_slice(names);
        self.run(&args)
    }

    pub fn write_current_identity(&self, path: &Path, request_log: &Path) -> PathBuf {
        let response = serde_json::to_string(&self.identity).expect("serialize identity");
        write_identity_script(path, request_log, &response, 0)
    }

    pub fn install_cargo(&self, plan: &CargoPlan) {
        let build_report = self.logs.join("cargo-build-report.txt");
        let clean_report = self.logs.join("cargo-clean-report.txt");
        write_report(&build_report, &plan.build_report);
        write_report(&clean_report, &plan.clean_report);

        let mut body = format!(
            "#!/bin/sh\n\
             log={log}\n\
             {{\n\
             \tprintf '%s\\n' {marker}\n\
             \tprintf 'cwd=%s\\n' \"$(pwd)\"\n\
             \tprintf '%s\\n' \"$@\"\n\
             }} >> \"$log\"\n\
             if [ \"$1\" = clean ]; then\n",
            log = sh_quote(root_string(&self.cargo_log)),
            marker = sh_quote(CALL_MARKER),
        );
        if plan.clean_exit == 0 {
            for path in &plan.clean_removes {
                writeln!(body, "  rm -f {}", sh_quote(root_string(path))).unwrap();
            }
        }
        writeln!(body, "  cat {}\n", sh_quote(root_string(&clean_report))).unwrap();
        if !plan.clean_stderr.is_empty() {
            writeln!(
                body,
                "  printf '%s\\n' {} >&2",
                sh_quote(&plan.clean_stderr)
            )
            .unwrap();
        }
        writeln!(body, "  exit {}", plan.clean_exit).unwrap();
        body.push_str("fi\nif [ \"$1\" = build ]; then\n");
        for install in &plan.installs {
            let destination = root_string(&install.destination);
            let source = root_string(&install.source);
            if install.only_if_missing {
                writeln!(
                    body,
                    "  if [ ! -e {dest} ]; then\n    mkdir -p {parent}\n    cat {source} > {dest}\n    chmod 755 {dest}\n  fi",
                    dest = sh_quote(destination),
                    parent = sh_quote(root_string(
                        install.destination.parent().expect("install destination parent")
                    )),
                    source = sh_quote(source),
                )
                .unwrap();
            } else {
                writeln!(
                    body,
                    "  mkdir -p {parent}\n  cat {source} > {dest}\n  chmod 755 {dest}",
                    parent = sh_quote(root_string(
                        install
                            .destination
                            .parent()
                            .expect("install destination parent")
                    )),
                    source = sh_quote(source),
                    dest = sh_quote(destination),
                )
                .unwrap();
            }
        }
        writeln!(body, "  cat {}", sh_quote(root_string(&build_report))).unwrap();
        if !plan.build_stderr.is_empty() {
            writeln!(
                body,
                "  printf '%s\\n' {} >&2",
                sh_quote(&plan.build_stderr)
            )
            .unwrap();
        }
        writeln!(body, "  exit {}", plan.build_exit).unwrap();
        body.push_str(
            "fi\n\
             printf 'fake cargo: unsupported subcommand %s\\n' \"$1\" >&2\n\
             exit 96\n",
        );
        write_executable(&self.bin_dir.join("cargo"), &body);
    }

    pub fn cargo_calls(&self) -> Vec<CargoCall> {
        if !self.cargo_log.exists() {
            return Vec::new();
        }
        let text = fs::read_to_string(&self.cargo_log).expect("read cargo call log");
        let mut calls = Vec::new();
        let mut current: Option<(Option<PathBuf>, Vec<String>)> = None;
        for line in text.lines() {
            if line == CALL_MARKER {
                if let Some((cwd, args)) = current.take() {
                    calls.push(CargoCall {
                        cwd: cwd.expect("logged cargo cwd"),
                        args,
                    });
                }
                current = Some((None, Vec::new()));
            } else if let Some((cwd, args)) = current.as_mut() {
                if cwd.is_none()
                    && let Some(raw) = line.strip_prefix("cwd=")
                {
                    *cwd = Some(PathBuf::from(raw));
                } else {
                    args.push(line.to_owned());
                }
            }
        }
        if let Some((cwd, args)) = current {
            calls.push(CargoCall {
                cwd: cwd.expect("logged cargo cwd"),
                args,
            });
        }
        calls
    }

    pub fn build_calls(&self) -> Vec<CargoCall> {
        self.cargo_calls()
            .into_iter()
            .filter(|call| call.subcommand() == "build")
            .collect()
    }

    pub fn clean_calls(&self) -> Vec<CargoCall> {
        self.cargo_calls()
            .into_iter()
            .filter(|call| call.subcommand() == "clean")
            .collect()
    }

    pub fn artifact_line(&self, package: &str, target: &str, executable: &Path) -> String {
        json!({
            "reason": "compiler-artifact",
            "package_id": format!(
                "path+file://{}#0.1.0",
                self.root.join("rust").join(package).display()
            ),
            "manifest_path": self.root.join("rust").join(package).join("Cargo.toml"),
            "target": {"name": target, "kind": ["bin"]},
            "profile": {"opt_level": "0", "debuginfo": 2, "test": false},
            "features": [],
            "filenames": [executable],
            "executable": executable,
            "fresh": true
        })
        .to_string()
    }
}

fn write_report(path: &Path, lines: &[String]) {
    let mut text = lines.join("\n");
    if !lines.is_empty() {
        text.push('\n');
    }
    write_file(path, text.as_bytes());
}

#[derive(Clone, Debug)]
pub struct Install {
    pub source: PathBuf,
    pub destination: PathBuf,
    pub only_if_missing: bool,
}

impl Install {
    pub fn overwrite(source: PathBuf, destination: PathBuf) -> Self {
        Self {
            source,
            destination,
            only_if_missing: false,
        }
    }

    pub fn if_missing(source: PathBuf, destination: PathBuf) -> Self {
        Self {
            source,
            destination,
            only_if_missing: true,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct CargoPlan {
    pub build_exit: i32,
    pub build_stderr: String,
    pub clean_exit: i32,
    pub clean_stderr: String,
    pub clean_removes: Vec<PathBuf>,
    pub installs: Vec<Install>,
    pub build_report: Vec<String>,
    pub clean_report: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct CargoCall {
    pub cwd: PathBuf,
    pub args: Vec<String>,
}

impl CargoCall {
    pub fn subcommand(&self) -> &str {
        self.args.first().map_or("", String::as_str)
    }

    pub fn option_value(&self, flag: &str) -> Option<PathBuf> {
        let inline = format!("{flag}=");
        let mut index = 0;
        while index < self.args.len() {
            let arg = &self.args[index];
            let raw = if arg == flag {
                let Some(value) = self.args.get(index + 1) else {
                    index += 1;
                    continue;
                };
                value.as_str()
            } else if let Some(value) = arg.strip_prefix(&inline) {
                value
            } else {
                index += 1;
                continue;
            };
            let path = PathBuf::from(raw);
            return Some(if path.is_absolute() {
                path
            } else {
                self.cwd.join(path)
            });
        }
        None
    }

    pub fn packages(&self) -> Vec<String> {
        let mut packages = Vec::new();
        let mut index = 0;
        while index < self.args.len() {
            let arg = &self.args[index];
            if (arg == "-p" || arg == "--package") && index + 1 < self.args.len() {
                packages.push(self.args[index + 1].clone());
                index += 2;
                continue;
            }
            if let Some(value) = arg.strip_prefix("--package=") {
                packages.push(value.to_owned());
            }
            index += 1;
        }
        packages
    }
}

pub fn assert_build_call(
    call: &CargoCall,
    fixture: &Fixture,
    target_dir: &Path,
    packages: &[&str],
) {
    assert_eq!(call.subcommand(), "build", "{call:?}");
    assert!(
        call.args.iter().any(|arg| arg == "--locked"),
        "missing --locked: {call:?}"
    );
    assert!(
        call.args
            .iter()
            .any(|arg| arg == "--message-format=json-render-diagnostics"),
        "missing json render diagnostics flag: {call:?}"
    );
    assert_eq!(
        call.option_value("--manifest-path"),
        Some(fixture.root.join("rust/Cargo.toml")),
        "manifest path: {call:?}"
    );
    assert_eq!(
        call.option_value("--target-dir"),
        Some(target_dir.to_path_buf()),
        "target dir: {call:?}"
    );
    assert_packages(call, packages);
}

pub fn assert_clean_call(
    call: &CargoCall,
    fixture: &Fixture,
    target_dir: &Path,
    packages: &[&str],
) {
    assert_eq!(call.subcommand(), "clean", "{call:?}");
    assert_eq!(
        call.option_value("--manifest-path"),
        Some(fixture.root.join("rust/Cargo.toml")),
        "manifest path: {call:?}"
    );
    assert_eq!(
        call.option_value("--target-dir"),
        Some(target_dir.to_path_buf()),
        "target dir: {call:?}"
    );
    assert_packages(call, packages);
}

fn assert_packages(call: &CargoCall, expected: &[&str]) {
    let mut actual = call.packages();
    let mut expected: Vec<String> = expected.iter().map(|name| (*name).to_owned()).collect();
    actual.sort();
    expected.sort();
    assert_eq!(actual, expected, "packages: {call:?}");
}

pub fn success_mapping(output: &Output) -> Value {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    let value: Value = serde_json::from_str(&stdout)
        .unwrap_or_else(|error| panic!("stdout is not one JSON object ({error}): {stdout:?}"));
    assert!(value.is_object(), "stdout is not a JSON object: {value}");
    value
}

pub fn assert_mapping(output: &Output, expected: &[(&str, &Path)]) {
    let value = success_mapping(output);
    let object = value.as_object().expect("JSON object");
    assert_eq!(object.len(), expected.len(), "mapping: {object:?}");
    for (key, path) in expected {
        let raw = object
            .get(*key)
            .unwrap_or_else(|| panic!("missing key {key} in {object:?}"))
            .as_str()
            .unwrap_or_else(|| panic!("key {key} is not a string in {object:?}"));
        let actual = Path::new(raw);
        assert!(
            actual.is_absolute(),
            "key {key} is not an absolute path: {raw:?}"
        );
        assert_eq!(actual, *path, "key {key} path mismatch: {object:?}");
    }
}

pub fn assert_refused(output: &Output, context: &str) -> String {
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_eq!(
        output.status.code(),
        Some(2),
        "{context}: stdout: {stdout}\nstderr: {stderr}"
    );
    assert!(
        !stderr.trim().is_empty(),
        "{context}: expected a diagnostic on stderr, stdout: {stdout:?}"
    );
    stderr
}

pub fn assert_no_cargo(fixture: &Fixture) {
    let calls = fixture.cargo_calls();
    assert!(calls.is_empty(), "unexpected cargo calls: {calls:?}");
}

pub fn assert_no_hold_or_build(fixture: &Fixture) {
    assert_no_cargo(fixture);
    assert!(
        !fixture.lock.exists(),
        "unexpected heavy lock file: {}",
        fixture.lock.display()
    );
    for build in [
        fixture.root.join("build"),
        fixture.caller.join("build"),
        fixture.base.join("build"),
    ] {
        assert!(
            !build.exists(),
            "unexpected build directory: {}",
            build.display()
        );
    }
}
