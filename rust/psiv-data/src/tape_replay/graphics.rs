//! Cross-check portable observation evidence before a verifier opens files.
//! The verifier independently checks the output root and decodes each PNG.

use super::{TapeReplayReport, is_lowercase_hex};
use crate::capture::{BEVY_BACKEND_NAME, BEVY_LIVE_PLANES_PATH};
use std::path::Path;

impl TapeReplayReport {
    pub(super) fn validate_graphics(&self) -> Result<(), String> {
        // validate_observations already checked requested labels, order, state
        // equality, completed ticks, and which rows should include a file.
        let mut rows = self
            .observations
            .iter()
            .flatten()
            .filter(|row| row.capture.is_some())
            .peekable();
        if rows.peek().is_none() {
            if self.graphics.is_some() {
                return Err("unrequested graphics evidence".into());
            }
            return Ok(());
        }
        let receipt = self.graphics.as_ref().ok_or("missing graphics receipt")?;
        if receipt.backend != BEVY_BACKEND_NAME || receipt.path != BEVY_LIVE_PLANES_PATH {
            return Err("expected Bevy live-plane replay captures".into());
        }
        receipt.adapter.validate_software_vulkan()?;
        let mut records = receipt.captures.iter();
        let mut readbacks = 0;
        let mut previous = None;
        let mut output = None;
        for row in rows {
            let frame = records.next().ok_or("missing graphics capture")?;
            let tick = row.state.get("tick").and_then(serde_json::Value::as_u64);
            let shot = Path::new(&frame.shot);
            let root = shot
                .parent()
                .and_then(Path::parent)
                .ok_or("missing observations parent")?;
            let expected = root.join("observations").join(format!("{}.png", row.label));
            let state = root.join("native.json");
            if Some(frame.tick) != tick
                || !shot.is_absolute()
                || !is_lowercase_hex(&frame.rgb_sha256, 64)
                || expected.to_str() != Some(frame.shot.as_str())
                || row.capture.as_ref() != Some(&frame.shot)
                || frame.state.as_deref() != state.to_str()
                || output.is_some_and(|previous| previous != root)
            {
                return Err(format!("invalid graphics evidence for {:?}", row.label));
            }
            output = Some(root);
            let signature = (&frame.rgb_sha256, &row.capture_file_sha256);
            if let Some((tick, pixels)) = previous
                && tick == frame.tick
            {
                if pixels != signature {
                    return Err(format!("different images at shell tick {tick}"));
                }
            } else {
                readbacks += 1;
            }
            previous = Some((frame.tick, signature));
        }
        if records.next().is_some() || receipt.readbacks != readbacks {
            return Err("graphics captures or readback count disagree with observations".into());
        }
        Ok(())
    }
}
