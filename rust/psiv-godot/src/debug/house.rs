//! Optional X11 root-window evidence for the house dialogue. The ordinary
//! schedule still supplies the viewport captures on both hosts.
use std::collections::BTreeSet;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use godot::classes::DisplayServer;
use godot::prelude::*;
use psiv_frame::harness::{DebugVar, ShotScheduleEntry};

use crate::debug_config;

fn desktop_requested() -> bool {
    debug_config::present(DebugVar::HouseAnswer)
        && std::env::var_os("PSIV_CAPTURE_X11").as_deref() == Some("1".as_ref())
}

fn desktop_path(shot: &str) -> Result<PathBuf, String> {
    let name = shot
        .strip_suffix(".png")
        .ok_or("expected a .png viewport path")?;
    Ok(PathBuf::from(format!("{name}-x11.png")))
}

fn fresh(paths: &mut BTreeSet<PathBuf>, path: &Path) -> Result<(), String> {
    if !path.is_absolute() || !paths.insert(path.to_owned()) {
        return Err(format!(
            "expected a distinct absolute capture path at {}",
            path.display()
        ));
    }
    match std::fs::symlink_metadata(path) {
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        _ => Err(format!(
            "expected a fresh capture path at {}",
            path.display()
        )),
    }
}

fn check_paths(entries: &[ShotScheduleEntry], desktop: bool) -> Result<(), String> {
    let mut paths = BTreeSet::new();
    for entry in entries {
        fresh(&mut paths, Path::new(&entry.shot))?;
        fresh(
            &mut paths,
            Path::new(entry.state.as_deref().ok_or("missing house state path")?),
        )?;
        if desktop {
            fresh(&mut paths, &desktop_path(&entry.shot)?)?;
        }
    }
    Ok(())
}

pub(crate) fn check_probe_captures() -> Result<(), String> {
    let selectors = debug_config::selectors();
    selectors.input_probe().map_err(|error| error.to_string())?;
    if !selectors.present(DebugVar::HouseAnswer) {
        return Ok(());
    }
    let schedule = debug_config::shot_schedule_state();
    schedule.check_input_schedule(selectors)?;
    let desktop = desktop_requested();
    if desktop
        && !DisplayServer::singleton()
            .get_name()
            .to_string()
            .eq_ignore_ascii_case("x11")
    {
        return Err("PSIV_CAPTURE_X11 requires an X11 display".into());
    }
    check_paths(
        schedule.as_slice().ok_or("missing house schedule")?,
        desktop,
    )
}

pub(super) fn write_new(path: &Path, bytes: &[u8]) -> Result<(), String> {
    std::fs::File::create_new(path)
        .and_then(|mut file| file.write_all(bytes))
        .map_err(|error| format!("{}: {error}", path.display()))
}

fn png(path: &Path, image: &Gd<godot::classes::Image>) -> Result<(), String> {
    let bytes = image.save_png_to_buffer();
    if bytes.is_empty() {
        return Err(format!("cannot encode {}", path.display()));
    }
    write_new(path, bytes.as_slice())
}

pub(super) fn capture(shot: &str, viewport: &Gd<godot::classes::Image>) -> Result<(), String> {
    png(Path::new(shot), viewport)?;
    godot_print!("debug: screenshot -> {shot} (OK)");
    if !desktop_requested() {
        return Ok(());
    }
    let path = desktop_path(shot)?;
    let display = DisplayServer::singleton();
    // The X11 backend rejects the default screen index (-1).
    let image = display
        .screen_get_image_ex()
        .screen(display.window_get_current_screen())
        .done()
        .filter(|image| !image.is_empty())
        .ok_or("cannot capture the X11 display")?;
    png(&path, &image)?;
    godot_print!("debug: X11 screenshot -> {}", path.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_shots_claim_their_own_fresh_names_before_the_first_frame() {
        let scratch = psiv_testkit::scratch_dir("house-display");
        let shot = scratch.join("prompt.png");
        let extra = scratch.join("prompt-x11.png");
        let state = scratch.join("prompt.json");
        let entry = ShotScheduleEntry {
            tick: 400,
            shot: shot.to_string_lossy().into_owned(),
            state: Some(state.to_string_lossy().into_owned()),
        };
        assert_eq!(desktop_path(&entry.shot).unwrap(), extra);
        let entries = std::slice::from_ref(&entry);
        check_paths(entries, true).unwrap();
        let mut alias = entry.clone();
        alias.state = Some(extra.to_string_lossy().into_owned());
        assert!(check_paths(&[alias], true).is_err());
        write_new(&extra, b"retained").unwrap();
        check_paths(entries, false).unwrap();
        assert!(check_paths(entries, true).is_err());
        assert!(write_new(&extra, b"replaced").is_err());
        assert_eq!(std::fs::read(extra).unwrap(), b"retained");
        assert!(!state.exists() && !shot.exists());
        write_new(&shot, b"original").unwrap();
        assert!(check_paths(entries, false).is_err());
    }
}
