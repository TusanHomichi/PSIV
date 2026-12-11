//! jgenesis's `snes-core` behind the seam.

use jgenesis_common::frontend::{EmulatorTrait, MappableInputs};
use jgenesis_common::input::Player;
use oracle_kit::snes::Pad;
use oracle_kit::{BackendError, BootMedia, EmulatorBackend, Frame, SaveStates};
use snes_config::SnesButton;
use snes_core::api::{CoprocessorRoms, SnesEmulator, SnesEmulatorConfig};

use crate::host::{MemorySaves, decode_state, encode_state, run_until_frame};

type Inputs = <SnesEmulator as EmulatorTrait>::Inputs;

pub struct Snes {
    emulator: SnesEmulator,
    saves: MemorySaves,
    frame: Frame,
    frames: u64,
}

#[cfg(feature = "upstream-proposals")]
fn snes_config(ram_seed: Option<u64>) -> Result<SnesEmulatorConfig, BackendError> {
    Ok(SnesEmulatorConfig {
        power_on_ram_seed: ram_seed,
        ..SnesEmulatorConfig::default()
    })
}

#[cfg(not(feature = "upstream-proposals"))]
fn snes_config(ram_seed: Option<u64>) -> Result<SnesEmulatorConfig, BackendError> {
    match ram_seed {
        None => Ok(SnesEmulatorConfig::default()),
        Some(_) => Err(BackendError::Unsupported(
            "seeded power-on RAM (needs upstream change U4)",
        )),
    }
}

impl Snes {
    /// # Errors
    ///
    /// The core's refusal of the ROM.
    /// `ram_seed` fills power-on work RAM from a seeded generator (upstream
    /// change U4); without it the core randomizes it from the OS.
    pub fn power_on(media: BootMedia, ram_seed: Option<u64>) -> Result<Self, BackendError> {
        let mut saves = MemorySaves::with_sram(media.save_ram);
        let emulator = SnesEmulator::create(
            media.rom,
            snes_config(ram_seed)?,
            CoprocessorRoms::none(),
            &mut saves,
        )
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
            (11, SnesButton::B),
            (10, SnesButton::Y),
            (9, SnesButton::Select),
            (8, SnesButton::Start),
            (7, SnesButton::Up),
            (6, SnesButton::Down),
            (5, SnesButton::Left),
            (4, SnesButton::Right),
            (3, SnesButton::A),
            (2, SnesButton::X),
            (1, SnesButton::L),
            (0, SnesButton::R),
        ] {
            inputs.set_field(button, Player::One, pad.0 & (1 << bit) != 0);
        }
        inputs
    }
}

impl EmulatorBackend for Snes {
    type Pad = Pad;

    fn identity(&self) -> String {
        format!("jgenesis snes-core {}", crate::JGENESIS_REV)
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
        // `Memory::read_wram` is public on a private field
        // (`oracle/jgenesis-spike/upstream-checkout/backend/snes-core/src/memory.rs:120`);
        // `SnesEmulator` exposes no path to it. Upstream change U3.
        Err(BackendError::Unsupported(
            "SNES work RAM (needs upstream change U3)",
        ))
    }

    #[cfg(feature = "upstream-proposals")]
    fn work_ram(&mut self, out: &mut Vec<u8>) -> Result<(), BackendError> {
        out.clear();
        out.extend_from_slice(self.emulator.main_ram());
        Ok(())
    }

    fn poke_work_ram(&mut self, _offset: usize, _bytes: &[u8]) -> Result<(), BackendError> {
        Err(BackendError::Unsupported(
            "SNES work-RAM writes (no debugger in snes-core)",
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

impl SaveStates for Snes {
    fn save_state(&mut self) -> Result<Vec<u8>, BackendError> {
        encode_state(self.emulator.to_save_state())
    }

    fn load_state(&mut self, state: &[u8]) -> Result<(), BackendError> {
        let state = decode_state(state)?;
        self.emulator.load_state(state);
        Ok(())
    }
}
