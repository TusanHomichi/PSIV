//! Minimal top-left corner HUD (Turbo badge, FPS/frame-time pill, Unfocus
//! PAUSED badge), window focus pause/mute policies, and `F12` PNG screenshots.
//!
//! All HUD visuals, focus policies, and screenshot hotkeys stay completely
//! bypassed when `SettingsStore::is_verification_neutral()` is true.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use godot::classes::control::MouseFilter;
use godot::classes::notify::CanvasItemNotification;
use godot::classes::{
    CanvasLayer, HBoxContainer, ICanvasLayer, Label, MarginContainer, Os, PanelContainer,
};
use godot::global::HorizontalAlignment;
use godot::obj::Singleton;
use godot::prelude::*;

use crate::Field;
use crate::shell_ui::{
    BORDER_FOCUS, BORDER_GLASS, GLASS_SURFACE, LAYER_HUD, TEXT_CYAN, TEXT_GOLD, TEXT_WHITE,
    ToastTone, UiChime, compact_card, glass_box, scaled_border_width, scaled_font, scaled_radius,
    styled_label_aligned, ui_scale_factor,
};

const SCREENSHOT_DIR_ENV: &str = "PSIV_SCREENSHOT_DIR";

/// Rising-edge detector for held raw keys/buttons outside Godot `InputMap`.
pub(crate) fn take_trigger_down(down: bool, was_down: &mut bool) -> bool {
    let edge = down && !*was_down;
    *was_down = down;
    edge
}

/// Returns whether simulation steps should pause while the window is unfocused.
pub(crate) const fn should_pause_for_unfocus(
    unfocused: bool,
    pause_on_unfocus: bool,
    neutral: bool,
) -> bool {
    !neutral && pause_on_unfocus && unfocused
}

/// Returns whether audio should be muted for user mute or unfocused-window mute.
pub(crate) const fn effective_audio_muted(
    user_muted: bool,
    unfocused: bool,
    mute_on_unfocus: bool,
    neutral: bool,
) -> bool {
    user_muted || (!neutral && mute_on_unfocus && unfocused)
}

/// Resolves where `F12` and Pause Menu screenshots are written.
pub(crate) fn resolve_screenshot_dir(
    env_override: Option<&OsStr>,
    user_data_dir: &Path,
) -> PathBuf {
    if let Some(dir) = env_override.filter(|v| !v.is_empty()) {
        return PathBuf::from(dir);
    }
    user_data_dir.join("screenshots")
}

/// Formats a collision-free screenshot PNG filename.
pub(crate) fn format_screenshot_filename(unix_secs: u64, seq: u32) -> String {
    format!("psiv-{unix_secs}-{seq:02}.png")
}

/// Reserves an unused screenshot filename under `dir` with atomic exclusive
/// creation (`create_new`), advancing `seq` past existing files so an earlier
/// screenshot is never overwritten (even across restarts within the same second).
pub(crate) fn reserve_screenshot_path(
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

/// Smooth rolling FPS and frame-time readout refreshed once every 0.25s.
#[derive(Clone, Debug)]
pub(crate) struct FpsTracker {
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
    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    pub(crate) fn reset_window(&mut self) {
        self.accum_s = 0.0;
        self.frames = 0;
    }

    pub(crate) fn tick(&mut self, delta: f64) -> &str {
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
    /// frame delta from `CanvasLayer::process` rather than fixed physics delta).
    pub(crate) fn tick_if_enabled(&mut self, enabled: bool, delta: f64) -> Option<&str> {
        enabled.then(|| self.tick(delta))
    }
}

/// Grouped shell runtime tracking flags stored on `Field`.
#[derive(Default)]
pub(crate) struct ShellRuntimeState {
    pub(crate) window_unfocused: bool,
    pub(crate) pause_key_down: bool,
    pub(crate) screenshot_key_down: bool,
    pub(crate) overlay_close_grace: u8,
    pub(crate) pending_screenshot_frames: u8,
    pub(crate) screenshot_seq: u32,
}

#[derive(GodotClass)]
#[class(base=CanvasLayer, no_init)]
pub(crate) struct ShellHud {
    base: Base<CanvasLayer>,
    root_margin: Option<Gd<MarginContainer>>,
    row: Option<Gd<HBoxContainer>>,
    turbo_card: Option<Gd<PanelContainer>>,
    turbo_label: Option<Gd<Label>>,
    fps_card: Option<Gd<PanelContainer>>,
    fps_label: Option<Gd<Label>>,
    paused_card: Option<Gd<PanelContainer>>,
    paused_label: Option<Gd<Label>>,
    fps_tracker: FpsTracker,
    fps_enabled: bool,
    last_turbo: usize,
    last_fps_text: String,
    ui_scale_pct: u8,
    last_applied_scale: f32,
}

impl ShellHud {
    pub(crate) fn create() -> Gd<Self> {
        Gd::from_init_fn(|base| Self {
            base,
            root_margin: None,
            row: None,
            turbo_card: None,
            turbo_label: None,
            fps_card: None,
            fps_label: None,
            paused_card: None,
            paused_label: None,
            fps_tracker: FpsTracker::default(),
            fps_enabled: false,
            last_turbo: 0,
            last_fps_text: String::new(),
            ui_scale_pct: 100,
            last_applied_scale: 0.0,
        })
    }

    pub(crate) fn set_ui_scale_pct(&mut self, ui_scale_pct: u8) {
        if self.ui_scale_pct != ui_scale_pct {
            self.ui_scale_pct = ui_scale_pct;
            self.apply_scale_if_needed();
        }
    }

    fn apply_scale_if_needed(&mut self) {
        let vp_h = self
            .base()
            .get_viewport()
            .map_or(800.0, |vp| vp.get_visible_rect().size.y);
        let scale = ui_scale_factor(vp_h, self.ui_scale_pct);
        if (scale - self.last_applied_scale).abs() <= 1e-3 {
            return;
        }
        self.last_applied_scale = scale;
        let font_sz = scaled_font(12, scale);
        let pad_x = 10.0 * scale;
        let pad_y = 4.0 * scale;
        let bw = scaled_border_width(1, scale);
        let radius = scaled_radius(6.0, scale);
        if let Some(margin) = self.root_margin.as_mut() {
            margin.add_theme_constant_override("margin_left", (18.0 * scale).round() as i32);
            margin.add_theme_constant_override("margin_top", (14.0 * scale).round() as i32);
        }
        if let Some(row) = self.row.as_mut() {
            row.add_theme_constant_override("separation", (8.0 * scale).round() as i32);
        }
        for label in [
            self.turbo_label.as_mut(),
            self.fps_label.as_mut(),
            self.paused_label.as_mut(),
        ]
        .into_iter()
        .flatten()
        {
            label.add_theme_font_size_override("font_size", font_sz);
        }
        for (card, border) in [
            (self.turbo_card.as_mut(), TEXT_CYAN),
            (self.fps_card.as_mut(), BORDER_GLASS),
            (self.paused_card.as_mut(), BORDER_FOCUS),
        ] {
            if let Some(card) = card {
                card.add_theme_stylebox_override(
                    "panel",
                    &glass_box(GLASS_SURFACE, border, bw, radius, pad_x, pad_y),
                );
            }
        }
    }

    fn refresh_fps_label(&mut self) {
        let text = self.fps_tracker.text();
        if self.last_fps_text != text
            && let Some(label) = self.fps_label.as_mut()
        {
            self.last_fps_text.clear();
            self.last_fps_text.push_str(text);
            label.set_text(text);
        }
    }

    pub(crate) fn sync(
        &mut self,
        visible: bool,
        turbo_steps: usize,
        show_fps_hud: bool,
        unfocused_paused: bool,
        ui_scale_pct: u8,
    ) {
        self.ui_scale_pct = ui_scale_pct;
        let show_turbo = visible && turbo_steps > 1;
        let show_fps = visible && show_fps_hud;
        let show_paused = visible && unfocused_paused;
        if show_fps && !self.fps_enabled {
            self.fps_tracker.reset_window();
        }
        self.fps_enabled = show_fps;
        let any = show_turbo || show_fps || show_paused;
        if let Some(root) = self.root_margin.as_mut() {
            root.set_visible(any);
        }
        if !any {
            return;
        }
        self.apply_scale_if_needed();
        if let Some(card) = self.turbo_card.as_mut() {
            card.set_visible(show_turbo);
        }
        if show_turbo
            && self.last_turbo != turbo_steps
            && let Some(label) = self.turbo_label.as_mut()
        {
            self.last_turbo = turbo_steps;
            label.set_text(&format!("TURBO {turbo_steps}x"));
        }
        if let Some(card) = self.fps_card.as_mut() {
            card.set_visible(show_fps);
        }
        if show_fps {
            self.refresh_fps_label();
        }
        if let Some(card) = self.paused_card.as_mut() {
            card.set_visible(show_paused);
        }
    }
}

#[godot_api]
impl ICanvasLayer for ShellHud {
    fn ready(&mut self) {
        self.base_mut().set_layer(LAYER_HUD);
        let vp_h = self
            .base()
            .get_viewport()
            .map_or(800.0, |vp| vp.get_visible_rect().size.y);
        let scale = ui_scale_factor(vp_h, 100);
        let font_sz = scaled_font(12, scale);

        let mut margin = MarginContainer::new_alloc();
        margin.set_mouse_filter(MouseFilter::IGNORE);
        margin.add_theme_constant_override("margin_left", 18);
        margin.add_theme_constant_override("margin_top", 14);
        margin.set_visible(false);

        let mut row = HBoxContainer::new_alloc();
        row.set_mouse_filter(MouseFilter::IGNORE);
        row.add_theme_constant_override("separation", 8);

        let mut turbo_label = styled_label_aligned(
            "TURBO 2x",
            font_sz,
            TEXT_CYAN,
            false,
            HorizontalAlignment::LEFT,
        );
        turbo_label.set_mouse_filter(MouseFilter::IGNORE);
        let mut turbo_card = compact_card(&turbo_label, 10.0, 4.0, TEXT_CYAN);
        turbo_card.set_mouse_filter(MouseFilter::IGNORE);
        turbo_card.set_visible(false);
        row.add_child(&turbo_card);

        let mut fps_label = styled_label_aligned(
            "60 FPS · 16.7 ms",
            font_sz,
            TEXT_WHITE,
            false,
            HorizontalAlignment::LEFT,
        );
        fps_label.set_mouse_filter(MouseFilter::IGNORE);
        let mut fps_card = compact_card(&fps_label, 10.0, 4.0, BORDER_GLASS);
        fps_card.set_mouse_filter(MouseFilter::IGNORE);
        fps_card.set_visible(false);
        row.add_child(&fps_card);

        let mut paused_label = styled_label_aligned(
            "PAUSED",
            font_sz,
            TEXT_GOLD,
            false,
            HorizontalAlignment::LEFT,
        );
        paused_label.set_mouse_filter(MouseFilter::IGNORE);
        let mut paused_card = compact_card(&paused_label, 10.0, 4.0, BORDER_FOCUS);
        paused_card.set_mouse_filter(MouseFilter::IGNORE);
        paused_card.set_visible(false);
        row.add_child(&paused_card);

        margin.add_child(&row);
        self.base_mut().add_child(&margin);

        self.root_margin = Some(margin);
        self.row = Some(row);
        self.turbo_card = Some(turbo_card);
        self.turbo_label = Some(turbo_label);
        self.fps_card = Some(fps_card);
        self.fps_label = Some(fps_label);
        self.paused_card = Some(paused_card);
        self.paused_label = Some(paused_label);
        self.apply_scale_if_needed();
    }

    fn process(&mut self, delta: f64) {
        if self
            .fps_tracker
            .tick_if_enabled(self.fps_enabled, delta)
            .is_some()
        {
            self.refresh_fps_label();
        }
    }
}

impl Field {
    /// Updates unfocused-window pause/mute state from Godot focus notifications.
    pub(crate) fn handle_window_notification(&mut self, what: CanvasItemNotification) {
        let next_unfocused = match what {
            CanvasItemNotification::APPLICATION_FOCUS_OUT
            | CanvasItemNotification::WM_WINDOW_FOCUS_OUT => true,
            CanvasItemNotification::APPLICATION_FOCUS_IN
            | CanvasItemNotification::WM_WINDOW_FOCUS_IN => false,
            _ => return,
        };
        if self.shell_state.window_unfocused == next_unfocused {
            return;
        }
        self.shell_state.window_unfocused = next_unfocused;
        let neutral = self.settings_store.is_verification_neutral();
        let mute_on_unfocus = self.settings_store.settings().audio.mute_on_unfocus;
        let muted = effective_audio_muted(false, next_unfocused, mute_on_unfocus, neutral);
        if let Some(audio) = self.audio.as_mut() {
            audio.set_unfocus_muted(muted);
        }
    }

    pub(crate) fn schedule_screenshot(&mut self, delay_frames: u8) {
        self.shell_state.pending_screenshot_frames = delay_frames.max(1);
    }

    pub(crate) fn capture_screenshot_now(&mut self) {
        let Some(vp) = self.base().get_viewport() else {
            return;
        };
        let Some(tex) = vp.get_texture() else {
            return;
        };
        let Some(img) = tex.get_image() else {
            return;
        };
        let env_dir = std::env::var_os(SCREENSHOT_DIR_ENV);
        let user_dir = PathBuf::from(Os::singleton().get_user_data_dir().to_string());
        let dir = resolve_screenshot_dir(env_dir.as_deref(), &user_dir);
        if let Err(err) = std::fs::create_dir_all(&dir) {
            self.show_toast(
                ToastTone::Warning,
                "Screenshot Failed",
                &format!("Cannot create {}: {err}", dir.display()),
            );
            return;
        }
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let (filename, full_path) =
            match reserve_screenshot_path(&dir, secs, &mut self.shell_state.screenshot_seq) {
                Ok(reserved) => reserved,
                Err(err) => {
                    self.show_toast(
                        ToastTone::Warning,
                        "Screenshot Failed",
                        &format!("Cannot reserve screenshot in {}: {err}", dir.display()),
                    );
                    return;
                }
            };
        let gpath = GString::from(full_path.to_string_lossy().as_ref());
        let err = img.save_png(&gpath);
        if err == godot::global::Error::OK {
            if !self.settings_store.is_verification_neutral()
                && let Some(audio) = self.audio.as_mut()
            {
                audio.play_ui_chime(UiChime::Confirm);
            }
            self.show_toast(ToastTone::Success, "Screenshot Saved", &filename);
        } else {
            let _ = std::fs::remove_file(&full_path);
            self.show_toast(
                ToastTone::Warning,
                "Screenshot Failed",
                &format!("Godot save_png error: {err:?}"),
            );
        }
    }

    pub(crate) fn sync_shell_hud(&mut self, overlay_blocking: bool) {
        let neutral = self.settings_store.is_verification_neutral();
        if neutral {
            if let Some(hud) = self.shell_hud.as_mut() {
                hud.bind_mut().sync(false, 1, false, false, 100);
            }
            return;
        }
        let ui_scale_pct = self.settings_store.settings().graphics.ui_scale_pct;
        let gp = &self.settings_store.settings().gameplay;
        let show_fps = gp.show_fps_hud;
        let show_turbo = gp.show_turbo_badge;
        let pause_unfocused = should_pause_for_unfocus(
            self.shell_state.window_unfocused,
            gp.pause_on_unfocus,
            false,
        );
        let turbo_steps = if show_turbo { self.turbo_steps() } else { 1 };
        let visible = !overlay_blocking;
        if let Some(hud) = self.shell_hud.as_mut() {
            hud.bind_mut().sync(
                visible,
                turbo_steps,
                show_fps,
                pause_unfocused,
                ui_scale_pct,
            );
        }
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
}
