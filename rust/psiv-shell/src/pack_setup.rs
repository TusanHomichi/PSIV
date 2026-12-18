//! Shared first-run setup copy, command-line ROM parsing, in-process
//! background `psiv-pack` builder, and progress/failure formatters consumed by
//! both `psiv-godot` and the native Bevy desktop launcher.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Instant;

use psiv_pack::{Rom, SECTIONS, build_pack_cancelable, default_workers, install as pack_install};

use crate::install::checkout_instructions;

/// The builder's last lines a failed build shows when it named no error.
pub const FAILURE_LINES: usize = 12;

/// The engine options whose value follows them and stays in
/// `OS.get_cmdline_args()` in a release build.
pub const VALUE_OPTIONS: [&str; 3] = ["-s", "--script", "--main-loop"];

/// What a failed build tells the player: the builder's own error (the
/// command line's `prog: error: message`, as the ROM check reports a wrong
/// file), else its last lines.
pub fn failure(lines: &[String]) -> String {
    let errors: Vec<&str> = lines
        .iter()
        .filter_map(|line| line.split_once(": error: ").map(|(_, message)| message))
        .collect();
    if errors.is_empty() {
        lines[lines.len().saturating_sub(FAILURE_LINES)..].join("\n")
    } else {
        errors.join("\n")
    }
}

/// The builder's latest progress line, `progress <done>/<total> <part>`, as
/// `(done, total, part)`.
pub fn progress(lines: &[String]) -> Option<(usize, usize, &str)> {
    lines.iter().rev().find_map(|line| {
        let rest = line.strip_prefix("progress ")?;
        let (count, part) = rest.split_once(' ').unwrap_or((rest, ""));
        let (done, total) = count.split_once('/')?;
        Some((done.parse().ok()?, total.parse().ok()?, part))
    })
}

/// Formats active pack build progress text shared across Godot and Bevy setup UIs.
#[must_use]
pub fn format_build_status(
    rom: &Path,
    cancelling: bool,
    progress_state: Option<(usize, usize, &str)>,
    elapsed_secs: u64,
) -> String {
    if cancelling {
        format!("Cancelling build... {elapsed_secs} s")
    } else {
        match progress_state {
            Some((done, total, part)) => {
                format!("Building {part} ({done} of {total})... {elapsed_secs} s")
            }
            None => format!("Building from {}... {elapsed_secs} s", rom.display()),
        }
    }
}

/// Computes `0.0..=100.0` progress percentage from the latest builder line.
#[must_use]
pub fn progress_percent(progress_state: Option<(usize, usize, &str)>) -> f32 {
    progress_state.map_or(5.0, |(done, total, _)| {
        (done as f32 / total.max(1) as f32) * 100.0
    })
}

/// The ROM named on the game's command line (`arguments` before user args, else
/// `user_arguments` after `--` / `++`).
pub fn command_line_rom(arguments: &[String], user_arguments: &[String]) -> Option<PathBuf> {
    let mut engine = arguments.iter();
    let mut positional = None;
    while let Some(argument) = engine.next() {
        if VALUE_OPTIONS.contains(&argument.as_str()) {
            engine.next();
        } else if !argument.is_empty() && !argument.starts_with('-') {
            positional = Some(argument);
            break;
        }
    }
    positional
        .or_else(|| {
            user_arguments
                .iter()
                .find(|argument| !argument.is_empty() && !argument.starts_with('-'))
        })
        .map(PathBuf::from)
}

/// What the pack setup screen says: an installed game asks for the ROM, while a
/// developer checkout gives the command that builds its pack. `overridden`
/// indicates `PSIV_RUNTIME_PACK` named `pack`.
pub fn introduction(
    pack: &Path,
    problem: Option<&str>,
    installed: bool,
    overridden: bool,
) -> String {
    let opening = match problem {
        None => "PSIV builds its graphics, sound, maps and text from a ROM image of the US \
                 Genesis release of Phantasy Star IV, which you supply. It ships none of the \
                 game's data."
            .to_owned(),
        Some(problem) => format!(
            "The game data PSIV built before can't be used ({problem}). Build it again from \
             your ROM."
        ),
    };
    if !installed {
        let named = overridden.then_some(pack);
        return format!("{opening}\n\n{}", checkout_instructions(named));
    }
    format!(
        "{opening}\n\nChoose your ROM file, or drop it on this window. PSIV checks that it is \
         the right one, then builds its data once.\n\nThe data goes to {}",
        pack.display()
    )
}

struct InProcessBuildState {
    done: bool,
    succeeded: bool,
    cancelled: bool,
    lines: Vec<String>,
}

/// An in-process background pack build running on a Rust worker thread.
pub struct InProcessBuild {
    state: Arc<Mutex<InProcessBuildState>>,
    cancel: Arc<AtomicBool>,
    started: Instant,
    rom: PathBuf,
    worker: Option<JoinHandle<()>>,
}

impl InProcessBuild {
    /// Starts building `pack` atomically from `rom` on a background thread.
    pub fn start(rom: PathBuf, pack: PathBuf) -> Self {
        Self::start_with_cancel(rom, pack, Arc::new(AtomicBool::new(false)))
    }

    /// Starts building `pack` using a caller-provided cancellation flag.
    pub fn start_with_cancel(rom: PathBuf, pack: PathBuf, cancel: Arc<AtomicBool>) -> Self {
        let state = Arc::new(Mutex::new(InProcessBuildState {
            done: false,
            succeeded: false,
            cancelled: false,
            lines: Vec::new(),
        }));
        let state_bg = Arc::clone(&state);
        let cancel_bg = Arc::clone(&cancel);
        let rom_bg = rom.clone();
        let worker = std::thread::spawn(move || {
            let outcome = if cancel_bg.load(Ordering::Relaxed) {
                Err(psiv_pack::PackError("build cancelled".into()))
            } else {
                Rom::read(&rom_bg).and_then(|rom_img| {
                    if cancel_bg.load(Ordering::Relaxed) {
                        return Err(psiv_pack::PackError("build cancelled".into()));
                    }
                    let state_prog = Arc::clone(&state_bg);
                    let cancel_inner = Arc::clone(&cancel_bg);
                    pack_install::install_atomically(&pack, |root| {
                        build_pack_cancelable(
                            &rom_img,
                            root,
                            SECTIONS,
                            default_workers(),
                            &cancel_inner,
                            |done, total, part| {
                                if let Ok(mut s) = state_prog.lock() {
                                    s.lines.push(format!("progress {done}/{total} {part}"));
                                }
                            },
                        )
                    })
                })
            };
            let was_cancelled = cancel_bg.load(Ordering::Relaxed);
            if let Ok(mut s) = state_bg.lock() {
                match outcome {
                    Ok(installed) => {
                        s.lines.extend(installed.warnings);
                        s.succeeded = true;
                        s.cancelled = false;
                    }
                    Err(error) => {
                        if was_cancelled {
                            s.cancelled = true;
                        } else {
                            s.lines.push(format!("psiv-pack: error: {error}"));
                        }
                        s.succeeded = false;
                    }
                }
                s.done = true;
            }
        });
        Self {
            state,
            cancel,
            started: Instant::now(),
            rom,
            worker: Some(worker),
        }
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelling(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    pub fn started(&self) -> Instant {
        self.started
    }

    pub fn rom(&self) -> &Path {
        &self.rom
    }

    pub fn snapshot(&self) -> (bool, bool, bool, Vec<String>) {
        self.state
            .lock()
            .map(|s| (s.done, s.succeeded, s.cancelled, s.lines.clone()))
            .unwrap_or((true, false, false, Vec::new()))
    }

    pub fn finish(mut self) -> (bool, bool, Vec<String>) {
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        let (_, succeeded, cancelled, lines) = self.snapshot();
        (succeeded, cancelled, lines)
    }
}

impl Drop for InProcessBuild {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_first_run_explains_the_rom_and_names_the_data_folder() {
        let text = introduction(Path::new("/data/runtime-pack"), None, true, false);
        assert!(text.contains("which you supply"), "{text}");
        assert!(text.contains("ships none of the game's data"), "{text}");
        assert!(text.ends_with("/data/runtime-pack"), "{text}");
    }

    #[test]
    fn a_failed_build_shows_the_builders_error_not_its_usage() {
        let lines = [
            "progress 1/9 sound",
            "psiv-pack: error: game.bin is not the US retail ROM PSIV builds from",
        ]
        .map(String::from);
        assert_eq!(
            failure(&lines),
            "game.bin is not the US retail ROM PSIV builds from"
        );
        let crash: Vec<String> = (0..20).map(|n| format!("line {n}")).collect();
        assert_eq!(failure(&crash), crash[8..].join("\n"));
    }

    #[test]
    fn a_rom_on_the_command_line_is_its_first_argument_that_is_not_a_switch() {
        let arguments = ["--verbose", "", "/roms/Game (USA).md", "/other.md"].map(String::from);
        assert_eq!(
            command_line_rom(&arguments, &[]),
            Some(PathBuf::from("/roms/Game (USA).md"))
        );
        assert_eq!(command_line_rom(&["--verbose".to_owned()], &[]), None);
        assert_eq!(command_line_rom(&[], &[]), None);
    }

    #[test]
    fn an_engine_options_value_is_never_the_rom() {
        for option in VALUE_OPTIONS {
            let arguments = [option, "value"].map(String::from);
            assert_eq!(command_line_rom(&arguments, &[]), None, "{option}");
            let arguments = [option, "value", "/roms/game.md"].map(String::from);
            assert_eq!(
                command_line_rom(&arguments, &[]),
                Some(PathBuf::from("/roms/game.md")),
                "{option}"
            );
        }
    }

    #[test]
    fn a_rom_after_the_user_argument_marker_counts() {
        let user = ["--fullscreen", "/roms/game.md"].map(String::from);
        assert_eq!(
            command_line_rom(&[], &user),
            Some(PathBuf::from("/roms/game.md"))
        );
        assert_eq!(command_line_rom(&[], &["--fullscreen".to_owned()]), None);
    }

    #[test]
    fn the_screen_follows_the_latest_progress_line() {
        let lines = [
            "progress 1/9 sound",
            "a warning",
            "progress 2/9 maps",
            "noise",
        ]
        .map(String::from);
        assert_eq!(progress(&lines), Some((2, 9, "maps")));
        let lines = ["progress", "progress x/9 maps", "progress 3/9"].map(String::from);
        assert_eq!(progress(&lines), Some((3, 9, "")));
        assert_eq!(progress(&[]), None);
    }

    #[test]
    fn build_status_and_progress_percent_cover_active_and_cancelling_states() {
        assert!((progress_percent(None) - 5.0).abs() < 1e-4);
        assert!((progress_percent(Some((3, 6, "maps"))) - 50.0).abs() < 1e-4);
        assert!((progress_percent(Some((1, 0, "maps"))) - 100.0).abs() < 1e-4);

        let rom = Path::new("/roms/psiv.md");
        assert_eq!(
            format_build_status(rom, true, Some((2, 9, "maps")), 4),
            "Cancelling build... 4 s"
        );
        assert_eq!(
            format_build_status(rom, false, Some((2, 9, "maps")), 4),
            "Building maps (2 of 9)... 4 s"
        );
        assert_eq!(
            format_build_status(rom, false, None, 1),
            "Building from /roms/psiv.md... 1 s"
        );
    }

    #[test]
    fn in_process_build_reports_missing_rom_without_panicking() {
        let scratch = psiv_testkit::scratch_dir("pack-setup-missing-rom");
        let build = InProcessBuild::start(scratch.join("missing.bin"), scratch.join("out"));
        let (succeeded, cancelled, lines) = build.finish();
        assert!(!succeeded);
        assert!(!cancelled);
        let message = failure(&lines);
        assert!(!message.is_empty(), "{lines:?}");
    }

    #[test]
    fn in_process_build_cancellation_aborts_cleanly_without_partial_pack() {
        let scratch = psiv_testkit::scratch_dir("pack-setup-cancel");
        let out = scratch.join("runtime-pack");
        let cancel = Arc::new(AtomicBool::new(true));
        let build = InProcessBuild::start_with_cancel(scratch.join("any.bin"), out.clone(), cancel);
        let (succeeded, cancelled, _lines) = build.finish();
        assert!(!succeeded);
        assert!(cancelled);
        assert!(!out.exists(), "cancelled build must leave no partial pack");
    }

    #[test]
    fn a_checkout_gets_the_command_and_no_picker_text() {
        let text = introduction(Path::new("/tmp/run-root/runtime-pack"), None, false, false);
        assert!(!text.contains("run-root"), "{text}");
        assert!(text.contains("-p psiv-pack -- /path/to/your/ROM"), "{text}");
        assert!(!text.contains("Choose your ROM file"), "{text}");
    }

    #[test]
    fn an_unusable_pack_says_why_and_asks_for_a_rebuild() {
        let text = introduction(
            Path::new("/data/runtime-pack"),
            Some("format version 4"),
            true,
            false,
        );
        assert!(text.contains("can't be used (format version 4)"), "{text}");
        assert!(text.contains("Build it again"), "{text}");
    }
}
