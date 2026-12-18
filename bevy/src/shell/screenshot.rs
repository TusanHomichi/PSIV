//! Desktop `F12` and Pause-drawer PNG screenshot capture backed by
//! [`psiv_shell::shell_hud::write_screenshot_png_atomic`] and [`psiv_pack::png`].

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;
use bevy::render::view::screenshot::{CapturedScreenshots, Screenshot, ScreenshotCaptured};
use kit_bevy_host::DisplayOutputTarget;
use psiv_shell::sfx::UiChime;
use psiv_shell::shell_hud::{take_trigger_down, write_screenshot_png_atomic};

use super::pause_drawer::ShellState;
use super::toast::{ToastState, ToastTone};
use crate::session_host::HostUpdateSet;

/// Tracks `F12` / Pause screenshot scheduling, atomic PNG writes, and outcomes.
#[derive(Resource, Debug, Clone)]
pub struct ScreenshotState {
    output_dir: PathBuf,
    seq: u32,
    suppressed: bool,
    delay_frames: u8,
    in_flight: bool,
    key_was_down: bool,
    saved_count: u64,
    last_saved: Option<PathBuf>,
    last_error: Option<String>,
}

impl ScreenshotState {
    /// Creates a screenshot capture tracker writing into `output_dir`.
    #[must_use]
    pub fn new(output_dir: PathBuf, suppressed: bool) -> Self {
        Self {
            output_dir,
            seq: 0,
            suppressed,
            delay_frames: 0,
            in_flight: false,
            key_was_down: false,
            saved_count: 0,
            last_saved: None,
            last_error: None,
        }
    }

    #[must_use]
    pub fn output_dir(&self) -> &Path {
        &self.output_dir
    }

    pub fn set_output_dir(&mut self, dir: PathBuf) {
        self.output_dir = dir;
    }

    #[must_use]
    pub const fn saved_count(&self) -> u64 {
        self.saved_count
    }

    #[must_use]
    pub fn last_saved(&self) -> Option<&Path> {
        self.last_saved.as_deref()
    }

    #[must_use]
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    #[must_use]
    pub const fn is_in_flight(&self) -> bool {
        self.in_flight
    }

    #[must_use]
    pub const fn is_suppressed(&self) -> bool {
        self.suppressed
    }

    /// Arms a capture after `delay_frames.max(1)` frames (e.g., after drawer close).
    pub fn schedule(&mut self, delay_frames: u8) {
        if !self.suppressed {
            self.delay_frames = delay_frames.max(1);
        }
    }
}

/// Converts a Bevy GPU readback [`Image`] into densely packed RGB24 bytes.
///
/// Explicitly swaps BGRA swapchain pixels (`Bgra8Unorm` / `Bgra8UnormSrgb`)
/// to RGB order and falls back to `Rgba8UnormSrgb` conversion for other formats.
///
/// # Errors
///
/// Returns an error if the image has zero dimensions, missing pixel data,
/// unsupported conversion format, or a truncated pixel buffer.
pub fn image_to_rgb24(image: &Image) -> Result<(u32, u32, Vec<u8>), String> {
    let width = image.texture_descriptor.size.width;
    let height = image.texture_descriptor.size.height;
    if width == 0 || height == 0 {
        return Err(format!("empty screenshot dimensions {width}x{height}"));
    }
    let pixel_count = usize::try_from(width)
        .ok()
        .and_then(|w| usize::try_from(height).ok().and_then(|h| w.checked_mul(h)))
        .ok_or_else(|| format!("screenshot dimensions overflow: {width}x{height}"))?;
    let expected_rgba = pixel_count
        .checked_mul(4)
        .ok_or_else(|| "screenshot buffer size overflow".to_owned())?;

    let (src, swap_br): (std::borrow::Cow<'_, [u8]>, bool) = match image.texture_descriptor.format {
        TextureFormat::Rgba8UnormSrgb | TextureFormat::Rgba8Unorm => (
            std::borrow::Cow::Borrowed(
                image
                    .data
                    .as_deref()
                    .ok_or_else(|| "screenshot image missing pixel data".to_owned())?,
            ),
            false,
        ),
        TextureFormat::Bgra8UnormSrgb | TextureFormat::Bgra8Unorm => (
            std::borrow::Cow::Borrowed(
                image
                    .data
                    .as_deref()
                    .ok_or_else(|| "screenshot image missing pixel data".to_owned())?,
            ),
            true,
        ),
        other => {
            let converted = image
                .convert(TextureFormat::Rgba8UnormSrgb)
                .ok_or_else(|| format!("unsupported screenshot pixel format: {other:?}"))?;
            let data = converted
                .data
                .ok_or_else(|| "converted screenshot missing pixel data".to_owned())?;
            (std::borrow::Cow::Owned(data), false)
        }
    };

    if src.len() < expected_rgba {
        return Err(format!(
            "truncated screenshot data: got {} bytes, expected at least {expected_rgba}",
            src.len()
        ));
    }

    let mut rgb = Vec::with_capacity(pixel_count * 3);
    let (pixels, _) = src[..expected_rgba].as_chunks::<4>();
    for px in pixels {
        if swap_br {
            rgb.extend_from_slice(&[px[2], px[1], px[0]]);
        } else {
            rgb.extend_from_slice(&[px[0], px[1], px[2]]);
        }
    }
    Ok((width, height, rgb))
}

/// Installs [`ScreenshotState`] and the `F12`/Pause screenshot capture trigger.
pub fn install_screenshot_capture(app: &mut App, output_dir: PathBuf, suppressed: bool) {
    app.insert_resource(ScreenshotState::new(output_dir, suppressed));
    app.add_systems(
        Update,
        poll_screenshot_trigger_system.after(HostUpdateSet::SyncDisplay),
    );
}

#[derive(SystemParam)]
struct ScreenshotPollInputs<'w> {
    keys: Option<Res<'w, ButtonInput<KeyCode>>>,
    captured_screenshots: Option<Res<'w, CapturedScreenshots>>,
    display_target: Option<Res<'w, DisplayOutputTarget>>,
    toast: Option<ResMut<'w, ToastState>>,
}

fn poll_screenshot_trigger_system(
    mut commands: Commands,
    mut shell: ResMut<ShellState>,
    mut state: ResMut<ScreenshotState>,
    mut inputs: ScreenshotPollInputs<'_>,
) {
    if let Some(delay) = shell.take_pending_screenshot() {
        state.schedule(delay);
    }

    let allow_f12 = !state.suppressed && shell.nav().top().is_none();
    let f12_down = inputs
        .keys
        .as_deref()
        .is_some_and(|input| input.pressed(KeyCode::F12));
    if take_trigger_down(allow_f12 && f12_down, &mut state.key_was_down) {
        state.schedule(1);
    }

    if state.delay_frames == 0 || state.in_flight {
        return;
    }
    state.delay_frames -= 1;
    if state.delay_frames > 0 {
        return;
    }

    if inputs.captured_screenshots.is_none() {
        let err = "screenshot capture unavailable without render plugin".to_owned();
        state.last_error = Some(err.clone());
        if let Some(toast) = inputs.toast.as_deref_mut() {
            toast.push(ToastTone::Warning, "Screenshot Failed", &err);
        }
        return;
    }

    let target = match inputs.display_target.as_deref() {
        Some(output) => Screenshot::image(output.image().clone()),
        None => Screenshot::primary_window(),
    };
    state.in_flight = true;
    commands.spawn(target).observe(on_screenshot_captured);
}

pub(crate) fn record_captured_image(
    image: &Image,
    state: &mut ScreenshotState,
    toast: Option<&mut ToastState>,
    audio: Option<&mut crate::audio::Output>,
) {
    state.in_flight = false;
    let unix_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());

    let result = image_to_rgb24(image).and_then(|(w, h, rgb)| {
        let png = psiv_pack::png::encode_rgb(w, h, &rgb)
            .map_err(|err| format!("PNG encode failed: {err}"))?;
        write_screenshot_png_atomic(&state.output_dir, unix_secs, &mut state.seq, &png).map_err(
            |err| {
                format!(
                    "cannot save screenshot in {}: {err}",
                    state.output_dir.display()
                )
            },
        )
    });

    match result {
        Ok((filename, full_path)) => {
            state.saved_count = state.saved_count.saturating_add(1);
            state.last_saved = Some(full_path);
            state.last_error = None;
            if !state.suppressed
                && let Some(audio) = audio
            {
                audio.play_ui_chime(UiChime::Confirm);
            }
            if let Some(toast) = toast {
                toast.push(ToastTone::Success, "Screenshot Saved", &filename);
            }
        }
        Err(err) => {
            state.last_error = Some(err.clone());
            if let Some(toast) = toast {
                toast.push(ToastTone::Warning, "Screenshot Failed", &err);
            }
        }
    }
}

fn on_screenshot_captured(
    captured: On<ScreenshotCaptured>,
    mut state: ResMut<ScreenshotState>,
    mut toast: Option<ResMut<ToastState>>,
    mut audio: Option<ResMut<crate::audio::Output>>,
) {
    record_captured_image(
        &captured.image,
        &mut state,
        toast.as_deref_mut(),
        audio.as_deref_mut(),
    );
}
