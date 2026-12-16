//! Paired pre-step viewport and state destinations for dialogue fixtures.

use std::path::Path;

pub(super) fn write(
    dir: &Path,
    shots: impl IntoIterator<Item = (u64, String)>,
) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind, Write};

    let dir = dir.canonicalize()?;
    if dir.read_dir()?.next().transpose()?.is_some() {
        return Err(Error::new(
            ErrorKind::AlreadyExists,
            "capture directory must be empty",
        ));
    }
    let name = |label: &str, ext| {
        dir.join(format!("{label}.{ext}"))
            .into_os_string()
            .into_string()
            .map_err(|_| Error::new(ErrorKind::InvalidInput, "capture path is not UTF-8"))
    };
    let mut entries = Vec::new();
    for (tick, label) in shots {
        let shot = name(&label, "png")?;
        let state = name(&label, "json")?;
        entries.push(psiv_data::capture::ShotScheduleEntry {
            tick,
            shot,
            state: Some(state),
        });
    }
    let bytes = serde_json::to_vec_pretty(&entries)?;
    std::fs::File::create_new(dir.join("schedule.json"))?.write_all(&bytes)
}
