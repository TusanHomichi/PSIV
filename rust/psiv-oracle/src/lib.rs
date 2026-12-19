//! Paired cartridge diagnostics. PSIV owns the tape, the addresses and
//! the stop rule. The shared kit advances independent emulators. Console
//! adapters and all private media stay outside the workspace.
#![forbid(unsafe_code)]

pub mod checks;
mod compare;
pub mod decode_layout;
pub mod fixture;
pub mod force;
pub mod gen_ram_map;
mod host;
pub mod host_binary;
pub mod paths;
pub mod priority_openings;
pub mod reload_frames;
pub mod rng_trace;
pub mod route;
pub mod scene_loads;
pub mod scripts;
pub mod scroll_state;
pub mod ship_flight;
pub mod sweep;
pub mod tape;
pub mod text_decode;
pub mod verify_checks;

pub use compare::{At, Changes, First, Images, Pixel, Report, Source, Stop, Vdp, Work};
use host::{CLOCK, Sampled, counter};
pub use host::{Device, Genesis};
use kit_oracle::backend::EmulatorBackend;
use kit_oracle::lockstep::{RunError, by_counter, run_with_setup};
pub use psiv_core::Tape;
use std::fmt::Display;
use std::num::NonZeroU32;

/// A fixture write immediately before the first attempt at a one-based
/// game step. A video-frame address must be converted by the caller.
#[derive(Clone, Debug)]
pub struct Patch {
    pub step: u64,
    pub offset: usize,
    pub bytes: Vec<u8>,
}

struct Input {
    held: u8,
    at: u64,
    before: String,
    after: String,
}

/// A reference recording made on a fresh instance. Its inputs describe
/// successful pad reads, leaving out every lag frame in the host tape.
pub struct Recording {
    producer: Source,
    frames: u32,
    inputs: Vec<Input>,
    writes: Vec<Patch>,
}
impl Recording {
    #[must_use]
    pub fn len(&self) -> usize {
        self.inputs.len()
    }
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.inputs.is_empty()
    }
    /// Host frame and tape bits for each accepted input in order.
    pub fn reads(&self) -> impl ExactSizeIterator<Item = (u64, u8)> + '_ {
        self.inputs.iter().map(|p| (p.at, p.held))
    }
}

fn validate(writes: &[Patch]) -> Result<(), String> {
    let mut previous = 0;
    for patch in writes {
        let start = patch.offset;
        let end = start.saturating_add(patch.bytes.len());
        if patch.step == 0
            || patch.step < previous
            || start == end
            || end > 65536
            || (start < CLOCK + 2 && end > CLOCK)
        {
            return Err(
                "invalid or unordered game-step write, or write overlaps the clock".to_string(),
            );
        }
        previous = patch.step;
    }
    Ok(())
}

/// Learn which held levels the reference consumes. VInt gates ReadJoypads
/// and the increment of Main_Frame_Count together (ps4.asm:615,623).
/// Replaying by video frame would move presses when the two cores lag at
/// different times. Never turn a write on a lag frame into a repeated one.
pub fn record<B: Genesis>(
    reference: Device<B>,
    tape: &Tape,
    writes: Vec<Patch>,
) -> Result<Recording, String>
where
    B::Error: Display,
{
    validate(&writes)?;
    let frames = tape.steps().iter().try_fold(0_u32, |n, step| {
        n.checked_add(step.frames)
            .ok_or("reference tape exceeds the video frame range")
    })?;
    let mut l = Sampled::start(reference)?;
    let producer = Source::from(l.identity());
    let mut inputs = Vec::new();
    let mut patches = writes.iter().peekable();
    let mut previous = counter(&l.after);
    let mut armed = false;
    for step in tape.steps() {
        let held = step.buttons.tape_bits();
        for _ in 0..step.frames {
            let ordinal = inputs.len() as u64 + 1;
            while let Some(w) = patches.next_if(|p| p.step == ordinal) {
                l.patch(w)?;
                armed = true;
            }
            let at = l.host_frame().checked_add(1).ok_or("host frame overflow")?;
            l.advance(&held)?;
            if l.host_frame() != at {
                return Err("skipped reference video frame".into());
            }
            let now = counter(&l.after);
            if now != previous {
                if now != previous.wrapping_add(1) {
                    return Err(format!(
                        "invalid game counter advance at reference frame {at}"
                    ));
                }
                inputs.push(Input {
                    held,
                    at,
                    before: kit_oracle::sha256(&l.before),
                    after: kit_oracle::sha256(&l.after),
                });
                previous = now;
                armed = false;
            }
            // Only the paired run needs the HV boundary. Keep this
            // reference-only recording bounded even on long battle tapes.
            l.hv()?;
        }
    }
    if armed || patches.next().is_some() {
        return Err("a write names a game step beyond this tape".into());
    }
    if inputs.is_empty() {
        return Err("the reference did not consume any input".into());
    }
    Ok(Recording {
        producer,
        frames,
        inputs,
        writes,
    })
}

#[derive(Debug)]
enum Halt {
    Hv(Stop),
    Invalid(String),
}

/// Replay from two new boots. The reference must reproduce its previously
/// recorded input frames and both adjacent work-RAM snapshots. Keep a
/// partial report at the first HV read so callers can distinguish an
/// unsupported battle from a checked step. All other errors are fatal.
pub fn compare<L: Genesis, R: Genesis>(
    recording: &Recording,
    reference: Device<L>,
    candidate: Device<R>,
    limit: NonZeroU32,
) -> Result<Report, String>
where
    L::Error: Display,
    R::Error: Display,
{
    let mut l = Sampled::start(reference)?;
    let mut r = Sampled::start(candidate)?;
    let mut report = Report::new(&l, &r, recording.frames, recording.len());
    if report.reference != recording.producer {
        return Err("the reference producer or sampling boundary changed".into());
    }
    let mut writes = recording.writes.iter().peekable();
    let result = run_with_setup(
        by_counter(&mut l, Sampled::count),
        by_counter(&mut r, Sampled::count),
        recording.inputs.iter().map(|i| i.held),
        limit,
        |n, _, l, r| {
            while let Some(patch) = writes.next_if(|p| p.step == n) {
                l.patch(patch).map_err(Halt::Invalid)?;
                r.patch(patch).map_err(Halt::Invalid)?;
            }
            Ok(())
        },
        |pos, l, r| {
            let at = At::from(pos);
            let reference_read = l.hv().map_err(Halt::Invalid)?;
            let candidate_read = r.hv().map_err(Halt::Invalid)?;
            // UpdateRNGSeed2 consumes the beam position (ps4.asm:86097).
            // Neither side can establish the other's battle rolls.
            if reference_read || candidate_read {
                return Err(Halt::Hv(Stop {
                    at,
                    reference_read,
                    candidate_read,
                }));
            }
            let pin = &recording.inputs[(pos.input - 1) as usize];
            if pos.reference != pin.at
                || kit_oracle::sha256(&l.before) != pin.before
                || kit_oracle::sha256(&l.after) != pin.after
            {
                return Err(Halt::Invalid(format!(
                    "reference replay changed at game step {}",
                    pos.input
                )));
            }
            report.observe(at, l, r).map_err(Halt::Invalid)
        },
    );
    match result {
        Ok(_) => {}
        Err(RunError::Observation(_, Halt::Hv(stop))) => report.hv_stop = Some(stop),
        Err(RunError::Observation(_, Halt::Invalid(e)) | RunError::Setup(_, Halt::Invalid(e))) => {
            return Err(e);
        }
        Err(e) => return Err(format!("paired replay failed: {e:?}")),
    }
    Ok(report)
}
