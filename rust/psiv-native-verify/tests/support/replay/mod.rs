//! Shared Linux fixtures for the route and tape replay commands.

pub(crate) mod godot;
pub(crate) mod process;
pub(crate) mod readiness;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use psiv_gate::reservation::{Request, Reservation};
use psiv_native_verify::certification::{
    HEAVY_LOCK_CLASS_ENV, HEAVY_LOCK_HELD_ENV, HEAVY_LOCK_SLOTS_ENV,
};
use psiv_native_verify::godot::VERSION_FILE;

use crate::run_root_common::Checkout;
use crate::signal_helpers::{setup_real_gate_wrapper, write_executable};
use process::ChildCleanupGuard;
use readiness::ReadyFifo;

const TEST_GODOT_VERSION: &str = "4.7.1";
pub(crate) const LAUNCH_TIMEOUT: Duration = Duration::from_secs(30);

pub(crate) fn stage_extension(checkout: &Checkout) {
    // Stage a small executable copy of `/bin/sh` as `libpsiv_godot.so` so
    // Linux `/proc/<pid>/maps` exercises genuine path+inode binding with
    // zero Python and zero unsafe code.
    fs::copy("/bin/sh", &checkout.library).expect("stage synthetic extension executable");
    fs::set_permissions(&checkout.library, fs::Permissions::from_mode(0o755))
        .expect("chmod +x synthetic extension");
}

pub(crate) fn commit_replay_files(checkout: &Checkout, message: &str) {
    fs::write(
        checkout.source.join(VERSION_FILE),
        format!("{TEST_GODOT_VERSION}\n"),
    )
    .expect("write .godot-version");
    fs::create_dir_all(checkout.source.join("rust")).expect("create rust dir");
    fs::write(checkout.source.join("rust/Cargo.toml"), "[workspace]\n").expect("write Cargo.toml");
    fs::create_dir_all(checkout.source.join("tools/native")).expect("create tools/native");
    fs::write(
        checkout.source.join("tools/native/native_tape.gd"),
        "# synthetic driver\n",
    )
    .expect("write native_tape.gd");
    checkout.git(&["config", "user.name", "Test User"]);
    checkout.git(&["config", "user.email", "test@example.invalid"]);
    checkout.git(&[
        "add",
        VERSION_FILE,
        "godot/project.godot",
        "godot/psiv.gdextension",
        "rust/Cargo.toml",
        "tools/native/native_tape.gd",
    ]);
    checkout.git(&["commit", "-qm", message]);
}

/// Log admission requests while exercising real psiv-gate locks and ancestor evidence.
pub(crate) fn recording_gate(dir: &Path, log: &Path, lock: &Path) -> PathBuf {
    // The test runner writes a banner to stdout before entering the real
    // lock helper. Give Cargo the original stdout on fd 3 so only its JSON
    // reaches the artifact reader. The test runner can log to stderr.
    let gate = setup_real_gate_wrapper(dir);
    let bin = dir.join("bin/record-gate");
    write_executable(
        &bin,
        &format!(
            "#!/bin/sh\nset -eu\n\
             printf '%s\\n' \"$*\" >> '{log}'\n\
             if [ \"${{PSIV_HEAVY_LOCK_HELD:-}}\" = '{lock}' ]; then\n\
               printf 'NESTED %s\\n' \"${{PSIV_HEAVY_LOCK_CLASS:-}}\" >> '{log}'\n\
             fi\n\
             export PSIV_HEAVY_LOCK='{lock}'\n\
             if [ \"${{3:-}}:${{4:-}}\" = '--class:extension' ]; then\n\
               shift 5\n\
               exec '{gate}' lock run --class extension -- /bin/sh -c 'exec \"$@\" >&3 3>&-' sh \"$@\" 3>&1 1>&2\n\
             fi\n\
             exec '{gate}' \"$@\"\n",
            log = log.display(),
            lock = lock.display(),
            gate = gate.display(),
        ),
    );
    bin
}

/// Only the test supervisor owns this grant. Unlike a real handoff to a
/// client, no other process is meant to keep the grant after teardown.
pub(crate) struct FixtureReservation(Reservation);

impl FixtureReservation {
    pub(crate) fn primary_file(&self) -> &fs::File {
        self.0
            .primary_file()
            .expect("non-nested fixture reservation")
    }
}

impl Drop for FixtureReservation {
    fn drop(&mut self) {
        // A concurrent test can fork between open and close, duplicating this
        // open file description until exec. Release the primary lock now so
        // an independent exclusive probe is conclusive as soon as we return.
        self.primary_file().unlock().expect("release fixture lock");
    }
}

pub(crate) fn hold(lock_file: &Path, class: &str) -> FixtureReservation {
    let grant = Reservation::obtain_for_grant(
        lock_file,
        Request {
            class,
            slots: 1,
            priority: false,
        },
        false,
    )
    .expect("obtain real isolated test reservation");
    assert!(!grant.is_nested());
    FixtureReservation(grant)
}

/// Hold the exclusive heavy lock in a separate process until the release FIFO is written.
pub(crate) fn spawn_lock_holder(
    dir: &Path,
    real_gate: &Path,
    lock_file: &Path,
    holder_ready_fifo: &ReadyFifo,
    holder_release_fifo: &ReadyFifo,
) -> ChildCleanupGuard {
    let hold_script = dir.join("bin/hold-lock");
    write_executable(
        &hold_script,
        &format!(
            "#!/bin/sh\n\
             set -eu\n\
             printf 'held\\n' > '{ready}'\n\
             IFS= read -r _ < '{release}' || true\n",
            ready = holder_ready_fifo.path().display(),
            release = holder_release_fifo.path().display(),
        ),
    );

    ChildCleanupGuard::new(
        // Both freshly generated fixtures are shell scripts. Open them as
        // script inputs so an inherited writer in a concurrent test cannot
        // make execve fail with ETXTBSY before the waiter even starts.
        Command::new("/bin/sh")
            .arg(real_gate)
            .args(["lock", "run", "--class", "exclusive", "--", "/bin/sh"])
            .arg(&hold_script)
            .env("PSIV_HEAVY_LOCK", lock_file)
            .env_remove(HEAVY_LOCK_HELD_ENV)
            .env_remove(HEAVY_LOCK_CLASS_ENV)
            .env_remove(HEAVY_LOCK_SLOTS_ENV)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn lock holder"),
    )
}

pub(crate) fn setup_fake_xvfb_run(dir: &Path, log_file: &Path) -> PathBuf {
    let bin = dir.join("bin/fake-xvfb-run");
    write_executable(
        &bin,
        &format!(
            "#!/bin/sh\n\
             set -eu\n\
             printf '%s\\n' \"$*\" >> '{log}'\n\
             if [ \"${{1:-}}\" = '-a' ]; then\n\
               shift\n\
             fi\n\
             export DISPLAY=':99'\n\
             \"$@\"\n",
            log = log_file.display()
        ),
    );
    bin
}

pub(crate) fn setup_guard_godot(dir: &Path, godot_started: &Path) -> PathBuf {
    let guard_godot = dir.join("bin/guard-godot");
    write_executable(
        &guard_godot,
        &format!(
            "#!/bin/sh\n\
             if [ \"${{1:-}}\" = '--version' ]; then\n\
               echo '{version}.stable.official.synthetic'\n\
               exit 0\n\
             fi\n\
             printf 'ran\\n' > '{started}'\n\
             exit 99\n",
            version = TEST_GODOT_VERSION,
            started = godot_started.display(),
        ),
    );

    guard_godot
}
