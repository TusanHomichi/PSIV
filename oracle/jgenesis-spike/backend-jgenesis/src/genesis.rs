//! jgenesis's `genesis-core` behind the seam.

use genesis_config::GenesisEmulatorConfig;
use genesis_config::{GenesisController, GenesisControllerType, GenesisRegion};
use genesis_core::api::GenesisHardware;
use genesis_core::api::debug::{
    GenesisDebugCommand, GenesisDebugState, GenesisDebugger, GenesisMemoryArea,
};
use genesis_core::{GenesisButton, GenesisEmulator, GenesisInputs};
use jgenesis_common::frontend::{EmulatorTrait, MappableInputs, TickEffect};
use jgenesis_common::input::Player;
use jgenesis_common::sync::new_shared_var;
use oracle_kit::genesis::{
    CRAM_LEN, DacLadder, GenesisVideo, Pad, SramLayout, VRAM_LEN, VSRAM_LEN, VdpState,
    WORK_RAM_LEN, ladder_from_tables, pack_cram_word,
};
use oracle_kit::{BackendError, BootMedia, EmulatorBackend, Frame, SaveStates, VideoInspect};

use crate::host::{FrameSink, HeldInputs, MemorySaves, NullAudio, decode_state, encode_state};

/// How a frame is stepped. `Debug` routes every instruction through
/// `debug_tick` (the path breakpoints need); a run must give the same RAM
/// either way, which `lockstep --tick debug` checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TickPath {
    Plain,
    Debug,
}

/// Where a frame ends.
///
/// jgenesis reports a rendered frame at scanline 224 + the bottom border (232
/// on NTSC, `oracle/jgenesis-spike/upstream-checkout/backend/genesis-components/src/vdp.rs:1787`
/// at the pinned rev): eight lines into V-blank, after V-int has fired. Genesis Plus GX ends `retro_run` at the end of active
/// display, before V-int (`core/system.c`, `system_frame_gen`). Sampling at the
/// two points puts the game in different phases and hands V-int a pad one
/// frame apart, so `VblankStart` ends the frame where gpgx does. It needs the
/// scanline accessor proposed upstream (U1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameBoundary {
    Rendered,
    #[cfg(feature = "upstream-proposals")]
    VblankStart,
}

pub struct Genesis {
    emulator: GenesisEmulator,
    debugger: GenesisDebugger,
    // Kept alive so the debugger's command channel stays connected.
    _debugger_handle: genesis_core::api::debug::GenesisDebuggerHandle,
    saves: MemorySaves,
    frame: Frame,
    frames: u64,
    tick_path: TickPath,
    boundary: FrameBoundary,
    sram: Option<SramLayout>,
    /// One debug snapshot per frame, shared by every read of that frame:
    /// the snapshot clones the whole machine, cartridge ROM included.
    snapshot: Option<GenesisDebugState>,
}

/// The configuration the oracle pins, matching `oracle/host/core_options.c`
/// where the two cores share a concept: NTSC-U, the sprite limit on, no
/// borders (320x224, as `genesis_plus_gx_overscan = disabled`).
fn oracle_config() -> GenesisEmulatorConfig {
    GenesisEmulatorConfig {
        forced_region: Some(GenesisRegion::NtscUs),
        remove_sprite_limits: false,
        render_vertical_border: false,
        render_horizontal_border: false,
        // The ladder below is NON_LINEAR; the lockstep compares ladder levels.
        non_linear_color_scale: true,
        ..GenesisEmulatorConfig::default()
    }
}

/// jgenesis's non-linear colour tables
/// (`oracle/jgenesis-spike/upstream-checkout/backend/genesis-components/src/vdp/colors.rs:15-19`
/// at the pinned rev).
/// The module is private there, so the values are restated; every frame is
/// checked against them (a pixel off this ladder is reported, not hidden).
const NON_LINEAR_NORMAL: [u8; 8] = [0, 52, 87, 116, 144, 172, 206, 255];
const NON_LINEAR_SHADOW: [u8; 8] = [0, 29, 52, 70, 87, 101, 116, 130];
const NON_LINEAR_HIGHLIGHT: [u8; 8] = [130, 144, 158, 172, 187, 206, 228, 255];

impl Genesis {
    /// Powers on with `media`; save RAM, if any, is what the cartridge maps
    /// from the first cycle (`SaveWriter::load_bytes("sav")` in
    /// `GenesisEmulator::create`).
    ///
    /// # Errors
    ///
    /// The core's refusal of the ROM.
    pub fn power_on(
        media: BootMedia,
        tick_path: TickPath,
        boundary: FrameBoundary,
    ) -> Result<Self, BackendError> {
        let sram = SramLayout::from_header(&media.rom);
        if let Some(packed) = &media.save_ram {
            // jgenesis keeps the packed form, but falls back to zeroed RAM on
            // a length mismatch (`Ram::from_rom_header`,
            // `oracle/jgenesis-spike/upstream-checkout/backend/genesis-components/src/cartridge/external.rs:115-118`),
            // so a wrong-sized save would be dropped without a word.
            let layout = sram.ok_or(BackendError::Core(
                "save RAM given, but the ROM header declares none".into(),
            ))?;
            layout.check(packed.len(), layout.packed_len())?;
        }
        let mut saves = MemorySaves::with_sram(media.save_ram);
        let emulator = GenesisEmulator::create(
            GenesisHardware::Standalone,
            Some(media.rom),
            None,
            None,
            oracle_config(),
            &mut saves,
        )
        .map_err(|e| BackendError::Core(e.to_string()))?;
        let (sender, _receiver) = new_shared_var();
        let (debugger, handle) = GenesisDebugger::new(sender);
        Ok(Self {
            emulator,
            debugger,
            _debugger_handle: handle,
            saves,
            frame: Frame::default(),
            frames: 0,
            tick_path,
            boundary,
            sram,
            snapshot: None,
        })
    }

    fn inputs(pad: Pad) -> GenesisInputs {
        // Genesis Plus GX picks a three-button pad for a cartridge whose
        // header lists no six-button support, on both ports
        // (`core/input_hw/input.c:85`, PSIV's header is "J").
        let mut inputs = GenesisInputs {
            p1: GenesisController::new(GenesisControllerType::ThreeButton),
            p2: GenesisController::new(GenesisControllerType::ThreeButton),
        };
        for (bit, button) in [
            (Pad::UP, GenesisButton::Up),
            (Pad::DOWN, GenesisButton::Down),
            (Pad::LEFT, GenesisButton::Left),
            (Pad::RIGHT, GenesisButton::Right),
            (Pad::A, GenesisButton::A),
            (Pad::B, GenesisButton::B),
            (Pad::C, GenesisButton::C),
            (Pad::START, GenesisButton::Start),
        ] {
            inputs.set_field(button, Player::One, pad.held(bit));
        }
        inputs
    }

    /// The only public read path to work RAM, VDP memories and save RAM is
    /// this full snapshot (`oracle/jgenesis-spike/upstream-checkout/backend/genesis-core/src/api/debug.rs:143`);
    /// `oracle/jgenesis-spike/README.md` proposes borrowed accessors instead (U3).
    fn snapshot(&mut self) -> &mut GenesisDebugState {
        let emulator = &mut self.emulator;
        self.snapshot
            .get_or_insert_with(|| emulator.as_debug_view().to_debug_state())
    }

    fn tick(&mut self, inputs: &GenesisInputs) -> Result<TickEffect, BackendError> {
        let mut sink = FrameSink(&mut self.frame);
        let mut poller = HeldInputs(inputs);
        match self.tick_path {
            TickPath::Plain => {
                self.emulator
                    .tick(&mut sink, &mut NullAudio, &mut poller, &mut self.saves)
            }
            TickPath::Debug => self.emulator.debug_tick(
                &mut sink,
                &mut NullAudio,
                &mut poller,
                &mut self.saves,
                &mut self.debugger,
            ),
        }
        .map_err(|e| BackendError::Core(e.to_string()))
    }
}

impl EmulatorBackend for Genesis {
    type Pad = Pad;

    fn identity(&self) -> String {
        format!("jgenesis genesis-core {}", crate::JGENESIS_REV)
    }

    fn run_frame(&mut self, pad: Pad) -> Result<(), BackendError> {
        let inputs = Self::inputs(pad);
        self.snapshot = None;
        match self.boundary {
            FrameBoundary::Rendered => while self.tick(&inputs)? != TickEffect::FrameRendered {},
            #[cfg(feature = "upstream-proposals")]
            FrameBoundary::VblankStart => loop {
                let before = self.emulator.vdp_scanline();
                self.tick(&inputs)?;
                let after = self.emulator.vdp_scanline();
                if before != after && after == self.emulator.vdp_active_scanlines() {
                    // The active display is complete; present it now rather
                    // than at the core's own frame end.
                    let Ok(()) = self.emulator.force_render(&mut FrameSink(&mut self.frame));
                    break;
                }
            },
        }
        self.frames += 1;
        Ok(())
    }

    fn frames_run(&self) -> u64 {
        self.frames
    }

    #[cfg(feature = "upstream-proposals")]
    fn work_ram(&mut self, out: &mut Vec<u8>) -> Result<(), BackendError> {
        out.clear();
        out.extend(
            self.emulator
                .working_ram()
                .iter()
                .flat_map(|w| w.to_be_bytes()),
        );
        Ok(())
    }

    #[cfg(not(feature = "upstream-proposals"))]
    fn work_ram(&mut self, out: &mut Vec<u8>) -> Result<(), BackendError> {
        let view = self.snapshot().memory_view(GenesisMemoryArea::WorkingRam);
        out.clear();
        out.extend((0..WORK_RAM_LEN).map(|a| view.read(a)));
        Ok(())
    }

    fn poke_work_ram(&mut self, offset: usize, bytes: &[u8]) -> Result<(), BackendError> {
        if offset + bytes.len() > WORK_RAM_LEN {
            return Err(BackendError::OutOfRange {
                offset,
                len: bytes.len(),
                size: WORK_RAM_LEN,
            });
        }
        self.snapshot = None;
        // The debugger's memory edit, applied synchronously between frames
        // (`GenesisDebugger::process_command`,
        // `oracle/jgenesis-spike/upstream-checkout/backend/genesis-core/src/api/debug.rs:1058`).
        let mut view = self.emulator.as_debug_view();
        for (i, &value) in bytes.iter().enumerate() {
            self.debugger.process_command(
                GenesisDebugCommand::EditMemory(GenesisMemoryArea::WorkingRam, offset + i, value),
                &mut view,
            );
        }
        Ok(())
    }

    fn save_ram(&mut self) -> Result<Vec<u8>, BackendError> {
        let layout = self.sram.ok_or(BackendError::Unsupported(
            "save RAM: the ROM header declares none",
        ))?;
        let view = self
            .snapshot()
            .memory_view(GenesisMemoryArea::CartridgeSram);
        let packed: Vec<u8> = (0..view.len()).map(|a| view.read(a)).collect();
        layout.check(packed.len(), layout.packed_len())?;
        Ok(packed)
    }

    fn frame(&self) -> &Frame {
        &self.frame
    }
}

impl VideoInspect for Genesis {
    type State = VdpState;

    fn video_state(&mut self) -> Result<VdpState, BackendError> {
        let state = self.snapshot();
        let mut vram = Box::new([0u8; VRAM_LEN]);
        {
            let view = state.memory_view(GenesisMemoryArea::Vram);
            for (a, byte) in vram.iter_mut().enumerate() {
                *byte = view.read(a);
            }
        }
        let words = |view: &dyn jgenesis_common::debug::DebugMemoryView, i: usize| {
            u16::from_be_bytes([view.read(2 * i), view.read(2 * i + 1)])
        };
        let cram = {
            let view = state.memory_view(GenesisMemoryArea::Cram);
            core::array::from_fn::<u16, CRAM_LEN, _>(|i| pack_cram_word(words(&*view, i)))
        };
        let vsram = {
            let view = state.memory_view(GenesisMemoryArea::Vsram);
            core::array::from_fn::<u16, VSRAM_LEN, _>(|i| words(&*view, i) & 0x7FF)
        };
        // Raw register bytes are not exposed: `VdpDebugState` only renders
        // them as display strings
        // (`oracle/jgenesis-spike/upstream-checkout/backend/genesis-components/src/vdp/debug.rs:151`).
        Ok(VdpState {
            registers: None,
            vram,
            cram,
            vsram,
        })
    }
}

impl GenesisVideo for Genesis {
    fn dac(&self) -> DacLadder {
        let ladder = ladder_from_tables(NON_LINEAR_SHADOW, NON_LINEAR_NORMAL, NON_LINEAR_HIGHLIGHT)
            .expect("jgenesis's non-linear tables form one ladder");
        DacLadder {
            r: ladder,
            g: ladder,
            b: ladder,
        }
    }
}

impl SaveStates for Genesis {
    fn save_state(&mut self) -> Result<Vec<u8>, BackendError> {
        encode_state(self.emulator.to_save_state())
    }

    fn load_state(&mut self, state: &[u8]) -> Result<(), BackendError> {
        let state = decode_state(state)?;
        self.emulator.load_state(state);
        Ok(())
    }
}

/// The bus trace proposed upstream (U2): HV reads with the PC of the
/// instruction that made them, and watched PCs with the master-clock counter.
#[cfg(feature = "upstream-proposals")]
impl oracle_kit::EventTrace for Genesis {
    fn set_trace(&mut self, set: &oracle_kit::TraceSet) -> Result<(), BackendError> {
        self.emulator
            .set_bus_trace(set.beam_counter_reads, set.pc_watch.clone());
        Ok(())
    }

    fn drain_trace(&mut self, out: &mut Vec<oracle_kit::TraceEvent>) -> Result<(), BackendError> {
        let (hv, pcs) = self.emulator.drain_bus_trace();
        out.extend(
            hv.into_iter()
                .map(|(pc, value)| oracle_kit::TraceEvent::BeamCounterRead { pc, value }),
        );
        out.extend(
            pcs.into_iter()
                .map(|(pc, cycle)| oracle_kit::TraceEvent::PcHit { pc, cycle }),
        );
        Ok(())
    }
}
