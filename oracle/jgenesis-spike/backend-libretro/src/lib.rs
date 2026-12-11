//! Genesis Plus GX, as the oracle host loads it, behind the `oracle-kit` seam.
//!
//! The core is dlopened from the `.so` that `oracle/build_core.sh` builds, and
//! driven exactly as `oracle/host/psiv_oracle.c` drives it: the same pinned
//! options, the same environment answers, the same pad mapping, one
//! `retro_run` per frame. VDP memories are bound through the core's ELF symbol
//! table, as `oracle/host/core_vdp.c` does, and the HV trace through patch
//! 0001's `psiv_hv_trace_*` exports. It is the second implementation of the
//! seam: a runner written against `oracle-kit` drives either core unchanged.
//!
//! libretro keeps its callbacks in process globals, so one process holds at
//! most one instance ([`GenesisPlusGx::load`] refuses a second).

mod abi;
mod options;

use std::cell::RefCell;
use std::ffi::{CStr, CString, c_char, c_uint, c_void};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use libloading::Library;
use object::{Object, ObjectSymbol};
use oracle_kit::genesis::{
    CRAM_LEN, DacLadder, GenesisVideo, LADDER_LEVELS, Pad, REGISTER_COUNT, SramLayout, VRAM_LEN,
    VSRAM_LEN, VdpState, WORK_RAM_LEN,
};
use oracle_kit::{
    BackendError, BootMedia, EmulatorBackend, EventTrace, Frame, TraceEvent, TraceSet, VideoInspect,
};

use crate::abi::*;
use crate::options::Options;

static IN_USE: AtomicBool = AtomicBool::new(false);

struct Callbacks {
    options: Options,
    pad: Pad,
    pixel_format: c_uint,
    frame: Frame,
    system_dir: CString,
    save_dir: CString,
}

thread_local! {
    static CALLBACKS: RefCell<Option<Callbacks>> = const { RefCell::new(None) };
}

fn with_callbacks<R>(f: impl FnOnce(&mut Callbacks) -> R) -> Option<R> {
    CALLBACKS.with(|cell| cell.borrow_mut().as_mut().map(f))
}

unsafe extern "C" fn log_sink(_level: c_uint, _fmt: *const c_char) {}

unsafe extern "C" fn environment(cmd: c_uint, data: *mut c_void) -> bool {
    with_callbacks(|cb| unsafe { answer_environment(cb, cmd, data) }).unwrap_or(false)
}

/// The same answers as `environment_cb` in `oracle/host/psiv_oracle.c`.
unsafe fn answer_environment(cb: &mut Callbacks, cmd: c_uint, data: *mut c_void) -> bool {
    unsafe {
        match cmd {
            env::GET_CAN_DUPE => {
                *data.cast::<bool>() = true;
                true
            }
            env::GET_OVERSCAN => {
                *data.cast::<bool>() = false;
                true
            }
            env::SET_PIXEL_FORMAT => {
                let format = *data.cast::<c_uint>();
                let accepted = matches!(format, PIXEL_FORMAT_RGB565 | PIXEL_FORMAT_XRGB8888);
                if accepted {
                    cb.pixel_format = format;
                }
                accepted
            }
            env::GET_SYSTEM_DIRECTORY => {
                *data.cast::<*const c_char>() = cb.system_dir.as_ptr();
                true
            }
            env::GET_SAVE_DIRECTORY => {
                *data.cast::<*const c_char>() = cb.save_dir.as_ptr();
                true
            }
            env::GET_LOG_INTERFACE => {
                *data.cast::<LogCallback>() = LogCallback { log: log_sink };
                true
            }
            env::GET_CORE_OPTIONS_VERSION => {
                *data.cast::<c_uint>() = 2;
                true
            }
            env::GET_INPUT_BITMASKS => true,
            env::GET_INPUT_MAX_USERS => {
                *data.cast::<c_uint>() = 2;
                true
            }
            env::GET_VARIABLE_UPDATE => {
                *data.cast::<bool>() = false;
                true
            }
            env::GET_AUDIO_VIDEO_ENABLE => {
                *data.cast::<i32>() = 0x3;
                true
            }
            env::GET_VARIABLE => {
                let var = &mut *data.cast::<Variable>();
                let key = CStr::from_ptr(var.key).to_string_lossy();
                var.value = cb.options.value(&key);
                !var.value.is_null()
            }
            env::SET_CORE_OPTIONS_V2 => {
                if let Some(options) = data.cast::<CoreOptionsV2>().as_ref() {
                    declare_v2(&mut cb.options, options.definitions);
                }
                true
            }
            env::SET_CORE_OPTIONS_V2_INTL => {
                if let Some(intl) = data.cast::<CoreOptionsV2Intl>().as_ref()
                    && let Some(us) = intl.us.as_ref()
                {
                    declare_v2(&mut cb.options, us.definitions);
                }
                true
            }
            env::SET_CORE_OPTIONS => {
                declare_v1(&mut cb.options, data.cast::<CoreOptionDefinition>());
                true
            }
            env::SET_CORE_OPTIONS_INTL => {
                if let Some(intl) = data.cast::<CoreOptionsIntl>().as_ref() {
                    declare_v1(&mut cb.options, intl.us);
                }
                true
            }
            env::SET_ROTATION
            | env::SET_MESSAGE
            | env::SET_MESSAGE_EXT
            | env::SET_PERFORMANCE_LEVEL
            | env::SET_INPUT_DESCRIPTORS
            | env::SET_VARIABLES
            | env::SET_SUPPORT_NO_GAME
            | env::SET_CONTROLLER_INFO
            | env::SET_MEMORY_MAPS
            | env::SET_GEOMETRY
            | env::SET_SYSTEM_AV_INFO
            | env::SET_SUBSYSTEM_INFO
            | env::SET_CORE_OPTIONS_DISPLAY
            | env::SET_CORE_OPTIONS_UPDATE_DISPLAY_CALLBACK => true,
            _ => false,
        }
    }
}

unsafe fn declare_v2(options: &mut Options, mut def: *const CoreOptionV2Definition) {
    unsafe {
        while let Some(d) = def.as_ref()
            && !d.key.is_null()
        {
            options.declare(d.key, &d.values);
            def = def.add(1);
        }
    }
}

unsafe fn declare_v1(options: &mut Options, mut def: *const CoreOptionDefinition) {
    unsafe {
        while let Some(d) = def.as_ref()
            && !d.key.is_null()
        {
            options.declare(d.key, &d.values);
            def = def.add(1);
        }
    }
}

unsafe extern "C" fn video_refresh(
    data: *const c_void,
    width: c_uint,
    height: c_uint,
    pitch: usize,
) {
    if data.is_null() {
        return; // a dupe: the previous frame stands
    }
    with_callbacks(|cb| {
        let frame = &mut cb.frame;
        frame.width = width;
        frame.height = height;
        frame.rgb.clear();
        for y in 0..height as usize {
            let row = unsafe { data.cast::<u8>().add(y * pitch) };
            for x in 0..width as usize {
                frame.rgb.push(match cb.pixel_format {
                    PIXEL_FORMAT_RGB565 => {
                        let p = unsafe { row.cast::<u16>().add(x).read_unaligned() };
                        rgb565_to_rgb888(p)
                    }
                    _ => {
                        let p = unsafe { row.cast::<u32>().add(x).read_unaligned() };
                        [(p >> 16) as u8, (p >> 8) as u8, p as u8]
                    }
                });
            }
        }
    });
}

/// Bit replication, the usual expansion to 8 bits per channel.
const fn rgb565_to_rgb888(p: u16) -> [u8; 3] {
    let r = ((p >> 11) & 0x1F) as u8;
    let g = ((p >> 5) & 0x3F) as u8;
    let b = (p & 0x1F) as u8;
    [
        (r << 3) | (r >> 2),
        (g << 2) | (g >> 4),
        (b << 3) | (b >> 2),
    ]
}

unsafe extern "C" fn audio_sample(_l: i16, _r: i16) {}

unsafe extern "C" fn audio_sample_batch(_data: *const i16, frames: usize) -> usize {
    frames
}

unsafe extern "C" fn input_poll() {}

/// Genesis Plus GX maps libretro Y/B/A onto Mega Drive A/B/C.
unsafe extern "C" fn input_state(port: c_uint, device: c_uint, _index: c_uint, id: c_uint) -> i16 {
    if port != 0 || device != RETRO_DEVICE_JOYPAD {
        return 0;
    }
    let pad = with_callbacks(|cb| cb.pad).unwrap_or_default();
    let mut mask: i16 = 0;
    for (bit, id) in [
        (Pad::UP, JOYPAD_UP),
        (Pad::DOWN, JOYPAD_DOWN),
        (Pad::LEFT, JOYPAD_LEFT),
        (Pad::RIGHT, JOYPAD_RIGHT),
        (Pad::A, JOYPAD_Y),
        (Pad::B, JOYPAD_B),
        (Pad::C, JOYPAD_A),
        (Pad::START, JOYPAD_START),
    ] {
        if pad.held(bit) {
            mask |= 1 << id;
        }
    }
    match id {
        RETRO_DEVICE_ID_JOYPAD_MASK => mask,
        0..16 => (mask >> id) & 1,
        _ => 0,
    }
}

struct Api {
    deinit: unsafe extern "C" fn(),
    run: unsafe extern "C" fn(),
    unload_game: unsafe extern "C" fn(),
    get_memory_data: unsafe extern "C" fn(c_uint) -> *mut c_void,
    get_memory_size: unsafe extern "C" fn(c_uint) -> usize,
    library_name: String,
    library_version: String,
}

struct HvTrace {
    enable: unsafe extern "C" fn(i32),
    reset: unsafe extern "C" fn(),
    count: unsafe extern "C" fn() -> c_uint,
    dropped: unsafe extern "C" fn() -> c_uint,
    get: unsafe extern "C" fn(c_uint, *mut c_uint, *mut c_uint) -> i32,
}

/// Addresses of the core's VDP objects (`core/vdp_ctrl.c:73-76`).
struct VdpSymbols {
    reg: *const u8,
    vram: *const u8,
    cram: *const u8,
    vsram: *const u8,
}

pub struct GenesisPlusGx {
    _library: Library,
    api: Api,
    hv: Option<HvTrace>,
    vdp: VdpSymbols,
    sram: Option<SramLayout>,
    _rom: Vec<u8>,
    _rom_path: CString,
    frames: u64,
    frame: Frame,
}

/// Genesis Plus GX's backup-RAM image: the fixed `uint8 sram[0x10000]`
/// (`core/cart_hw/sram.h:59`), indexed by bus address `& 0xFFFF`
/// (`sram_read_byte`, `core/cart_hw/sram.c:262`).
const GPGX_SRAM_LEN: usize = 0x1_0000;

/// The header's span inside the core's backup-RAM image. The pointer comes
/// from `retro_get_memory_data` (`libretro/libretro.c:3751`); its *size* is
/// not used, because `retro_get_memory_size` is a heuristic: 64 KiB before
/// the first frame, then the index of the last byte that is not `0xFF`, plus
/// one (`libretro/libretro.c:3771-3783`), so a save ending in `0xFF` bytes
/// would be cut short.
///
/// # Safety
///
/// The core must be loaded; the slice aliases core memory and must not be
/// held across a call into the core.
unsafe fn core_sram<'a>(api: &Api, layout: &SramLayout) -> Result<&'a mut [u8], BackendError> {
    let first = layout.span_start() as usize & (GPGX_SRAM_LEN - 1);
    let window = first..first + layout.span_len();
    if window.end > GPGX_SRAM_LEN {
        return Err(core_error(format!(
            "save RAM span {window:?} is outside the core's 64 KiB image"
        )));
    }
    let data = unsafe { (api.get_memory_data)(RETRO_MEMORY_SAVE_RAM).cast::<u8>() };
    if data.is_null() {
        return Err(core_error(
            "core has save RAM off for a ROM whose header declares it",
        ));
    }
    Ok(unsafe { &mut std::slice::from_raw_parts_mut(data, GPGX_SRAM_LEN)[window] })
}

fn core_error(message: impl Into<String>) -> BackendError {
    BackendError::Core(message.into())
}

/// # Safety
///
/// `name` must name a function of type `T` in `library`.
unsafe fn symbol<T: Copy>(library: &Library, name: &str) -> Result<T, BackendError> {
    unsafe { library.get::<T>(name.as_bytes()) }
        .map(|s| *s)
        .map_err(|e| core_error(format!("missing symbol {name}: {e}")))
}

/// Resolves local (non-exported) data symbols the way `core_vdp.c` does: the
/// ELF symbol table of the file, rebased on where the loader mapped it.
fn local_symbols(
    core_path: &Path,
    anchor: *const c_void,
    names: &[&str],
) -> Result<Vec<*const u8>, BackendError> {
    let mut info: libc::Dl_info = unsafe { std::mem::zeroed() };
    if unsafe { libc::dladdr(anchor, &mut info) } == 0 || info.dli_fbase.is_null() {
        return Err(core_error("cannot locate the loaded core for VDP symbols"));
    }
    let bytes = std::fs::read(core_path).map_err(|e| core_error(format!("read core ELF: {e}")))?;
    let file =
        object::File::parse(&*bytes).map_err(|e| core_error(format!("parse core ELF: {e}")))?;
    names
        .iter()
        .map(|&name| {
            file.symbols()
                .find(|s| s.name() == Ok(name) && s.is_definition())
                .map(|s| {
                    info.dli_fbase
                        .cast::<u8>()
                        .wrapping_add(s.address() as usize)
                        .cast_const()
                })
                .ok_or_else(|| core_error(format!("the core ELF has no symbol {name}")))
        })
        .collect()
}

impl GenesisPlusGx {
    /// Loads the core and the ROM and powers on, with `media.save_ram` copied
    /// into the cartridge's save RAM before the first frame (as `--load-sram`).
    ///
    /// The core reads its content from `rom_path` itself (its
    /// `retro_load_game` loads by path, as the C host passes it), so the file
    /// there must hold exactly `media.rom`; anything else is refused.
    ///
    /// # Errors
    ///
    /// A second instance in this process, a core that refuses the pinned
    /// options or the ROM, or a missing symbol.
    pub fn load(core_path: &Path, rom_path: &Path, media: BootMedia) -> Result<Self, BackendError> {
        let on_disk = std::fs::read(rom_path)
            .map_err(|e| core_error(format!("read {}: {e}", rom_path.display())))?;
        if on_disk != media.rom {
            return Err(core_error("the ROM file differs from the boot media"));
        }
        if IN_USE.swap(true, Ordering::SeqCst) {
            return Err(core_error("one libretro core per process"));
        }
        let library = unsafe { Library::new(core_path) }
            .map_err(|e| core_error(format!("dlopen {}: {e}", core_path.display())))?;
        let empty = CString::default();
        CALLBACKS.with(|cell| {
            *cell.borrow_mut() = Some(Callbacks {
                options: Options::new(),
                pad: Pad::default(),
                pixel_format: PIXEL_FORMAT_0RGB1555,
                frame: Frame::default(),
                system_dir: empty.clone(),
                save_dir: empty,
            });
        });
        unsafe {
            let api_version: unsafe extern "C" fn() -> c_uint =
                symbol(&library, "retro_api_version")?;
            if api_version() != RETRO_API_VERSION {
                return Err(core_error("core reports another libretro API version"));
            }
            let get_system_info: unsafe extern "C" fn(*mut SystemInfo) =
                symbol(&library, "retro_get_system_info")?;
            let mut info: SystemInfo = std::mem::zeroed();
            get_system_info(&mut info);
            let text = |p: *const c_char| CStr::from_ptr(p).to_string_lossy().into_owned();
            let (library_name, library_version) =
                (text(info.library_name), text(info.library_version));

            symbol::<unsafe extern "C" fn(EnvironmentFn)>(&library, "retro_set_environment")?(
                environment,
            );
            symbol::<unsafe extern "C" fn(VideoRefreshFn)>(&library, "retro_set_video_refresh")?(
                video_refresh,
            );
            symbol::<unsafe extern "C" fn(AudioSampleFn)>(&library, "retro_set_audio_sample")?(
                audio_sample,
            );
            symbol::<unsafe extern "C" fn(AudioSampleBatchFn)>(
                &library,
                "retro_set_audio_sample_batch",
            )?(audio_sample_batch);
            symbol::<unsafe extern "C" fn(InputPollFn)>(&library, "retro_set_input_poll")?(
                input_poll,
            );
            symbol::<unsafe extern "C" fn(InputStateFn)>(&library, "retro_set_input_state")?(
                input_state,
            );
            with_callbacks(|cb| cb.options.validate())
                .expect("callbacks installed above")
                .map_err(core_error)?;

            symbol::<unsafe extern "C" fn()>(&library, "retro_init")?();
            let rom = media.rom;
            let rom_path = CString::new(rom_path.as_os_str().as_encoded_bytes())
                .map_err(|_| core_error("ROM path holds a NUL"))?;
            let game = GameInfo {
                path: rom_path.as_ptr(),
                data: rom.as_ptr().cast(),
                size: rom.len(),
                meta: std::ptr::null(),
            };
            if !symbol::<unsafe extern "C" fn(*const GameInfo) -> bool>(
                &library,
                "retro_load_game",
            )?(&game)
            {
                return Err(core_error("core refused the ROM"));
            }
            let api = Api {
                deinit: symbol(&library, "retro_deinit")?,
                run: symbol(&library, "retro_run")?,
                unload_game: symbol(&library, "retro_unload_game")?,
                get_memory_data: symbol(&library, "retro_get_memory_data")?,
                get_memory_size: symbol(&library, "retro_get_memory_size")?,
                library_name,
                library_version,
            };
            let sram = SramLayout::from_header(&rom);
            if let Some(packed) = media.save_ram {
                let layout = sram.ok_or_else(|| {
                    core_error("save RAM given, but the ROM header declares none")
                })?;
                // The core maps the header's whole word-aligned span, both lanes.
                layout.unpack_into(&packed, core_sram(&api, &layout)?)?;
            }
            let set_port: unsafe extern "C" fn(c_uint, c_uint) =
                symbol(&library, "retro_set_controller_port_device")?;
            set_port(0, RETRO_DEVICE_JOYPAD);
            set_port(1, RETRO_DEVICE_JOYPAD);
            if (api.get_memory_size)(RETRO_MEMORY_SYSTEM_RAM) < WORK_RAM_LEN {
                return Err(core_error("system RAM unavailable"));
            }

            let hv = (|| -> Result<HvTrace, BackendError> {
                Ok(HvTrace {
                    enable: symbol(&library, "psiv_hv_trace_enable")?,
                    reset: symbol(&library, "psiv_hv_trace_reset")?,
                    count: symbol(&library, "psiv_hv_trace_count")?,
                    dropped: symbol(&library, "psiv_hv_trace_dropped")?,
                    get: symbol(&library, "psiv_hv_trace_get")?,
                })
            })()
            .ok();
            let addresses = local_symbols(
                core_path,
                api.run as *const c_void,
                &["reg", "vram", "cram", "vsram"],
            )?;
            let vdp = VdpSymbols {
                reg: addresses[0],
                vram: addresses[1],
                cram: addresses[2],
                vsram: addresses[3],
            };
            Ok(Self {
                _library: library,
                api,
                hv,
                vdp,
                sram,
                _rom: rom,
                _rom_path: rom_path,
                frames: 0,
                frame: Frame::default(),
            })
        }
    }

    fn system_ram(&self) -> &[u8] {
        unsafe {
            std::slice::from_raw_parts(
                (self.api.get_memory_data)(RETRO_MEMORY_SYSTEM_RAM).cast::<u8>(),
                WORK_RAM_LEN,
            )
        }
    }
}

impl Drop for GenesisPlusGx {
    fn drop(&mut self) {
        unsafe {
            (self.api.unload_game)();
            (self.api.deinit)();
        }
        CALLBACKS.with(|cell| *cell.borrow_mut() = None);
        IN_USE.store(false, Ordering::SeqCst);
    }
}

impl EmulatorBackend for GenesisPlusGx {
    type Pad = Pad;

    fn identity(&self) -> String {
        format!(
            "{} {} (libretro)",
            self.api.library_name, self.api.library_version
        )
    }

    fn run_frame(&mut self, pad: Pad) -> Result<(), BackendError> {
        with_callbacks(|cb| cb.pad = pad);
        unsafe { (self.api.run)() };
        self.frames += 1;
        if let Some(frame) = with_callbacks(|cb| std::mem::take(&mut cb.frame))
            && !frame.rgb.is_empty()
        {
            self.frame = frame;
        }
        Ok(())
    }

    fn frames_run(&self) -> u64 {
        self.frames
    }

    /// The core stores work RAM in host 16-bit word order (`-DLSB_FIRST`):
    /// the byte at 68000 address `A` is `ram[A ^ 1]` (oracle/FORMATS.md).
    fn work_ram(&mut self, out: &mut Vec<u8>) -> Result<(), BackendError> {
        let ram = self.system_ram();
        out.clear();
        out.extend((0..WORK_RAM_LEN).map(|a| ram[a ^ 1]));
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
        let ram = unsafe { (self.api.get_memory_data)(RETRO_MEMORY_SYSTEM_RAM).cast::<u8>() };
        for (i, &value) in bytes.iter().enumerate() {
            unsafe { *ram.add((offset + i) ^ 1) = value };
        }
        Ok(())
    }

    fn save_ram(&mut self) -> Result<Vec<u8>, BackendError> {
        let layout = self.sram.ok_or(BackendError::Unsupported(
            "save RAM: the ROM header declares none",
        ))?;
        // SAFETY: the buffer is the core's, valid while the core is loaded,
        // and nothing else touches it between frames.
        layout.pack(unsafe { core_sram(&self.api, &layout) }?)
    }

    fn frame(&self) -> &Frame {
        &self.frame
    }
}

impl VideoInspect for GenesisPlusGx {
    type State = VdpState;

    fn video_state(&mut self) -> Result<VdpState, BackendError> {
        unsafe {
            let raw_vram = std::slice::from_raw_parts(self.vdp.vram, VRAM_LEN);
            let mut vram = Box::new([0u8; VRAM_LEN]);
            for (a, byte) in vram.iter_mut().enumerate() {
                *byte = raw_vram[a ^ 1];
            }
            let word = |base: *const u8, i: usize| base.cast::<u16>().add(i).read_unaligned();
            let cram = core::array::from_fn::<u16, CRAM_LEN, _>(|i| word(self.vdp.cram, i) & 0x1FF);
            let vsram =
                core::array::from_fn::<u16, VSRAM_LEN, _>(|i| word(self.vdp.vsram, i) & 0x7FF);
            let mut registers = [0u8; REGISTER_COUNT];
            registers.copy_from_slice(std::slice::from_raw_parts(self.vdp.reg, REGISTER_COUNT));
            Ok(VdpState {
                registers: Some(registers),
                vram,
                cram,
                vsram,
            })
        }
    }
}

impl GenesisVideo for GenesisPlusGx {
    /// `MAKE_PIXEL` for 16-bit output (`core/vdp_render.c:491`) applied to
    /// ladder level `h`, then the same 8-bit expansion frames get.
    fn dac(&self) -> DacLadder {
        let level = |h: u16| {
            let p = (h << 12) | ((h >> 3) << 11) | (h << 7) | ((h >> 2) << 5) | (h << 1) | (h >> 3);
            rgb565_to_rgb888(p)
        };
        let ladder = |channel: usize| {
            core::array::from_fn::<u8, LADDER_LEVELS, _>(|h| level(h as u16)[channel])
        };
        DacLadder {
            r: ladder(0),
            g: ladder(1),
            b: ladder(2),
        }
    }
}

impl EventTrace for GenesisPlusGx {
    fn set_trace(&mut self, set: &TraceSet) -> Result<(), BackendError> {
        if !set.pc_watch.is_empty() {
            return Err(BackendError::Unsupported(
                "PC watch (this core build lacks patch 0002)",
            ));
        }
        let hv = self.hv.as_ref().ok_or(BackendError::Unsupported(
            "HV trace (core lacks patch 0001)",
        ))?;
        unsafe {
            (hv.reset)();
            (hv.enable)(i32::from(set.beam_counter_reads));
        }
        Ok(())
    }

    fn drain_trace(&mut self, out: &mut Vec<TraceEvent>) -> Result<(), BackendError> {
        let Some(hv) = self.hv.as_ref() else {
            return Ok(());
        };
        unsafe {
            let dropped = (hv.dropped)();
            if dropped != 0 {
                return Err(BackendError::TraceDropped {
                    dropped: u64::from(dropped),
                });
            }
            for i in 0..(hv.count)() {
                let (mut pc, mut value) = (0, 0);
                if (hv.get)(i, &mut pc, &mut value) == 0 {
                    return Err(core_error("HV trace record vanished"));
                }
                out.push(TraceEvent::BeamCounterRead {
                    pc,
                    value: value as u16,
                });
            }
            (hv.reset)();
        }
        Ok(())
    }
}
