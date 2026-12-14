//! Run a native palette driver against a disposable, scripted field.
use super::{CAPTURE, DRIVER, OUTPUT_ENV, STUB};
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Mutex;

/// The timeout starts after admission to the Godot slot.
const TIMEOUT: &str = "180";

const SCENE: &str = r#"[gd_scene load_steps=2 format=3]

[ext_resource type="Script" path="res://stub_field.gd" id="1"]

[node name="Field" type="Node2D"]
script = ExtResource("1")
"#;

const PROJECT: &str = "[application]\nconfig/name=\"stub\"\n[rendering]\n\
renderer/rendering_method=\"gl_compatibility\"\n\
textures/canvas_textures/default_texture_filter=0\n";

/// One Godot run at a time, whatever the harness's test threads.
static RUNS: Mutex<()> = Mutex::new(());

fn root() -> PathBuf {
    psiv_testkit::repo_root()
}

pub(super) struct Run {
    pub(super) code: Option<i32>,
    pub(super) log: String,
    pub(super) output: PathBuf,
}

pub(super) struct Harness {
    godot: String,
    xvfb: PathBuf,
    scratch: psiv_testkit::TempDir,
}

impl Harness {
    /// The pinned Godot, `xvfb-run` and a stub project, or why the test skips.
    fn new() -> Result<Self, String> {
        if let Ok(class) = std::env::var("PSIV_HEAVY_LOCK_CLASS")
            && std::env::var_os("PSIV_HEAVY_LOCK_HELD").is_some()
            && !matches!(class.as_str(), "" | "exclusive" | "godot")
        {
            return Err(format!(
                "under a {class}-class heavy-lock holder, which reserved no Godot slot"
            ));
        }
        let resolved = Command::new("python3")
            .arg("tools/godot.py")
            .current_dir(root())
            .output()
            .map_err(|error| format!("no python3 to resolve Godot: {error}"))?;
        if !resolved.status.success() {
            return Err(format!(
                "no pinned Godot: {}",
                String::from_utf8_lossy(&resolved.stderr).trim()
            ));
        }
        let godot = String::from_utf8_lossy(&resolved.stdout).trim().to_owned();
        if godot.is_empty() || godot.contains('\n') {
            return Err(format!("tools/godot.py printed no single path: {godot:?}"));
        }
        let xvfb = std::env::var_os("PATH")
            .iter()
            .flat_map(std::env::split_paths)
            .map(|dir| dir.join("xvfb-run"))
            .find(|path| path.is_file())
            .ok_or("xvfb-run is not installed")?;
        let scratch = psiv_testkit::scratch_dir("palette-driver");
        let project = scratch.join("project");
        fs::create_dir_all(&project).map_err(|e| e.to_string())?;
        for (name, text) in [
            ("project.godot", PROJECT),
            ("stub_field.gd", STUB),
            ("field.tscn", SCENE),
        ] {
            fs::write(project.join(name), text).map_err(|e| e.to_string())?;
        }
        Ok(Self {
            godot,
            xvfb,
            scratch,
        })
    }

    pub(super) fn run(&self, fault: &str) -> Run {
        let _one = RUNS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let dir = self.scratch.path();
        let output = dir.join(if fault.is_empty() { "clean" } else { fault });
        fs::create_dir_all(&output).expect("output directory");
        let log_path = dir.join(format!(
            "{}.log",
            if fault.is_empty() { "clean" } else { fault }
        ));
        let log = fs::File::create(&log_path).expect("log file");
        // The bound is inside the lock: time spent queued for a slot is not
        // the driver's. `timeout` exits 124 if Godot outlives it.
        let status = Command::new("python3")
            .args(["tools/heavy_lock.py", "run", "--class", "godot", "--"])
            .args(["timeout", "--kill-after=10", TIMEOUT])
            .arg(&self.xvfb)
            .arg("-a")
            .arg(&self.godot)
            .arg("--path")
            .arg(dir.join("project"))
            .args(["--rendering-driver", "opengl3", "--audio-driver", "Dummy"])
            .args(["--fixed-fps", "60", "--quit-after", "600", "--script"])
            .arg(root().join(DRIVER))
            .current_dir(root())
            .env("PSIV_STUB_FAULT", fault)
            .env(OUTPUT_ENV, &output)
            .env("PSIV_SAVE_DIR", dir.join("saves"))
            .env("PSIV_SETTINGS", dir.join("settings.json"))
            .stdin(Stdio::null())
            .stdout(log.try_clone().expect("log handle"))
            .stderr(log)
            .status()
            .expect("start the driver");
        Run {
            code: status.code(),
            log: String::from_utf8_lossy(&fs::read(&log_path).expect("read log")).into_owned(),
            output,
        }
    }
}

pub(super) fn harness() -> Option<Harness> {
    match Harness::new() {
        Ok(harness) => Some(harness),
        Err(reason) => {
            eprintln!("skipped: {reason}");
            None
        }
    }
}

/// `fault` exits 1 (the driver's `quit(1)`, not a timeout or a crash) with
/// `message`, prints exactly `captures` and leaves no `during` viewport behind.
pub(super) fn assert_fails(fault: &str, message: &str, captures: &[&str]) {
    let Some(harness) = harness() else { return };
    let run = harness.run(fault);
    let log = &run.log;
    assert_eq!(run.code, Some(1), "{fault}: exit status\n{log}");
    assert!(log.contains(message), "{fault}: no {message:?}\n{log}");
    let printed: Vec<&str> = ["before", "during"]
        .into_iter()
        .filter(|label| log.contains(&format!("{CAPTURE} {label}")))
        .collect();
    assert_eq!(printed, captures, "{fault}: captures\n{log}");
    assert!(
        !run.output.join("during-viewport.png").exists(),
        "{fault}: a during capture followed the failure\n{log}"
    );
}
