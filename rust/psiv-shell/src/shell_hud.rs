//! Engine-free corner HUD rules, focus pause/mute policies, FPS rolling
//! tracker, and collision-free atomic PNG screenshot paths.

use std::ffi::OsStr;
use std::io::Write as _;
use std::path::{Path, PathBuf};

/// Environment variable overriding the desktop screenshot directory.
pub const SCREENSHOT_DIR_ENV: &str = "PSIV_SCREENSHOT_DIR";

/// Rising-edge detector for held raw keys/buttons outside engine input maps.
pub fn take_trigger_down(down: bool, was_down: &mut bool) -> bool {
    let edge = down && !*was_down;
    *was_down = down;
    edge
}

/// Returns whether simulation steps should pause while the window is unfocused.
#[must_use]
pub const fn should_pause_for_unfocus(
    unfocused: bool,
    pause_on_unfocus: bool,
    neutral: bool,
) -> bool {
    !neutral && pause_on_unfocus && unfocused
}

/// Returns whether audio should be muted for user mute or unfocused-window mute.
#[must_use]
pub const fn effective_audio_muted(
    user_muted: bool,
    unfocused: bool,
    mute_on_unfocus: bool,
    neutral: bool,
) -> bool {
    user_muted || (!neutral && mute_on_unfocus && unfocused)
}

/// Resolves where `F12` and Pause Menu screenshots are written.
#[must_use]
pub fn resolve_screenshot_dir(env_override: Option<&OsStr>, user_data_dir: &Path) -> PathBuf {
    if let Some(dir) = env_override.filter(|v| !v.is_empty()) {
        return PathBuf::from(dir);
    }
    user_data_dir.join("screenshots")
}

/// Formats a collision-free screenshot PNG filename.
#[must_use]
pub fn format_screenshot_filename(unix_secs: u64, seq: u32) -> String {
    format!("psiv-{unix_secs}-{seq:02}.png")
}

/// Reserves an unused screenshot filename under `dir` with atomic exclusive
/// creation (`create_new`), advancing `seq` past existing files so an earlier
/// screenshot is never overwritten (even across restarts within the same second).
///
/// # Errors
///
/// Returns an I/O error if `dir` cannot be accessed or 10,000 consecutive
/// filenames collide.
pub fn reserve_screenshot_path(
    dir: &Path,
    unix_secs: u64,
    seq: &mut u32,
) -> std::io::Result<(String, PathBuf)> {
    const MAX_ATTEMPTS: u32 = 10_000;
    for _ in 0..MAX_ATTEMPTS {
        *seq = seq.wrapping_add(1);
        let filename = format_screenshot_filename(unix_secs, *seq);
        let full_path = dir.join(&filename);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&full_path)
        {
            Ok(file) => {
                drop(file);
                return Ok((filename, full_path));
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        format!("exhausted screenshot filenames in {}", dir.display()),
    ))
}

struct TempFileCleanup(Option<PathBuf>);

impl Drop for TempFileCleanup {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn validate_and_ensure_screenshot_dir(dir: &Path) -> std::io::Result<()> {
    let raw = dir.as_os_str();
    if raw.is_empty() || raw.as_encoded_bytes().contains(&0) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "invalid screenshot directory path",
        ));
    }
    match std::fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!(
                        "screenshot directory {} must not be a symlink",
                        dir.display()
                    ),
                ));
            }
            if !meta.is_dir() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("screenshot directory {} is not a directory", dir.display()),
                ));
            }
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir_all(dir)?;
            let meta = std::fs::symlink_metadata(dir)?;
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!(
                        "screenshot directory {} is not a plain directory",
                        dir.display()
                    ),
                ));
            }
            Ok(())
        }
        Err(err) => Err(err),
    }
}

fn create_temp_png(dir: &Path, png_bytes: &[u8]) -> std::io::Result<PathBuf> {
    const MAX_TEMP_ATTEMPTS: u32 = 10_000;
    let pid = std::process::id();
    for attempt in 0..MAX_TEMP_ATTEMPTS {
        let tmp_path = dir.join(format!("psiv-shot-{pid}-{attempt}.tmp"));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
        {
            Ok(mut file) => {
                let mut cleanup = TempFileCleanup(Some(tmp_path.clone()));
                file.write_all(png_bytes)?;
                file.flush()?;
                file.sync_all()?;
                drop(file);
                let _ = cleanup.0.take();
                return Ok(tmp_path);
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        format!("exhausted temporary screenshot paths in {}", dir.display()),
    ))
}

/// Atomically writes `png_bytes` to an unused collision-free PNG path under
/// `dir`, refusing symlinked destination directories and never overwriting
/// existing files or symlinks.
///
/// # Errors
///
/// Returns an I/O error if `dir` is invalid/symlinked, cannot be created,
/// temp-file staging fails, or 10,000 consecutive filenames collide.
pub fn write_screenshot_png_atomic(
    dir: &Path,
    unix_secs: u64,
    seq: &mut u32,
    png_bytes: &[u8],
) -> std::io::Result<(String, PathBuf)> {
    validate_and_ensure_screenshot_dir(dir)?;
    let tmp_path = create_temp_png(dir, png_bytes)?;
    let _cleanup = TempFileCleanup(Some(tmp_path.clone()));

    const MAX_ATTEMPTS: u32 = 10_000;
    for _ in 0..MAX_ATTEMPTS {
        *seq = seq.wrapping_add(1);
        let filename = format_screenshot_filename(unix_secs, *seq);
        let dest = dir.join(&filename);
        if std::fs::symlink_metadata(&dest).is_ok() {
            continue;
        }
        match std::fs::hard_link(&tmp_path, &dest) {
            Ok(()) => return Ok((filename, dest)),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::Unsupported | std::io::ErrorKind::PermissionDenied
                ) =>
            {
                match std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&dest)
                {
                    Ok(mut file) => {
                        if let Err(write_err) = file
                            .write_all(png_bytes)
                            .and_then(|()| file.flush())
                            .and_then(|()| file.sync_all())
                        {
                            drop(file);
                            let _ = std::fs::remove_file(&dest);
                            return Err(write_err);
                        }
                        return Ok((filename, dest));
                    }
                    Err(open_err) if open_err.kind() == std::io::ErrorKind::AlreadyExists => {
                        continue;
                    }
                    Err(open_err) => return Err(open_err),
                }
            }
            Err(err) => return Err(err),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        format!("exhausted screenshot filenames in {}", dir.display()),
    ))
}

/// Smooth rolling FPS and frame-time readout refreshed once every 0.25s.
#[derive(Clone, Debug)]
pub struct FpsTracker {
    accum_s: f64,
    frames: u32,
    text: String,
}

impl Default for FpsTracker {
    fn default() -> Self {
        Self {
            accum_s: 0.0,
            frames: 0,
            text: "60 FPS · 16.7 ms".to_owned(),
        }
    }
}

impl FpsTracker {
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn reset_window(&mut self) {
        self.accum_s = 0.0;
        self.frames = 0;
    }

    pub fn tick(&mut self, delta: f64) -> &str {
        if delta > 0.0 && delta.is_finite() {
            self.accum_s += delta;
            self.frames = self.frames.saturating_add(1);
            if self.accum_s >= 0.25 && self.frames > 0 {
                let avg_dt = self.accum_s / f64::from(self.frames);
                let fps = (1.0 / avg_dt.max(1e-4)).round().clamp(1.0, 999.0);
                let ms = (avg_dt * 1_000.0).clamp(0.1, 999.9);
                self.text = format!("{fps:.0} FPS · {ms:.1} ms");
                self.accum_s = 0.0;
                self.frames = 0;
            }
        }
        &self.text
    }

    /// Ticks only while the FPS overlay is actively shown (receiving render
    /// frame delta rather than fixed simulation delta).
    pub fn tick_if_enabled(&mut self, enabled: bool, delta: f64) -> Option<&str> {
        enabled.then(|| self.tick(delta))
    }
}

/// Inputs governing which corner HUD badges are visible and what they display.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CornerHudInput<'a> {
    pub visible: bool,
    pub turbo_steps: usize,
    pub show_turbo_badge: bool,
    pub show_fps_hud: bool,
    pub fps_text: &'a str,
    pub unfocused_paused: bool,
    pub dev_enabled: bool,
    pub dev_auto_reload: bool,
}

/// Pure resolved visibility and text state for the corner shell HUD.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CornerHudSnapshot {
    pub show_turbo: bool,
    pub turbo_text: String,
    pub show_fps: bool,
    pub fps_text: String,
    pub show_paused: bool,
    pub show_dev: bool,
    pub dev_text: String,
    pub dev_auto_reload: bool,
}

impl CornerHudSnapshot {
    #[must_use]
    pub fn compute(input: CornerHudInput<'_>) -> Self {
        let show_turbo = input.visible && input.show_turbo_badge && input.turbo_steps > 1;
        let show_fps = input.visible && input.show_fps_hud;
        let show_paused = input.visible && input.unfocused_paused;
        let show_dev = input.visible && input.dev_enabled;
        Self {
            show_turbo,
            turbo_text: if show_turbo {
                format!("TURBO {}x", input.turbo_steps)
            } else {
                String::new()
            },
            show_fps,
            fps_text: if show_fps {
                input.fps_text.to_owned()
            } else {
                String::new()
            },
            show_paused,
            show_dev,
            dev_text: if show_dev {
                if input.dev_auto_reload {
                    "DEV · AUTO".to_owned()
                } else {
                    "DEV · MANUAL".to_owned()
                }
            } else {
                String::new()
            },
            dev_auto_reload: input.dev_auto_reload,
        }
    }

    #[must_use]
    pub const fn any_visible(&self) -> bool {
        self.show_turbo || self.show_fps || self.show_paused || self.show_dev
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unfocus_policies_honor_neutral_and_settings() {
        assert!(!should_pause_for_unfocus(true, true, true));
        assert!(!should_pause_for_unfocus(false, true, false));
        assert!(!should_pause_for_unfocus(true, false, false));
        assert!(should_pause_for_unfocus(true, true, false));

        assert!(effective_audio_muted(true, false, false, true));
        assert!(!effective_audio_muted(false, true, true, true));
        assert!(effective_audio_muted(false, true, true, false));
        assert!(!effective_audio_muted(false, true, false, false));
    }

    #[test]
    fn screenshot_paths_and_fps_tracker_format_cleanly() {
        let custom = resolve_screenshot_dir(Some(OsStr::new("/tmp/shots")), Path::new("/user"));
        assert_eq!(custom, PathBuf::from("/tmp/shots"));
        let empty = resolve_screenshot_dir(Some(OsStr::new("")), Path::new("/user"));
        assert_eq!(empty, PathBuf::from("/user/screenshots"));
        assert_eq!(format_screenshot_filename(1234, 7), "psiv-1234-07.png");

        let mut tracker = FpsTracker::default();
        assert_eq!(tracker.tick(1.0 / 60.0), "60 FPS · 16.7 ms");
        for _ in 0..15 {
            tracker.tick(1.0 / 60.0);
        }
        assert_eq!(tracker.tick(1.0 / 60.0), "60 FPS · 16.7 ms");
        let mut hi = FpsTracker::default();
        for _ in 0..31 {
            hi.tick(1.0 / 120.0);
        }
        assert_eq!(hi.tick(1.0 / 120.0), "120 FPS · 8.3 ms");

        // Disabled/suppressed FPS overlay ignores render deltas and preserves readout.
        assert_eq!(hi.tick_if_enabled(false, 1.0 / 30.0), None);
        for _ in 0..20 {
            assert_eq!(hi.tick_if_enabled(false, 1.0 / 30.0), None);
        }
        assert_eq!(hi.text(), "120 FPS · 8.3 ms");

        // Re-enabling after reset measures the true render frame delta cleanly.
        hi.reset_window();
        for _ in 0..9 {
            assert!(hi.tick_if_enabled(true, 1.0 / 30.0).is_some());
        }
        assert_eq!(hi.text(), "30 FPS · 33.3 ms");
    }

    #[test]
    fn reserve_screenshot_path_skips_existing_files_and_preserves_contents() {
        let dir = psiv_testkit::scratch_dir("screenshot-reserve");
        let existing = dir.join("psiv-1700000000-01.png");
        std::fs::write(&existing, b"earlier-shot").unwrap();

        let mut seq = 0;
        let (first_name, first_path) =
            reserve_screenshot_path(dir.path(), 1_700_000_000, &mut seq).unwrap();
        assert_eq!(first_name, "psiv-1700000000-02.png");
        assert_eq!(first_path, dir.join("psiv-1700000000-02.png"));
        assert_eq!(seq, 2);
        assert!(first_path.is_file());
        assert_eq!(std::fs::read(&existing).unwrap(), b"earlier-shot");

        let mut restart_seq = 0;
        let (second_name, second_path) =
            reserve_screenshot_path(dir.path(), 1_700_000_000, &mut restart_seq).unwrap();
        assert_eq!(second_name, "psiv-1700000000-03.png");
        assert_eq!(second_path, dir.join("psiv-1700000000-03.png"));
        assert_eq!(restart_seq, 3);
        assert!(second_path.is_file());
    }

    #[test]
    fn write_screenshot_png_atomic_skips_collisions_and_refuses_symlinks() {
        let scratch = psiv_testkit::scratch_dir("screenshot-atomic");
        let shots = scratch.join("shots");
        let mut seq = 0;
        let (name1, path1) =
            write_screenshot_png_atomic(&shots, 1_700_000_123, &mut seq, b"png-1").unwrap();
        assert_eq!(name1, "psiv-1700000123-01.png");
        assert_eq!(std::fs::read(&path1).unwrap(), b"png-1");

        #[cfg(unix)]
        {
            // A symlink sitting at the next candidate filename must be skipped without touching its target.
            let sentinel = scratch.join("protected-target.png");
            std::fs::write(&sentinel, b"keep-me").unwrap();
            let link_collision = shots.join("psiv-1700000123-02.png");
            std::os::unix::fs::symlink(&sentinel, &link_collision).unwrap();

            let mut restart_seq = 0;
            let (name3, path3) =
                write_screenshot_png_atomic(&shots, 1_700_000_123, &mut restart_seq, b"png-3")
                    .unwrap();
            assert_eq!(name3, "psiv-1700000123-03.png");
            assert_eq!(std::fs::read(&path3).unwrap(), b"png-3");
            assert_eq!(std::fs::read(&sentinel).unwrap(), b"keep-me");

            // Symlinked screenshot directory is refused before writing.
            let link_dir = scratch.join("shots-link");
            std::os::unix::fs::symlink(&shots, &link_dir).unwrap();
            let err = write_screenshot_png_atomic(&link_dir, 1_700_000_123, &mut restart_seq, b"x")
                .unwrap_err();
            assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
        }

        // Zero leftover `.tmp` files in screenshot dir.
        let leftover_tmp = std::fs::read_dir(&shots)
            .unwrap()
            .filter_map(Result::ok)
            .any(|e| e.file_name().to_string_lossy().ends_with(".tmp"));
        assert!(!leftover_tmp, "temp file remained in {}", shots.display());
    }

    #[test]
    fn corner_hud_snapshot_respects_visibility_settings_and_dev_mode() {
        let hidden = CornerHudSnapshot::compute(CornerHudInput {
            visible: false,
            turbo_steps: 3,
            show_turbo_badge: true,
            show_fps_hud: true,
            fps_text: "60 FPS · 16.7 ms",
            unfocused_paused: true,
            dev_enabled: true,
            dev_auto_reload: true,
        });
        assert!(!hidden.any_visible());

        let active = CornerHudSnapshot::compute(CornerHudInput {
            visible: true,
            turbo_steps: 3,
            show_turbo_badge: true,
            show_fps_hud: true,
            fps_text: "120 FPS · 8.3 ms",
            unfocused_paused: true,
            dev_enabled: true,
            dev_auto_reload: false,
        });
        assert!(active.any_visible());
        assert!(active.show_turbo);
        assert_eq!(active.turbo_text, "TURBO 3x");
        assert!(active.show_fps);
        assert_eq!(active.fps_text, "120 FPS · 8.3 ms");
        assert!(active.show_paused);
        assert!(active.show_dev);
        assert_eq!(active.dev_text, "DEV · MANUAL");
        assert!(!active.dev_auto_reload);

        let turbo_suppressed = CornerHudSnapshot::compute(CornerHudInput {
            visible: true,
            turbo_steps: 4,
            show_turbo_badge: false,
            show_fps_hud: false,
            fps_text: "60 FPS · 16.7 ms",
            unfocused_paused: false,
            dev_enabled: true,
            dev_auto_reload: true,
        });
        assert!(!turbo_suppressed.show_turbo);
        assert!(!turbo_suppressed.show_fps);
        assert!(turbo_suppressed.show_dev);
        assert_eq!(turbo_suppressed.dev_text, "DEV · AUTO");
    }
}
