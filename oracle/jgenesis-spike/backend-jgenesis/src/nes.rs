//! jgenesis's `nes-core` behind the seam.

use jgenesis_common::frontend::{EmulatorTrait, MappableInputs};
use jgenesis_common::input::Player;
use nes_config::{NesAspectRatio, NesAudioResampler, NesButton, NesPalette, Overscan};
use nes_core::api::{NesEmulator, NesEmulatorConfig};
use oracle_kit::nes::Pad;
use oracle_kit::{BackendError, BootMedia, EmulatorBackend, Frame, SaveStates};

use crate::host::{MemorySaves, decode_state, encode_state, run_until_frame};

type Inputs = <NesEmulator as EmulatorTrait>::Inputs;

pub struct Nes {
    emulator: NesEmulator,
    saves: MemorySaves,
    frame: Frame,
    frames: u64,
}

/// nes-core has no `Default` config; these are the frontend's defaults
/// (`oracle/jgenesis-spike/upstream-checkout/frontend/jgenesis-native-driver/src/config.rs:497`) with every
/// presentation option off.
fn oracle_config(ram_seed: Option<u64>) -> Result<NesEmulatorConfig, BackendError> {
    #[cfg(not(feature = "upstream-proposals"))]
    if ram_seed.is_some() {
        return Err(BackendError::Unsupported(
            "seeded power-on RAM (needs upstream change U4)",
        ));
    }
    Ok(NesEmulatorConfig {
        forced_timing_mode: None,
        aspect_ratio: NesAspectRatio::default(),
        palette: NesPalette::default(),
        ntsc_crop_vertical_overscan: false,
        overscan: Overscan::default(),
        emulate_ntsc_output: false,
        remove_sprite_limit: false,
        pal_black_border: false,
        silence_ultrasonic_triangle_output: false,
        audio_resampler: NesAudioResampler::default(),
        audio_refresh_rate_adjustment: false,
        allow_opposing_joypad_directions: false,
        dma_dummy_joy_reads: true,
        #[cfg(feature = "upstream-proposals")]
        power_on_ram_seed: ram_seed,
    })
}

impl Nes {
    /// # Errors
    ///
    /// The core's refusal of the ROM.
    /// `ram_seed` fills power-on work RAM from a seeded generator (upstream
    /// change U4); without it the core randomizes it from the OS.
    pub fn power_on(media: BootMedia, ram_seed: Option<u64>) -> Result<Self, BackendError> {
        let mut saves = MemorySaves::with_sram(media.save_ram);
        let emulator = NesEmulator::create(media.rom, oracle_config(ram_seed)?, &mut saves)
            .map_err(|e| BackendError::Core(e.to_string()))?;
        Ok(Self {
            emulator,
            saves,
            frame: Frame::default(),
            frames: 0,
        })
    }

    fn inputs(pad: Pad) -> Inputs {
        let mut inputs = Inputs::default();
        for (bit, button) in [
            (0, NesButton::A),
            (1, NesButton::B),
            (2, NesButton::Select),
            (3, NesButton::Start),
            (4, NesButton::Up),
            (5, NesButton::Down),
            (6, NesButton::Left),
            (7, NesButton::Right),
        ] {
            inputs.set_field(button, Player::One, pad.0 & (1 << bit) != 0);
        }
        inputs
    }
}

impl EmulatorBackend for Nes {
    type Pad = Pad;

    fn identity(&self) -> String {
        format!("jgenesis nes-core {}", crate::JGENESIS_REV)
    }

    fn run_frame(&mut self, pad: Pad) -> Result<(), BackendError> {
        let inputs = Self::inputs(pad);
        run_until_frame(
            &mut self.emulator,
            &mut self.frame,
            &inputs,
            &mut self.saves,
        )?;
        self.frames += 1;
        Ok(())
    }

    fn frames_run(&self) -> u64 {
        self.frames
    }

    #[cfg(not(feature = "upstream-proposals"))]
    fn work_ram(&mut self, _out: &mut Vec<u8>) -> Result<(), BackendError> {
        // `Bus::cpu_internal_ram` is private
        // (`oracle/jgenesis-spike/upstream-checkout/backend/nes-core/src/bus.rs:795`) and `NesEmulator`
        // exposes no path to it. Upstream change U3.
        Err(BackendError::Unsupported(
            "NES work RAM (needs upstream change U3)",
        ))
    }

    #[cfg(feature = "upstream-proposals")]
    fn work_ram(&mut self, out: &mut Vec<u8>) -> Result<(), BackendError> {
        out.clear();
        out.extend_from_slice(self.emulator.cpu_internal_ram());
        Ok(())
    }

    fn poke_work_ram(&mut self, _offset: usize, _bytes: &[u8]) -> Result<(), BackendError> {
        Err(BackendError::Unsupported(
            "NES work-RAM writes (no debugger in nes-core)",
        ))
    }

    fn save_ram(&mut self) -> Result<Vec<u8>, BackendError> {
        Ok(self
            .saves
            .get("sav")
            .map(<[u8]>::to_vec)
            .unwrap_or_default())
    }

    fn frame(&self) -> &Frame {
        &self.frame
    }
}

impl SaveStates for Nes {
    fn save_state(&mut self) -> Result<Vec<u8>, BackendError> {
        encode_state(self.emulator.to_save_state())
    }

    fn load_state(&mut self, state: &[u8]) -> Result<(), BackendError> {
        let state = decode_state(state)?;
        self.emulator.load_state(state);
        Ok(())
    }
}
