//! E7 spike runner. Subcommands:
//!
//! - `tape`: one oracle tape through jgenesis and Genesis Plus GX in lockstep,
//!   compared layer by layer every frame; writes a JSON report.
//! - `bench`: one tape through one backend with nothing captured; wall time.
//! - `record-clock`: one tape through Genesis Plus GX alone, writing the pad
//!   each game frame consumed (`clock.rs`), for `tape --jgenesis-input-clock`.
//! - `boot`: power on a SNES or NES cartridge in jgenesis, run a fixed number
//!   of frames, write WRAM and the frame, and print their digests.
//!
//! Outputs are local evidence derived from the ROM: write them under `out/`
//! (ignored), never into the tree.

mod args;
mod clock;
mod compare;
mod hv;
mod ram_map;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use backend_jgenesis::{FrameBoundary, Genesis, Nes, Snes, TickPath};
use backend_libretro::GenesisPlusGx;
use oracle_kit::genesis::{GenesisVideo, Pad};
use oracle_kit::{BootMedia, EmulatorBackend, EventTrace, Frame, SaveStates, TraceEvent, TraceSet};
use psiv_core::Tape;
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::args::{Flags, FramePath, RamPatch};
use crate::clock::{FrameCounter, InputClock};
use crate::compare::{Comparator, Report, StackRegion};
use crate::hv::HvReport;
use crate::ram_map::RamMap;

type Result<T> = std::result::Result<T, String>;

fn read(path: &Path) -> Result<Vec<u8>> {
    std::fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))
}

fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    std::fs::write(path, bytes).map_err(|e| format!("write {}: {e}", path.display()))
}

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn frame_bytes(frame: &Frame) -> Vec<u8> {
    frame.rgb.iter().flatten().copied().collect()
}

/// A binary PPM: the simplest lossless image a viewer opens.
fn ppm(frame: &Frame) -> Vec<u8> {
    let mut out = format!("P6\n{} {}\n255\n", frame.width, frame.height).into_bytes();
    out.extend(frame_bytes(frame));
    out
}

fn load_tape(path: &Path) -> Result<Tape> {
    let text = String::from_utf8(read(path)?).map_err(|e| format!("tape is not UTF-8: {e}"))?;
    Tape::parse(&text).map_err(|e| format!("{}: {e}", path.display()))
}

fn tick_path(flags: &Flags) -> Result<TickPath> {
    match flags.one("--tick").unwrap_or("plain") {
        "plain" => Ok(TickPath::Plain),
        "debug" => Ok(TickPath::Debug),
        other => Err(format!("--tick is plain or debug, not {other}")),
    }
}

fn boundary(flags: &Flags) -> Result<FrameBoundary> {
    match flags.one("--boundary").unwrap_or("rendered") {
        "rendered" => Ok(FrameBoundary::Rendered),
        #[cfg(feature = "upstream-proposals")]
        "vblank" => Ok(FrameBoundary::VblankStart),
        other => Err(format!("--boundary {other} is not available in this build")),
    }
}

fn media(flags: &Flags) -> Result<BootMedia> {
    Ok(BootMedia {
        rom: read(Path::new(flags.required("--rom")?))?,
        save_ram: flags
            .one("--load-sram")
            .map(|p| read(Path::new(p)))
            .transpose()?,
    })
}

#[cfg(feature = "upstream-proposals")]
fn jgenesis_trace(jg: &mut Genesis) -> Option<&mut dyn EventTrace> {
    Some(jg)
}

#[cfg(not(feature = "upstream-proposals"))]
fn jgenesis_trace(_jg: &mut Genesis) -> Option<&mut dyn EventTrace> {
    None
}

#[derive(Serialize)]
struct Timing {
    wall_seconds: f64,
    jgenesis_run_seconds: f64,
    gpgx_run_seconds: f64,
    capture_and_compare_seconds: f64,
}

#[derive(Serialize)]
struct InputClockReport {
    /// Game frames in the recording jgenesis replays from.
    recorded_game_frames: usize,
    /// jgenesis host frames run past the recording's end (pad released).
    jgenesis_frames_past_recording: u64,
}

#[derive(Serialize)]
struct TapeReport {
    tape: String,
    jgenesis: String,
    gpgx: String,
    tick_path: String,
    frame_boundary: String,
    ram_patches: usize,
    sram_preloaded: bool,
    input_clock: Option<InputClockReport>,
    comparison: Report,
    hv: Option<HvReport>,
    timing: Timing,
}

fn run_tape(flags: &Flags) -> Result<()> {
    flags.check_known(&[
        "--tape",
        "--rom",
        "--core",
        "--map",
        "--out",
        "--ram-patch",
        "--load-sram",
        "--hv",
        "--tick",
        "--dump-ram",
        "--write-sram-dir",
        "--boundary",
        "--pc-watch",
        "--timeline",
        "--timeline-field",
        "--jgenesis-input-clock",
    ])?;
    let tape_path = PathBuf::from(flags.required("--tape")?);
    let tape = load_tape(&tape_path)?;
    let map_text =
        String::from_utf8(read(Path::new(flags.required("--map")?))?).map_err(|e| e.to_string())?;
    let map = RamMap::parse(&map_text)?;
    let patches = flags
        .all("--ram-patch")
        .map(RamPatch::parse)
        .collect::<Result<Vec<_>>>()?;
    let dumps = flags
        .all("--dump-ram")
        .map(|s| FramePath::parse("--dump-ram", s))
        .collect::<Result<Vec<_>>>()?;
    let media = media(flags)?;
    let tick = tick_path(flags)?;
    let trace_hv = flags.switch("--hv");
    let pc_watch = flags
        .all("--pc-watch")
        .map(parse_pc)
        .collect::<Result<Vec<_>>>()?;
    let timeline = Timeline::new(flags, &map)?;
    let input_clock = flags
        .one("--jgenesis-input-clock")
        .map(|p| read(Path::new(p)).map(InputClock::from_bytes))
        .transpose()?;
    if input_clock.is_some() && !patches.is_empty() {
        // Patches are keyed to host frames; under the game clock the two
        // cores reach a host frame at different game frames.
        return Err(
            "--ram-patch is host-frame keyed and cannot be combined with --jgenesis-input-clock"
                .into(),
        );
    }
    let mut past_recording = 0u64;

    let started = Instant::now();
    let frame_boundary = boundary(flags)?;
    let mut jg =
        Genesis::power_on(media.clone(), tick, frame_boundary).map_err(|e| e.to_string())?;
    let mut gx = GenesisPlusGx::load(
        Path::new(flags.required("--core")?),
        Path::new(flags.required("--rom")?),
        media.clone(),
    )
    .map_err(|e| e.to_string())?;
    let (jg_dac, gx_dac) = (jg.dac(), gx.dac());
    let tracing = trace_hv || !pc_watch.is_empty();
    let mut hv = tracing.then(HvReport::default);
    if tracing {
        // gpgx has no PC watch (upstream patch 0002 is not in this core), so
        // only jgenesis is asked for one.
        gx.set_trace(&TraceSet {
            beam_counter_reads: trace_hv,
            pc_watch: Vec::new(),
        })
        .map_err(|e| e.to_string())?;
        let set = TraceSet {
            beam_counter_reads: trace_hv,
            pc_watch,
        };
        let trace =
            jgenesis_trace(&mut jg).ok_or("--hv/--pc-watch need the upstream-proposals build")?;
        trace.set_trace(&set).map_err(|e| e.to_string())?;
    }
    let mut timeline = timeline;

    let stack = StackRegion::from_rom(&media.rom, &map)?;
    let mut comparator = Comparator::new(&map, stack);
    let (mut jg_time, mut gx_time) = (Duration::ZERO, Duration::ZERO);
    let (mut jg_ram, mut gx_ram) = (Vec::new(), Vec::new());
    let (mut jg_events, mut gx_events) = (Vec::<TraceEvent>::new(), Vec::<TraceEvent>::new());
    let (mut jg_counter, mut gx_counter) = (FrameCounter::default(), FrameCounter::default());
    for tape_frame in tape.frames() {
        let frame = u64::from(tape_frame.number);
        for patch in patches.iter().filter(|p| p.frame == frame) {
            jg.poke_work_ram(patch.offset, &patch.bytes)
                .map_err(|e| e.to_string())?;
            gx.poke_work_ram(patch.offset, &patch.bytes)
                .map_err(|e| e.to_string())?;
        }
        let pad = Pad(tape_frame.buttons.bits());
        let jg_pad = match &input_clock {
            None => pad,
            Some(clock) => Pad(clock.next_pad(&jg_counter).unwrap_or_else(|| {
                past_recording += 1;
                0
            })),
        };
        let games = (jg_counter.ordinal() + 1, gx_counter.ordinal() + 1);
        let t = Instant::now();
        jg.run_frame(jg_pad).map_err(|e| e.to_string())?;
        jg_time += t.elapsed();
        let t = Instant::now();
        gx.run_frame(pad).map_err(|e| e.to_string())?;
        gx_time += t.elapsed();

        jg.work_ram(&mut jg_ram).map_err(|e| e.to_string())?;
        gx.work_ram(&mut gx_ram).map_err(|e| e.to_string())?;
        comparator.work_ram(frame, &jg_ram, &gx_ram);
        jg_counter
            .advance(&jg_ram)
            .map_err(|e| format!("jgenesis frame {frame}: {e}"))?;
        gx_counter
            .advance(&gx_ram)
            .map_err(|e| format!("gpgx frame {frame}: {e}"))?;
        if let Some(t) = timeline.as_mut() {
            t.row(frame, &jg_ram, &gx_ram);
        }
        let jv = oracle_kit::VideoInspect::video_state(&mut jg).map_err(|e| e.to_string())?;
        let gv = gx_video(&mut gx)?;
        comparator.vdp(frame, &jv, &gv);
        comparator.pixels(frame, (jg.frame(), &jg_dac), (gx.frame(), &gx_dac));
        if let Some(hv) = hv.as_mut() {
            gx_events.clear();
            gx.drain_trace(&mut gx_events).map_err(|e| e.to_string())?;
            let jg_trace = jgenesis_trace(&mut jg);
            let jg_events = match jg_trace {
                Some(trace) => {
                    jg_events.clear();
                    trace
                        .drain_trace(&mut jg_events)
                        .map_err(|e| e.to_string())?;
                    Some(jg_events.as_slice())
                }
                None => None,
            };
            hv.frame(frame, games, jg_events, &gx_events);
        }
        for dump in dumps.iter().filter(|d| d.frame == frame) {
            write(&dump.path.with_extension("jgenesis.bin"), &jg_ram)?;
            write(&dump.path.with_extension("gpgx.bin"), &gx_ram)?;
            write(&dump.path.with_extension("jgenesis.ppm"), &ppm(jg.frame()))?;
            write(&dump.path.with_extension("gpgx.ppm"), &ppm(gx.frame()))?;
        }
        comparator.report.frames = frame;
    }
    let (jg_sram, gx_sram) = (
        jg.save_ram().map_err(|e| e.to_string())?,
        gx.save_ram().map_err(|e| e.to_string())?,
    );
    comparator.report.save_ram_equal = Some(jg_sram == gx_sram);
    if let Some(dir) = flags.one("--write-sram-dir") {
        write(&Path::new(dir).join("jgenesis.sav"), &jg_sram)?;
        write(&Path::new(dir).join("gpgx.sav"), &gx_sram)?;
    }
    if let Some(t) = timeline {
        t.write()?;
    }
    if let Some(hv) = hv.as_mut() {
        hv.finish();
    }
    comparator.finish();
    let wall = started.elapsed();

    let report = TapeReport {
        tape: tape_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        jgenesis: jg.identity(),
        gpgx: gx.identity(),
        tick_path: format!("{tick:?}"),
        frame_boundary: format!("{frame_boundary:?}"),
        ram_patches: patches.len(),
        sram_preloaded: media.save_ram.is_some(),
        input_clock: input_clock.as_ref().map(|c| InputClockReport {
            recorded_game_frames: c.len(),
            jgenesis_frames_past_recording: past_recording,
        }),
        comparison: comparator.report,
        hv,
        timing: Timing {
            wall_seconds: wall.as_secs_f64(),
            jgenesis_run_seconds: jg_time.as_secs_f64(),
            gpgx_run_seconds: gx_time.as_secs_f64(),
            capture_and_compare_seconds: (wall - jg_time - gx_time).as_secs_f64(),
        },
    };
    let json = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
    write(Path::new(flags.required("--out")?), json.as_bytes())?;
    let c = &report.comparison;
    println!(
        "{}: {} frames; first divergence ram={:?} cram={:?} vram={:?} vsram={:?} rgb={:?} ladder={:?}",
        report.tape,
        c.frames,
        c.work_ram.first_divergence,
        c.cram.first_divergence,
        c.vram.first_divergence,
        c.vsram.first_divergence,
        c.pixels_rgb.first_divergence,
        c.pixels_ladder.first_divergence
    );
    Ok(())
}

/// Runs the tape through Genesis Plus GX alone and writes, per game frame,
/// the pad that frame consumed.
fn record_clock(flags: &Flags) -> Result<()> {
    flags.check_known(&["--tape", "--rom", "--core", "--out", "--load-sram"])?;
    let tape = load_tape(Path::new(flags.required("--tape")?))?;
    let media = media(flags)?;
    let mut gx = GenesisPlusGx::load(
        Path::new(flags.required("--core")?),
        Path::new(flags.required("--rom")?),
        media,
    )
    .map_err(|e| e.to_string())?;
    let (mut counter, mut clock, mut ram) =
        (FrameCounter::default(), InputClock::default(), Vec::new());
    for tape_frame in tape.frames() {
        let pad = tape_frame.buttons.bits();
        gx.run_frame(Pad(pad)).map_err(|e| e.to_string())?;
        gx.work_ram(&mut ram).map_err(|e| e.to_string())?;
        if counter
            .advance(&ram)
            .map_err(|e| format!("gpgx frame {}: {e}", tape_frame.number))?
        {
            clock.record(&counter, pad);
        }
    }
    write(Path::new(flags.required("--out")?), clock.as_bytes())?;
    println!(
        "{} host frames, {} game frames recorded",
        gx.frames_run(),
        clock.len()
    );
    Ok(())
}

fn parse_pc(spec: &str) -> Result<u32> {
    u32::from_str_radix(spec.strip_prefix('$').unwrap_or(spec), 16)
        .map_err(|e| format!("--pc-watch {spec}: {e}"))
}

/// `--timeline <csv> --timeline-field <name>...`: the named `ram_map.json`
/// fields from both cores, one row per host frame.
struct Timeline {
    path: PathBuf,
    fields: Vec<(String, usize, usize)>,
    csv: String,
}

impl Timeline {
    fn new(flags: &Flags, map: &RamMap) -> Result<Option<Self>> {
        let Some(path) = flags.one("--timeline") else {
            return match flags.all("--timeline-field").next() {
                Some(_) => Err("--timeline-field needs --timeline".into()),
                None => Ok(None),
            };
        };
        let fields = flags
            .all("--timeline-field")
            .map(|name| {
                let f = map
                    .field(name)
                    .ok_or_else(|| format!("--timeline-field {name}: not in ram_map.json"))?;
                Ok((f.name.clone(), f.offset, f.size))
            })
            .collect::<Result<Vec<_>>>()?;
        if fields.is_empty() {
            return Err("--timeline needs at least one --timeline-field".into());
        }
        let mut csv = String::from("frame");
        for (name, ..) in &fields {
            csv.push_str(&format!(",jg_{name},gx_{name}"));
        }
        csv.push('\n');
        Ok(Some(Self {
            path: PathBuf::from(path),
            fields,
            csv,
        }))
    }

    fn row(&mut self, frame: u64, jg: &[u8], gx: &[u8]) {
        let hex = |ram: &[u8], o: usize, n: usize| {
            ram[o..o + n]
                .iter()
                .map(|b| format!("{b:02X}"))
                .collect::<String>()
        };
        self.csv.push_str(&frame.to_string());
        for &(_, o, n) in &self.fields {
            self.csv
                .push_str(&format!(",{},{}", hex(jg, o, n), hex(gx, o, n)));
        }
        self.csv.push('\n');
    }

    fn write(self) -> Result<()> {
        write(&self.path, self.csv.as_bytes())
    }
}

fn gx_video(gx: &mut GenesisPlusGx) -> Result<oracle_kit::genesis::VdpState> {
    oracle_kit::VideoInspect::video_state(gx).map_err(|e| e.to_string())
}

#[derive(Serialize)]
struct BenchReport {
    backend: String,
    tape: String,
    frames: u64,
    wall_seconds: f64,
    frames_per_second: f64,
    work_ram_sha256: String,
    frame_sha256: String,
}

fn bench_run<B: EmulatorBackend<Pad = Pad>>(
    backend: &mut B,
    tape: &Tape,
) -> Result<(Duration, u64)> {
    let started = Instant::now();
    for tape_frame in tape.frames() {
        backend
            .run_frame(Pad(tape_frame.buttons.bits()))
            .map_err(|e| e.to_string())?;
    }
    Ok((started.elapsed(), backend.frames_run()))
}

fn bench(flags: &Flags) -> Result<()> {
    flags.check_known(&[
        "--backend",
        "--tape",
        "--rom",
        "--core",
        "--tick",
        "--load-sram",
        "--boundary",
    ])?;
    let tape_path = PathBuf::from(flags.required("--tape")?);
    let tape = load_tape(&tape_path)?;
    let media = media(flags)?;
    let mut ram = Vec::new();
    let (identity, (wall, frames), frame) = match flags.required("--backend")? {
        "jgenesis" => {
            let mut b = Genesis::power_on(media, tick_path(flags)?, boundary(flags)?)
                .map_err(|e| e.to_string())?;
            let r = bench_run(&mut b, &tape)?;
            b.work_ram(&mut ram).map_err(|e| e.to_string())?;
            (b.identity(), r, b.frame().clone())
        }
        "gpgx" => {
            let mut b = GenesisPlusGx::load(
                Path::new(flags.required("--core")?),
                Path::new(flags.required("--rom")?),
                media,
            )
            .map_err(|e| e.to_string())?;
            let r = bench_run(&mut b, &tape)?;
            b.work_ram(&mut ram).map_err(|e| e.to_string())?;
            (b.identity(), r, b.frame().clone())
        }
        other => return Err(format!("--backend is jgenesis or gpgx, not {other}")),
    };
    let report = BenchReport {
        backend: identity,
        tape: tape_path.display().to_string(),
        frames,
        wall_seconds: wall.as_secs_f64(),
        frames_per_second: frames as f64 / wall.as_secs_f64(),
        work_ram_sha256: sha256(&ram),
        frame_sha256: sha256(&frame_bytes(&frame)),
    };
    println!(
        "{}",
        serde_json::to_string(&report).map_err(|e| e.to_string())?
    );
    Ok(())
}

#[derive(Serialize)]
struct BootReport {
    backend: String,
    frames: u64,
    frame_size: (u32, u32),
    frame_sha256: String,
    work_ram_sha256: std::result::Result<String, String>,
    save_state_sha256: String,
    wall_seconds: f64,
}

fn boot_run<B: EmulatorBackend + SaveStates>(
    mut backend: B,
    frames: u64,
    out: &Path,
) -> Result<BootReport> {
    let started = Instant::now();
    for _ in 0..frames {
        backend
            .run_frame(B::Pad::default())
            .map_err(|e| e.to_string())?;
    }
    let wall = started.elapsed();
    let mut ram = Vec::new();
    let work_ram_sha256 = match backend.work_ram(&mut ram) {
        Ok(()) => {
            write(&out.join("wram.bin"), &ram)?;
            Ok(sha256(&ram))
        }
        Err(e) => Err(e.to_string()),
    };
    write(&out.join("frame.ppm"), &ppm(backend.frame()))?;
    let state = backend.save_state().map_err(|e| e.to_string())?;
    Ok(BootReport {
        backend: backend.identity(),
        frames: backend.frames_run(),
        frame_size: (backend.frame().width, backend.frame().height),
        frame_sha256: sha256(&frame_bytes(backend.frame())),
        work_ram_sha256,
        save_state_sha256: sha256(&state),
        wall_seconds: wall.as_secs_f64(),
    })
}

fn boot(flags: &Flags) -> Result<()> {
    flags.check_known(&["--console", "--rom", "--frames", "--out", "--ram-seed"])?;
    let seed = flags
        .one("--ram-seed")
        .map(str::parse::<u64>)
        .transpose()
        .map_err(|e| format!("--ram-seed: {e}"))?;
    let frames: u64 = flags
        .required("--frames")?
        .parse()
        .map_err(|e| format!("--frames: {e}"))?;
    let out = PathBuf::from(flags.required("--out")?);
    let media = BootMedia {
        rom: read(Path::new(flags.required("--rom")?))?,
        save_ram: None,
    };
    let report = match flags.required("--console")? {
        "snes" => boot_run(
            Snes::power_on(media, seed).map_err(|e| e.to_string())?,
            frames,
            &out,
        )?,
        "nes" => boot_run(
            Nes::power_on(media, seed).map_err(|e| e.to_string())?,
            frames,
            &out,
        )?,
        other => return Err(format!("--console is snes or nes, not {other}")),
    };
    println!(
        "{}",
        serde_json::to_string(&report).map_err(|e| e.to_string())?
    );
    Ok(())
}

fn main() {
    let mut args = std::env::args().skip(1);
    let command = args.next().unwrap_or_default();
    let result = Flags::parse(args).and_then(|flags| match command.as_str() {
        "tape" => run_tape(&flags),
        "record-clock" => record_clock(&flags),
        "bench" => bench(&flags),
        "boot" => boot(&flags),
        _ => Err("usage: lockstep tape|bench|boot --flag value ...".into()),
    });
    if let Err(e) = result {
        eprintln!("lockstep: {e}");
        std::process::exit(1);
    }
}
