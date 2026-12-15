//! Pure-Rust synthetic Godot fixture backed by the integration-test binary
//! itself (`#887`).
//!
//! A tiny POSIX `/bin/sh` stub answers `--version`, runs any test preamble
//! (such as writing partial `godot-run.log` bytes), installs `SIG_IGN` when
//! `FAKE_STUBBORN=1`, and `exec`s the integration-test binary directly with
//! stdout redirected to `/dev/null` so `libtest`'s runner banner never leaks
//! into `godot-run.log` while preserving PID and `PR_SET_PDEATHSIG`.
//!
//! To exercise genuine Linux `/proc/<pid>/maps` extension-mapping verification
//! without copying/hashing a 248 MiB test executable per test, the helper owns
//! a lightweight child process executing the staged `/bin/sh` copy at the run
//! root's `libpsiv_godot.so` (or `FAKE_CHECKOUT_LIB` in `checkout` mode, or
//! none in `none` mode), blocked on a stdin pipe that closes automatically when
//! the helper exits or is killed.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::time::{Duration, Instant};

use psiv_native_verify::sha256;
use serde_json::{Map, Value, json};

use crate::{LAUNCH_TIMEOUT, TEST_GODOT_VERSION, wait_for_file_ready, write_executable};

const HELPER_ENV: &str = "FAKE_GODOT_HELPER";
const ARGV_ENV: &str = "FAKE_GODOT_ARGV";

pub(crate) fn sh_single_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}

pub(crate) fn write_fake_godot_stub(path: &Path, version_suffix: &str, preamble: &str) -> PathBuf {
    let self_exe = std::env::current_exe().expect("current test executable");
    let self_exe_q = sh_single_quote(&self_exe.to_string_lossy());
    let version_line = format!("{TEST_GODOT_VERSION}.stable.official.{version_suffix}");
    let version_q = sh_single_quote(&version_line);
    let script = format!(
        "#!/bin/sh\n\
         set -eu\n\
         if [ \"$#\" -eq 1 ] && [ \"$1\" = '--version' ]; then\n\
           printf '%s\\n' {version_q}\n\
           exit 0\n\
         fi\n\
         {preamble}\n\
         sep=\"$(printf '\\037')\"\n\
         joined=\"$0\"\n\
         for arg in \"$@\"; do\n\
           joined=\"${{joined}}${{sep}}${{arg}}\"\n\
         done\n\
         if [ \"${{FAKE_STUBBORN:-0}}\" = '1' ]; then\n\
           trap '' TERM INT HUP\n\
         fi\n\
         export {HELPER_ENV}='1'\n\
         export {ARGV_ENV}=\"$joined\"\n\
         exec {self_exe_q} --exact fake_godot_helper --nocapture >/dev/null\n"
    );
    write_executable(path, &script);
    path.to_path_buf()
}

/// Inert synthetic Godot executable backed by the compiled test binary.
pub(crate) fn setup_fake_godot(dir: &Path) -> PathBuf {
    write_fake_godot_stub(&dir.join("bin/fake-godot"), "fake", "")
}

/// Self-helper entrypoint invoked via `exec "<self_exe>" --exact fake_godot_helper --nocapture`.
pub(crate) fn run_fake_godot_helper_if_requested() {
    if std::env::var_os(HELPER_ENV).is_none() {
        return;
    }

    let argv = decode_argv();
    let holder = resolve_map_target(&argv).map(|target| MappedLibraryHolder::spawn(&target));

    if let Some(holder_pid_file) = non_empty_env("FAKE_HOLDER_PID_FILE")
        && let Some(active) = holder.as_ref()
    {
        write_atomic(Path::new(&holder_pid_file), &format!("{}\n", active.pid()));
    }

    if let Some(godot_log) = flag_value(&argv, "--log-file") {
        let log_text = std::env::var("FAKE_GODOT_LOG_TEXT").unwrap_or_default();
        fs::write(godot_log, log_text).expect("write fake godot --log-file");
    }

    if let Some(env_dump) = non_empty_env("FAKE_ENV_DUMP") {
        let env: BTreeMap<String, String> = std::env::vars()
            .filter(|(k, _)| !matches!(k.as_str(), HELPER_ENV | ARGV_ENV))
            .collect();
        let payload = serde_json::to_string(&json!({ "argv": argv, "env": env }))
            .expect("serialize FAKE_ENV_DUMP");
        fs::write(env_dump, payload).expect("write FAKE_ENV_DUMP");
    }

    if non_empty_env("FAKE_SPAWN_UNCOOPERATIVE_CHILD").is_some() {
        let pid_file =
            PathBuf::from(std::env::var_os("FAKE_CHILD_PID_FILE").expect("FAKE_CHILD_PID_FILE"));
        let (mut child, child_pid) = spawn_sh_sleeper(&pid_file, "trap '' TERM;");
        if let Some(ready_fifo) = non_empty_env("FAKE_READY_FIFO") {
            signal_ready_fifo(Path::new(&ready_fifo), &format!("{child_pid}\n"));
        }
        child.wait().expect("wait for uncooperative child");
        if let Some(mut active) = holder {
            active.close();
        }
        std::process::exit(0);
    }

    if let Some(probe_slot) = non_empty_env("PSIV_TAPE_PROBE_SLOT") {
        let expected_probe =
            std::env::var("FAKE_EXPECT_PROBE_BYTES").unwrap_or_else(|_| "probe save".to_owned());
        let slot_index: usize = probe_slot
            .parse()
            .expect("parse PSIV_TAPE_PROBE_SLOT as usize");
        let save_dir = PathBuf::from(std::env::var_os("PSIV_SAVE_DIR").expect("PSIV_SAVE_DIR"));
        let slot_path = save_dir.join(format!("slot_{}.sram", slot_index + 1));
        let actual = fs::read(&slot_path).unwrap_or_else(|err| {
            panic!("missing probe copy at {}: {err}", slot_path.display());
        });
        assert_eq!(
            actual,
            expected_probe.as_bytes(),
            "probe copy mismatch at {}",
            slot_path.display()
        );
    }

    if let Ok(write_slot) = std::env::var("FAKE_WRITE_LIVE_SLOT") {
        let live_name =
            non_empty_env("PSIV_TAPE_PROBE_RUN_SLOT").unwrap_or_else(|| "slot_1.sram".to_owned());
        let save_dir = PathBuf::from(std::env::var_os("PSIV_SAVE_DIR").expect("PSIV_SAVE_DIR"));
        fs::write(save_dir.join(live_name), write_slot.as_bytes()).expect("write live slot");
    }

    let snap_bytes = std::env::var("FAKE_SNAPSHOT_BYTES").unwrap_or_else(|_| "slot".to_owned());
    if std::env::var("FAKE_SKIP_SNAPSHOT").as_deref() != Ok("1") {
        let snap_out = PathBuf::from(
            std::env::var_os("PSIV_TAPE_SNAPSHOT_OUT").expect("PSIV_TAPE_SNAPSHOT_OUT"),
        );
        fs::write(snap_out, snap_bytes.as_bytes()).expect("write snapshot out");
    }

    if let Some(cap_path) = non_empty_env("PSIV_TAPE_CAPTURE") {
        let mode = non_empty_env("FAKE_CAPTURE").unwrap_or_default();
        if mode != "missing" {
            fs::write(cap_path, capture_bytes(&mode)).expect("write capture");
        }
    }

    let obs_results = collect_observations();
    let cp_results = collect_checkpoints();

    if let Some(mutate_path) = non_empty_env("FAKE_MUTATE_PATH") {
        fs::write(mutate_path, b"mutated during replay").expect("mutate provenance file");
    }
    if non_empty_env("FAKE_REPLACE_LAUNCH_MANIFEST").is_some() {
        // Break a possible hard link without altering the input manifest.
        let pack = PathBuf::from(std::env::var_os("PSIV_RUNTIME_PACK").unwrap());
        let replacement = pack.join("replacement.json");
        fs::write(&replacement, b"{}").unwrap();
        fs::rename(&replacement, pack.join("manifest.json")).unwrap();
    }

    if std::env::var("FAKE_SKIP_REPORT").as_deref() != Ok("1") {
        write_report(obs_results, cp_results, snap_bytes.len());
    }

    if let Some(orphan_cmd) = non_empty_env("FAKE_ORPHAN_CMD") {
        let status = Command::new("/bin/sh")
            .args(["-c", &orphan_cmd])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("spawn detached orphan snippet");
        assert!(status.success(), "orphan spawn snippet failed: {status}");
        if let Some(orphan_pid_file) = non_empty_env("FAKE_ORPHAN_PID_FILE") {
            let path = PathBuf::from(orphan_pid_file);
            assert!(
                wait_for_file_ready(&path, LAUNCH_TIMEOUT),
                "detached orphan pid file never appeared: {}",
                path.display()
            );
        }
    }

    let grandchild = non_empty_env("FAKE_GRAND_PID_FILE").map(|grand_pid_file| {
        let path = PathBuf::from(grand_pid_file);
        let trap = if std::env::var("FAKE_STUBBORN").as_deref() == Ok("1") {
            "trap '' TERM INT HUP;"
        } else {
            ""
        };
        let (child, _pid) = spawn_sh_sleeper(&path, trap);
        child
    });

    let self_pid_line = format!("{}\n", std::process::id());
    if let Some(ready_file) = non_empty_env("FAKE_READY_FILE") {
        write_atomic(Path::new(&ready_file), &self_pid_line);
    }
    if let Some(ready_fifo) = non_empty_env("FAKE_READY_FIFO") {
        signal_ready_fifo(Path::new(&ready_fifo), &self_pid_line);
    }

    if let Some(mut child) = grandchild {
        child.wait().expect("wait for grandchild");
    }

    if non_empty_env("FAKE_HOLD_FOREVER").is_some() {
        loop {
            std::thread::sleep(Duration::from_secs(60));
        }
    }

    let hold_ms: u64 = std::env::var("FAKE_HOLD_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(250);
    if hold_ms > 0 {
        std::thread::sleep(Duration::from_millis(hold_ms));
    }

    if let Some(mut active) = holder {
        active.close();
    }

    let exit_code: i32 = std::env::var("FAKE_EXIT_CODE")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    std::process::exit(exit_code);
}

struct MappedLibraryHolder {
    child: Option<Child>,
    keepalive: Option<ChildStdin>,
}

impl MappedLibraryHolder {
    fn spawn(target: &Path) -> Self {
        use std::os::unix::process::CommandExt;

        let mut cmd = Command::new(target);
        // Nix supplies /bin/sh as BusyBox. Select the shell applet while
        // keeping the actual mapped filename under the private run root.
        cmd.arg0("sh");
        cmd.args(["-c", "printf 'mapped\\n'; IFS= read -r _ || true"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = spawn_retrying_etxtbsy(&mut cmd)
            .unwrap_or_else(|err| panic!("spawn synthetic extension {}: {err}", target.display()));
        let keepalive = child.stdin.take().expect("piped holder stdin");
        let stdout = child.stdout.take().expect("piped holder stdout");
        let mut line = String::new();
        BufReader::new(stdout)
            .read_line(&mut line)
            .unwrap_or_else(|err| panic!("read holder readiness from {}: {err}", target.display()));
        assert_eq!(
            line,
            "mapped\n",
            "synthetic extension {} exited before signaling mapped readiness",
            target.display()
        );
        Self {
            child: Some(child),
            keepalive: Some(keepalive),
        }
    }

    fn pid(&self) -> u32 {
        self.child.as_ref().expect("active holder child").id()
    }

    fn close(&mut self) {
        drop(self.keepalive.take());
        if let Some(mut child) = self.child.take() {
            let _ = child.wait();
        }
    }
}

impl Drop for MappedLibraryHolder {
    fn drop(&mut self) {
        self.close();
    }
}

fn spawn_retrying_etxtbsy(cmd: &mut Command) -> io::Result<Child> {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match cmd.spawn() {
            Ok(child) => return Ok(child),
            Err(error)
                if error.kind() == io::ErrorKind::ExecutableFileBusy
                    && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => return Err(error),
        }
    }
}

fn flag_value<'a>(argv: &'a [String], flag: &str) -> Option<&'a str> {
    argv.get(1..)
        .unwrap_or_default()
        .windows(2)
        .find(|pair| pair[0] == flag)
        .map(|pair| pair[1].as_str())
}

fn resolve_map_target(argv: &[String]) -> Option<PathBuf> {
    let mode = std::env::var("FAKE_MAP_MODE").unwrap_or_else(|_| "run_root".to_owned());
    match mode.as_str() {
        "run_root" => {
            let project = flag_value(argv, "--path")?;
            let root = Path::new(project).parent()?;
            Some(root.join("rust/target/debug/libpsiv_godot.so"))
        }
        "checkout" => {
            let lib = std::env::var_os("FAKE_CHECKOUT_LIB")
                .expect("FAKE_CHECKOUT_LIB required when FAKE_MAP_MODE=checkout");
            Some(PathBuf::from(lib))
        }
        "none" => None,
        other => panic!("unknown FAKE_MAP_MODE: {other}"),
    }
}

fn signal_ready_fifo(path: &Path, payload: &str) {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap_or_else(|err| panic!("open ready fifo {}: {err}", path.display()));
    file.write_all(payload.as_bytes())
        .unwrap_or_else(|err| panic!("write ready fifo {}: {err}", path.display()));
}

fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

fn decode_argv() -> Vec<String> {
    let Some(raw) = std::env::var_os(ARGV_ENV) else {
        return Vec::new();
    };
    raw.as_bytes()
        .split(|&b| b == 0x1f)
        .map(|slice| String::from_utf8_lossy(slice).into_owned())
        .collect()
}

fn write_atomic(path: &Path, text: &str) {
    let mut tmp = path.as_os_str().to_os_string();
    tmp.push(".tmp");
    let tmp_path = PathBuf::from(tmp);
    fs::write(&tmp_path, text).expect("write atomic temp file");
    fs::rename(&tmp_path, path).expect("rename atomic temp file");
}

fn spawn_sh_sleeper(pid_file: &Path, trap_prefix: &str) -> (Child, u32) {
    let script = format!(
        "{trap_prefix} printf '%s\\n' \"$$\" > \"$1.tmp\"; mv \"$1.tmp\" \"$1\"; \
         printf '%s\\n' \"$$\"; exec >/dev/null; while true; do sleep 60; done"
    );
    let mut child = Command::new("/bin/sh")
        .args(["-c", &script, "_"])
        .arg(pid_file)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn sleeper child");
    let stdout = child.stdout.take().expect("piped sleeper stdout");
    let mut line = String::new();
    BufReader::new(stdout)
        .read_line(&mut line)
        .expect("read sleeper ready pid");
    let pid: u32 = line
        .trim()
        .parse()
        .unwrap_or_else(|err| panic!("parse sleeper pid {line:?}: {err}"));
    (child, pid)
}

fn capture_bytes(mode: &str) -> Vec<u8> {
    match mode {
        "invalid" => b"not-a-png".to_vec(),
        "no-iend" => {
            let mut png = capture_bytes("valid");
            png.truncate(png.len() - 12);
            png
        }
        "wrong-size" => psiv_pack::png::encode_rgb(1, 1, &[1, 2, 3]).unwrap(),
        _ => psiv_pack::png::encode_rgb(1280, 800, &vec![64; 1280 * 800 * 3]).unwrap(),
    }
}

fn collect_observations() -> Vec<Value> {
    let Some(obs_file) = non_empty_env("PSIV_TAPE_OBSERVATIONS") else {
        return Vec::new();
    };
    let obs_dir = PathBuf::from(
        std::env::var_os("PSIV_TAPE_OBSERVATION_DIR").expect("PSIV_TAPE_OBSERVATION_DIR"),
    );
    let text = fs::read_to_string(obs_file).expect("read PSIV_TAPE_OBSERVATIONS");
    let reqs: Vec<Value> = serde_json::from_str(&text).expect("parse PSIV_TAPE_OBSERVATIONS");
    let mut out = Vec::with_capacity(reqs.len());
    for req in reqs {
        let label = req["label"].as_str().expect("observation label");
        let mut item = Map::new();
        item.insert("label".to_owned(), Value::String(label.to_owned()));
        item.insert("frame".to_owned(), req["frame"].clone());
        item.insert("state".to_owned(), json!({ "map": 19, "cell": [12, 34] }));
        if req.get("capture").and_then(Value::as_bool) == Some(true) {
            let img = obs_dir.join(format!("{label}.png"));
            let mode = non_empty_env("FAKE_OBSERVATION").unwrap_or_default();
            let data = capture_bytes(&mode);
            if mode == "link" {
                let target = obs_dir.join("other.png");
                fs::write(&target, &data).unwrap();
                std::os::unix::fs::symlink(target, &img).unwrap();
            } else {
                fs::write(&img, &data).expect("write observation png");
            }
            item.insert(
                "capture".to_owned(),
                Value::String(img.to_string_lossy().into_owned()),
            );
            item.insert(
                "capture_file_sha256".to_owned(),
                Value::String(sha256(&data)),
            );
        }
        out.push(Value::Object(item));
    }
    out
}

fn collect_checkpoints() -> Vec<Value> {
    let Some(cp_file) = non_empty_env("PSIV_TAPE_CHECKPOINTS") else {
        return Vec::new();
    };
    let text = fs::read_to_string(cp_file).expect("read PSIV_TAPE_CHECKPOINTS");
    let specs: Vec<Value> = serde_json::from_str(&text).expect("parse PSIV_TAPE_CHECKPOINTS");
    specs
        .into_iter()
        .map(|spec| {
            json!({
                "frame": spec["frame"],
                "label": spec["label"],
                "match": true,
                "snapshot_sha256": non_empty_env("FAKE_CHECKPOINT_HASH").unwrap_or_else(||
                    sha256(&fs::read(spec["expect_save"].as_str().unwrap()).unwrap())) ,
            })
        })
        .collect()
}

fn write_report(obs_results: Vec<Value>, cp_results: Vec<Value>, snapshot_size: usize) {
    let report_path =
        PathBuf::from(std::env::var_os("PSIV_TAPE_REPORT").expect("PSIV_TAPE_REPORT"));
    if let Ok(raw_report) = std::env::var("FAKE_RAW_REPORT") {
        fs::write(report_path, raw_report).expect("write FAKE_RAW_REPORT");
        return;
    }

    let mut report = Map::new();
    let result = std::env::var("FAKE_REPORT_RESULT").unwrap_or_else(|_| "pass".to_owned());
    report.insert("result".to_owned(), Value::String(result));
    let declared = 100_000;
    if non_empty_env("PSIV_TAPE_SOURCE_SAVE").is_some() {
        let tape = fs::read_to_string(non_empty_env("PSIV_TAPE_FILE").unwrap()).unwrap();
        let hash = tape
            .lines()
            .nth(1)
            .unwrap()
            .strip_prefix("start save ")
            .unwrap();
        report.insert("start_kind".into(), json!("save"));
        report.insert("source_fnv_hex".into(), json!(hash));
    } else {
        report.insert("start_kind".into(), json!("new-game"));
        report.insert("source_fnv_hex".into(), json!(""));
    }
    let frames = non_empty_env("PSIV_TAPE_STOP_AT").map(|text| text.parse::<u64>().unwrap());
    let consumed = frames.unwrap_or(declared);
    report.insert("frames_declared".into(), json!(declared.to_string()));
    if let Some(limit) = frames {
        report.insert("frames_limit".into(), json!(limit));
    }
    report.insert("frames_consumed".into(), json!(consumed));
    report.insert("post_stop_session_frames".into(), json!(consumed));
    report.insert("snapshot_bytes".into(), json!(snapshot_size));
    report.insert("endpoint".into(), json!({"map":19.0,"cell":[12.0,34.0]}));
    if let Some(drop) = non_empty_env("PSIV_TAPE_DROP_AT") {
        report.insert("dropped_pad_at".into(), json!(drop.parse::<i64>().unwrap()));
    }
    if let Some(path) = non_empty_env("PSIV_TAPE_CAPTURE") {
        match non_empty_env("FAKE_CAPTURE").as_deref() {
            Some("wrong-path") => {
                report.insert("capture".into(), json!("other.png"));
            }
            Some("missing-report") => {}
            _ => {
                report.insert("capture".into(), json!(path));
            }
        }
    }
    if let Some(raw) = non_empty_env("FAKE_REPORT_OVERRIDE") {
        let overrides: Map<String, Value> = serde_json::from_str(&raw).unwrap();
        report.extend(overrides);
    }
    if non_empty_env("PSIV_TAPE_SOURCE_SAVE").is_some() {
        report.insert(
            "source_hash_verified_before_copy".to_owned(),
            Value::Bool(true),
        );
        report.insert("source_copied".to_owned(), Value::Bool(true));
    }
    if let Some(acks_raw) = non_empty_env("FAKE_CAMP_SAVE_ACKS") {
        let acks: Value = serde_json::from_str(&acks_raw).expect("parse FAKE_CAMP_SAVE_ACKS");
        report.insert("camp_save_acks".to_owned(), acks);
    }
    if !obs_results.is_empty() {
        report.insert("observations".to_owned(), Value::Array(obs_results));
    }
    if !cp_results.is_empty() {
        report.insert("checkpoints".to_owned(), Value::Array(cp_results));
    }
    if let Some(samples_raw) = non_empty_env("FAKE_RSS_SAMPLES") {
        let samples: Value = serde_json::from_str(&samples_raw).expect("parse FAKE_RSS_SAMPLES");
        report.insert("rss_samples".to_owned(), samples);
    }
    if let Some(probes_raw) = non_empty_env("FAKE_RSS_PROBES") {
        let probes: Value = serde_json::from_str(&probes_raw).expect("parse FAKE_RSS_PROBES");
        report.insert("rss_probes".to_owned(), probes);
    }
    let encoded = serde_json::to_string(&Value::Object(report)).expect("serialize native report");
    fs::write(report_path, encoded).expect("write PSIV_TAPE_REPORT");
}
