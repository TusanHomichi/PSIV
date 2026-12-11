//! E7 spike runner. Subcommands:
//!
//! - `tape`: one oracle tape through jgenesis and Genesis Plus GX in lockstep,
//!   compared layer by layer every frame; writes a JSON report.
//! - `bench`: one tape through one backend with nothing captured; wall time.
//! - `boot`: power on a SNES or NES cartridge in jgenesis, run a fixed number
//!   of frames, write WRAM and the frame, and print their digests.
//!
//! Outputs are local evidence derived from the ROM: write them under `out/`
//! (ignored), never into the tree.

mod args;
mod compare;
mod hv;
mod ram_map;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use backend_jgenesis::{Genesis, Nes, Snes, TickPath};
use backend_libretro::GenesisPlusGx;
use oracle_kit::genesis::{GenesisVideo, Pad};
use oracle_kit::{BootMedia, EmulatorBackend, EventTrace, Frame, SaveStates, TraceEvent, TraceSet};
use psiv_core::Tape;
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::args::{Flags, FramePath, RamPatch};
use crate::compare::{Comparator, Report};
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
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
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

fn media(flags: &Flags) -> Result<BootMedia> {
    Ok(BootMedia {
        rom: read(Path::new(flags.required("--rom")?))?,
        save_ram: flags.one("--load-sram").map(|p| read(Path::new(p))).transpose()?,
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
struct TapeReport {
    tape: String,
    jgenesis: String,
    gpgx: String,
    tick_path: String,
    ram_patches: usize,
    sram_preloaded: bool,
    comparison: Report,
    hv: Option<HvReport>,
    timing: Timing,
}

fn run_tape(flags: &Flags) -> Result<()> {
    flags.check_known(&[
        "--tape", "--rom", "--core", "--map", "--out", "--ram-patch", "--load-sram", "--hv",
        "--tick", "--dump-ram", "--write-sram-dir",
    ])?;
    let tape_path = PathBuf::from(flags.required("--tape")?);
    let tape = load_tape(&tape_path)?;
    let map_text = String::from_utf8(read(Path::new(flags.required("--map")?))?).map_err(|e| e.to_string())?;
    let map = RamMap::parse(&map_text)?;
    let patches = flags.all("--ram-patch").map(RamPatch::parse).collect::<Result<Vec<_>>>()?;
    let dumps = flags.all("--dump-ram").map(|s| FramePath::parse("--dump-ram", s)).collect::<Result<Vec<_>>>()?;
    let media = media(flags)?;
    let tick = tick_path(flags)?;
    let trace_hv = flags.switch("--hv");

    let started = Instant::now();
    let mut jg = Genesis::power_on(media.clone(), tick).map_err(|e| e.to_string())?;
    let mut gx = GenesisPlusGx::load(Path::new(flags.required("--core")?), Path::new(flags.required("--rom")?), media.clone()).map_err(|e| e.to_string())?;
    let (jg_dac, gx_dac) = (jg.dac(), gx.dac());
    let mut hv = trace_hv.then(HvReport::default);
    if trace_hv {
        let set = TraceSet { beam_counter_reads: true, pc_watch: Vec::new() };
        gx.set_trace(&set).map_err(|e| e.to_string())?;
        if let Some(trace) = jgenesis_trace(&mut jg) {
            trace.set_trace(&set).map_err(|e| e.to_string())?;
        }
    }

    let mut comparator = Comparator::new(&map);
    let (mut jg_time, mut gx_time) = (Duration::ZERO, Duration::ZERO);
    let (mut jg_ram, mut gx_ram) = (Vec::new(), Vec::new());
    let (mut jg_events, mut gx_events) = (Vec::<TraceEvent>::new(), Vec::<TraceEvent>::new());
    for tape_frame in tape.frames() {
        let frame = u64::from(tape_frame.number);
        for patch in patches.iter().filter(|p| p.frame == frame) {
            jg.poke_work_ram(patch.offset, &patch.bytes).map_err(|e| e.to_string())?;
            gx.poke_work_ram(patch.offset, &patch.bytes).map_err(|e| e.to_string())?;
        }
        let pad = Pad(tape_frame.buttons.bits());
        let t = Instant::now();
        jg.run_frame(pad).map_err(|e| e.to_string())?;
        jg_time += t.elapsed();
        let t = Instant::now();
        gx.run_frame(pad).map_err(|e| e.to_string())?;
        gx_time += t.elapsed();

        jg.work_ram(&mut jg_ram).map_err(|e| e.to_string())?;
        gx.work_ram(&mut gx_ram).map_err(|e| e.to_string())?;
        comparator.work_ram(frame, &jg_ram, &gx_ram);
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
                    trace.drain_trace(&mut jg_events).map_err(|e| e.to_string())?;
                    Some(jg_events.as_slice())
                }
                None => None,
            };
            hv.frame(frame, jg_events, &gx_events);
        }
        for dump in dumps.iter().filter(|d| d.frame == frame) {
            write(&dump.path.with_extension("jgenesis.bin"), &jg_ram)?;
            write(&dump.path.with_extension("gpgx.bin"), &gx_ram)?;
            write(&dump.path.with_extension("jgenesis.ppm"), &ppm(jg.frame()))?;
            write(&dump.path.with_extension("gpgx.ppm"), &ppm(gx.frame()))?;
        }
        comparator.report.frames = frame;
    }
    let (jg_sram, gx_sram) = (jg.save_ram().map_err(|e| e.to_string())?, gx.save_ram().map_err(|e| e.to_string())?);
    comparator.report.save_ram_equal = Some(jg_sram == gx_sram);
    if let Some(dir) = flags.one("--write-sram-dir") {
        write(&Path::new(dir).join("jgenesis.sav"), &jg_sram)?;
        write(&Path::new(dir).join("gpgx.sav"), &gx_sram)?;
    }
    let wall = started.elapsed();

    let report = TapeReport {
        tape: tape_path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        jgenesis: jg.identity(),
        gpgx: gx.identity(),
        tick_path: format!("{tick:?}"),
        ram_patches: patches.len(),
        sram_preloaded: media.save_ram.is_some(),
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
        report.tape, c.frames, c.work_ram.first_divergence, c.cram.first_divergence,
        c.vram.first_divergence, c.vsram.first_divergence, c.pixels_rgb.first_divergence,
        c.pixels_ladder.first_divergence
    );
    Ok(())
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

fn bench_run<B: EmulatorBackend<Pad = Pad>>(backend: &mut B, tape: &Tape) -> Result<(Duration, u64)> {
    let started = Instant::now();
    for tape_frame in tape.frames() {
        backend.run_frame(Pad(tape_frame.buttons.bits())).map_err(|e| e.to_string())?;
    }
    Ok((started.elapsed(), backend.frames_run()))
}

fn bench(flags: &Flags) -> Result<()> {
    flags.check_known(&["--backend", "--tape", "--rom", "--core", "--tick", "--load-sram"])?;
    let tape_path = PathBuf::from(flags.required("--tape")?);
    let tape = load_tape(&tape_path)?;
    let media = media(flags)?;
    let mut ram = Vec::new();
    let (identity, (wall, frames), frame) = match flags.required("--backend")? {
        "jgenesis" => {
            let mut b = Genesis::power_on(media, tick_path(flags)?).map_err(|e| e.to_string())?;
            let r = bench_run(&mut b, &tape)?;
            b.work_ram(&mut ram).map_err(|e| e.to_string())?;
            (b.identity(), r, b.frame().clone())
        }
        "gpgx" => {
            let mut b = GenesisPlusGx::load(Path::new(flags.required("--core")?), Path::new(flags.required("--rom")?), media).map_err(|e| e.to_string())?;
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
    println!("{}", serde_json::to_string(&report).map_err(|e| e.to_string())?);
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

fn boot_run<B: EmulatorBackend + SaveStates>(mut backend: B, frames: u64, out: &Path) -> Result<BootReport> {
    let started = Instant::now();
    for _ in 0..frames {
        backend.run_frame(B::Pad::default()).map_err(|e| e.to_string())?;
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
    flags.check_known(&["--console", "--rom", "--frames", "--out"])?;
    let frames: u64 = flags.required("--frames")?.parse().map_err(|e| format!("--frames: {e}"))?;
    let out = PathBuf::from(flags.required("--out")?);
    let media = BootMedia { rom: read(Path::new(flags.required("--rom")?))?, save_ram: None };
    let report = match flags.required("--console")? {
        "snes" => boot_run(Snes::power_on(media).map_err(|e| e.to_string())?, frames, &out)?,
        "nes" => boot_run(Nes::power_on(media).map_err(|e| e.to_string())?, frames, &out)?,
        other => return Err(format!("--console is snes or nes, not {other}")),
    };
    println!("{}", serde_json::to_string(&report).map_err(|e| e.to_string())?);
    Ok(())
}

fn main() {
    let mut args = std::env::args().skip(1);
    let command = args.next().unwrap_or_default();
    let result = Flags::parse(args).and_then(|flags| match command.as_str() {
        "tape" => run_tape(&flags),
        "bench" => bench(&flags),
        "boot" => boot(&flags),
        _ => Err("usage: lockstep tape|bench|boot --flag value ...".into()),
    });
    if let Err(e) = result {
        eprintln!("lockstep: {e}");
        std::process::exit(1);
    }
}
