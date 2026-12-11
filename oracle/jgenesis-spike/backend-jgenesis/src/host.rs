//! Headless implementations of jgenesis's frontend traits.

use std::collections::HashMap;
use std::convert::Infallible;
use std::fmt;

use jgenesis_common::frontend::{
    AudioOutput, Color, FrameSize, FrameTiming, InputPoller, RenderFrameOptions, Renderer,
    SaveWriter,
};
use oracle_kit::Frame;

/// Copies each rendered frame into an `oracle_kit::Frame`.
pub struct FrameSink<'a>(pub &'a mut Frame);

impl Renderer for FrameSink<'_> {
    type Err = Infallible;

    fn render_frame(
        &mut self,
        frame_buffer: &[Color],
        frame_size: FrameSize,
        _frame_timing: FrameTiming,
        _options: RenderFrameOptions,
    ) -> Result<(), Infallible> {
        let len = frame_size.len() as usize;
        self.0.width = frame_size.width;
        self.0.height = frame_size.height;
        self.0.rgb.clear();
        self.0
            .rgb
            .extend(frame_buffer[..len].iter().map(|c| [c.r, c.g, c.b]));
        Ok(())
    }
}

/// Discards audio. The cores still run their sound chips; only the samples
/// are dropped.
pub struct NullAudio;

impl AudioOutput for NullAudio {
    type Err = Infallible;

    fn push_sample(&mut self, _l: f64, _r: f64) -> Result<(), Infallible> {
        Ok(())
    }
}

/// Holds the same pad state for every poll.
pub struct HeldInputs<'a, I>(pub &'a I);

impl<I> InputPoller<I> for HeldInputs<'_, I> {
    fn poll(&mut self) -> &I {
        self.0
    }

    fn set_rumble(&mut self, _intensity: u16) {}
}

#[derive(Debug)]
pub enum SaveError {
    /// Nothing was supplied for this extension; the core treats it as absent.
    Absent(String),
    Encode(String),
    Decode(String),
}

impl fmt::Display for SaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Absent(ext) => write!(f, "no .{ext} supplied"),
            Self::Encode(e) => write!(f, "encode: {e}"),
            Self::Decode(e) => write!(f, "decode: {e}"),
        }
    }
}

impl std::error::Error for SaveError {}

/// In-memory save files keyed by extension: what was supplied at power-on,
/// overwritten by whatever the core persists.
#[derive(Debug, Default)]
pub struct MemorySaves {
    files: HashMap<String, Vec<u8>>,
}

impl MemorySaves {
    pub fn with_sram(sram: Option<Vec<u8>>) -> Self {
        let mut files = HashMap::new();
        if let Some(sram) = sram {
            files.insert("sav".to_string(), sram);
        }
        Self { files }
    }

    pub fn get(&self, extension: &str) -> Option<&[u8]> {
        self.files.get(extension).map(Vec::as_slice)
    }
}

impl SaveWriter for MemorySaves {
    type Err = SaveError;

    fn load_bytes(&mut self, extension: &str) -> Result<Vec<u8>, SaveError> {
        self.files
            .get(extension)
            .cloned()
            .ok_or_else(|| SaveError::Absent(extension.to_string()))
    }

    fn persist_bytes(&mut self, extension: &str, bytes: &[u8]) -> Result<(), SaveError> {
        self.files.insert(extension.to_string(), bytes.to_vec());
        Ok(())
    }

    fn load_serialized<D: bincode::Decode<()>>(&mut self, extension: &str) -> Result<D, SaveError> {
        let bytes = self.load_bytes(extension)?;
        bincode::decode_from_slice(&bytes, bincode::config::standard())
            .map(|(value, _)| value)
            .map_err(|e| SaveError::Decode(e.to_string()))
    }

    fn persist_serialized<E: bincode::Encode>(
        &mut self,
        extension: &str,
        data: E,
    ) -> Result<(), SaveError> {
        let bytes = bincode::encode_to_vec(data, bincode::config::standard())
            .map_err(|e| SaveError::Encode(e.to_string()))?;
        self.files.insert(extension.to_string(), bytes);
        Ok(())
    }
}

pub fn encode_state<E: bincode::Encode>(state: E) -> Result<Vec<u8>, oracle_kit::BackendError> {
    bincode::encode_to_vec(state, bincode::config::standard())
        .map_err(|e| oracle_kit::BackendError::Core(format!("save state encode: {e}")))
}

pub fn decode_state<D: bincode::Decode<()>>(bytes: &[u8]) -> Result<D, oracle_kit::BackendError> {
    bincode::decode_from_slice(bytes, bincode::config::standard())
        .map(|(value, _)| value)
        .map_err(|e| oracle_kit::BackendError::Core(format!("save state decode: {e}")))
}

/// Ticks `emulator` until it reports a rendered frame.
pub fn run_until_frame<E: jgenesis_common::frontend::EmulatorTrait>(
    emulator: &mut E,
    frame: &mut Frame,
    inputs: &E::Inputs,
    saves: &mut MemorySaves,
) -> Result<(), oracle_kit::BackendError> {
    loop {
        let effect = emulator
            .tick(
                &mut FrameSink(frame),
                &mut NullAudio,
                &mut HeldInputs(inputs),
                saves,
            )
            .map_err(|e| oracle_kit::BackendError::Core(e.to_string()))?;
        if effect == jgenesis_common::frontend::TickEffect::FrameRendered {
            return Ok(());
        }
    }
}
