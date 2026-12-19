#![cfg(unix)]
//! Port-assertion coverage closing remaining gaps from `tests/test_certify.py`
//! (including PSIV `#957`) in a separate integration test root (`#887`).
//!
//! Hermetic and zero-private-input: exercises the public CLI, real Xvfb when
//! installed on `PATH`, `PR_SET_PDEATHSIG` armed vs unarmed negative controls,
//! synthetic executables, and library dependency injection.

#[path = "../support/cargo_artifacts.rs"]
mod cargo_artifacts;
mod env_and_cli;
#[expect(dead_code, reason = "shared run-root test fixture")]
#[path = "../run_root_common/mod.rs"]
mod run_root_common;
mod workers_and_xvfb;

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use psiv_native_verify::godot::{GodotEnv, GodotExecutable, VERSION_FILE, resolve};
use psiv_native_verify::run_root::{RunRoot, create_run_root};
use psiv_pack::png::encode_rgb;

use crate::run_root_common::Checkout;

pub(crate) const BIN: &str = env!("CARGO_BIN_EXE_psiv-native-verify");

pub(crate) fn env_of(entries: &[(&str, &str)]) -> BTreeMap<String, String> {
    entries
        .iter()
        .map(|&(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
}

pub(crate) fn write_executable(path: &Path, body: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create executable parent dir");
    }
    fs::write(path, body).expect("write executable script");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod +x");
}

pub(crate) fn solid_retail_png(rgb: [u8; 3]) -> Vec<u8> {
    let mut pixels = Vec::with_capacity(320 * 224 * 3);
    for _ in 0..(320 * 224) {
        pixels.extend_from_slice(&rgb);
    }
    encode_rgb(320, 224, &pixels).expect("encode retail PNG")
}

pub(crate) fn setup_checkout_with_version(label: &str) -> Checkout {
    let checkout = Checkout::new(label);
    fs::write(checkout.source.join(VERSION_FILE), "4.7.1\n").expect("write .godot-version");
    fs::create_dir_all(checkout.source.join("rust")).expect("create rust dir");
    fs::write(checkout.source.join("rust/Cargo.toml"), "[workspace]\n").expect("write Cargo.toml");
    checkout.git(&["config", "user.name", "Test User"]);
    checkout.git(&["config", "user.email", "test@example.invalid"]);
    checkout.git(&[
        "add",
        ".godot-version",
        "godot/project.godot",
        "godot/psiv.gdextension",
        "rust/Cargo.toml",
    ]);
    checkout.git(&["commit", "-q", "-m", "init"]);
    checkout
}

pub(crate) fn setup_fake_gate(
    dir: &Path,
    slots: usize,
    log_file: &Path,
    lock_file: &Path,
) -> PathBuf {
    let bin = dir.join("bin/fake-psiv-gate");
    write_executable(
        &bin,
        &format!(
            "#!/bin/sh\n\
             set -eu\n\
             printf '%s\\n' \"$*\" >> '{log}'\n\
             if [ \"$1\" != \"lock\" ]; then\n\
               echo \"unexpected subcommand: $1\" >&2\n\
               exit 2\n\
             fi\n\
             shift\n\
             if [ \"$#\" -eq 0 ]; then\n\
               printf '%s\\n' '{lock}'\n\
               exit 0\n\
             fi\n\
             case \"$1\" in\n\
               slots)\n\
                 printf '%s\\n' '{slots}'\n\
                 exit 0\n\
                 ;;\n\
               run)\n\
                 shift\n\
                 cls=''\n\
                 req_slots='1'\n\
                 while [ \"$#\" -gt 0 ]; do\n\
                   case \"$1\" in\n\
                     --class) cls=\"$2\"; shift 2 ;;\n\
                     --slots) req_slots=\"$2\"; shift 2 ;;\n\
                     --) shift; break ;;\n\
                     *) echo \"unexpected lock run flag: $1\" >&2; exit 2 ;;\n\
                   esac\n\
                 done\n\
                 export PSIV_HEAVY_LOCK_HELD='{lock}'\n\
                 export PSIV_HEAVY_LOCK_CLASS=\"$cls\"\n\
                 export PSIV_HEAVY_LOCK_SLOTS=\"$req_slots\"\n\
                 exec \"$@\"\n\
                 ;;\n\
               *)\n\
                 echo \"unknown lock action: $1\" >&2\n\
                 exit 2\n\
                 ;;\n\
             esac\n",
            log = log_file.display(),
            lock = lock_file.display(),
            slots = slots,
        ),
    );
    bin
}

pub(crate) fn setup_fake_godot_version_only(dir: &Path) -> PathBuf {
    let bin = dir.join("bin/fake-godot");
    write_executable(
        &bin,
        "#!/bin/sh\n\
         if [ \"${1:-}\" = \"--version\" ]; then\n\
           echo '4.7.1.stable.official.synthetic'\n\
           exit 0\n\
         fi\n\
         exit 0\n",
    );
    bin
}

pub(crate) fn setup_fake_xvfb(dir: &Path) -> PathBuf {
    let bin = dir.join("bin/fake-xvfb");
    write_executable(
        &bin,
        "#!/bin/sh\n\
         set -eu\n\
         fd=''\n\
         while [ \"$#\" -gt 0 ]; do\n\
           if [ \"$1\" = '-displayfd' ]; then\n\
             fd=\"$2\"; shift 2\n\
           else\n\
             shift\n\
           fi\n\
         done\n\
         printf '88\\n' > \"/proc/self/fd/$fd\"\n\
         trap 'exit 0' TERM INT\n\
         sleep 60 &\n\
         wait $!\n",
    );
    bin
}

pub(crate) fn setup_run_root(checkout: &Checkout, projects: usize) -> RunRoot {
    create_run_root(
        &checkout.dir.join("run-root"),
        &checkout.options().with_projects(projects),
    )
    .expect("create run root")
}

pub(crate) fn resolve_fake_godot(dir: &Path, script_body: &str) -> GodotExecutable {
    let version_file = dir.join(VERSION_FILE);
    fs::write(&version_file, "4.7.1\n").expect("write .godot-version");
    let godot_bin = dir.join("bin/fake-godot");
    write_executable(&godot_bin, script_body);
    let env = GodotEnv::new().with_godot(godot_bin.to_string_lossy().as_ref());
    resolve(&env, &version_file).expect("resolve synthetic Godot")
}

#[cfg(target_os = "linux")]
pub(crate) fn process_alive(pid: u32) -> bool {
    let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    let Some((_, after_comm)) = stat.rsplit_once(')') else {
        return false;
    };
    !matches!(after_comm.split_whitespace().next(), Some("Z" | "X"))
}

#[cfg(target_os = "linux")]
pub(crate) fn wait_until_exited(pid: u32, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if !process_alive(pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    !process_alive(pid)
}

#[cfg(target_os = "linux")]
pub(crate) fn kill_quietly(pid: u32) {
    use rustix::process::{Pid, Signal, kill_process};
    if let Some(pid) = Pid::from_raw(pid as i32) {
        let _ = kill_process(pid, Signal::KILL);
    }
}
