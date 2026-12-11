//! HV-counter read traces from both cores, compared read by read.

use oracle_kit::TraceEvent;
use serde::Serialize;

/// `UpdateRNGSeed2`'s HV read (`ps4.asm:86097`, ROM `$04239E`); the core
/// reports a PC inside this window for it (`oracle/host/rng_trace.c:81`).
const RNG_HV_PC: std::ops::RangeInclusive<u32> = 0x04_239E..=0x04_23A6;

#[derive(Debug, Serialize)]
pub struct Mismatch {
    pub frame: u64,
    pub index_in_frame: usize,
    pub jgenesis: Option<(String, String)>,
    pub gpgx: Option<(String, String)>,
}

#[derive(Debug, Default, Serialize)]
pub struct HvReport {
    pub gpgx_reads: u64,
    pub gpgx_rng_reads: u64,
    pub gpgx_frames_with_reads: u64,
    pub first_gpgx_read_frame: Option<u64>,
    /// `None` when the jgenesis build cannot trace (upstream change U2).
    pub jgenesis_reads: Option<u64>,
    pub jgenesis_rng_reads: Option<u64>,
    /// Reads at matching positions with the same PC but a different value.
    pub same_pc_value_differs: u64,
    pub same_pc_value_equal: u64,
    pub first_pc_mismatch: Option<Mismatch>,
    pub first_value_mismatch: Option<Mismatch>,
    /// Value deltas (jgenesis minus gpgx, H and V bytes) at UpdateRNGSeed2
    /// reads where both cores executed the same read: (delta, count).
    pub rng_read_deltas: Vec<((i16, i16), u64)>,
}

fn reads(events: &[TraceEvent]) -> Vec<(u32, u16)> {
    events
        .iter()
        .filter_map(|e| match *e {
            TraceEvent::BeamCounterRead { pc, value } => Some((pc, value)),
            TraceEvent::PcHit { .. } => None,
        })
        .collect()
}

fn show(read: Option<&(u32, u16)>) -> Option<(String, String)> {
    read.map(|(pc, v)| (format!("{pc:06X}"), format!("{v:04X}")))
}

impl HvReport {
    pub fn frame(&mut self, frame: u64, jg: Option<&[TraceEvent]>, gx: &[TraceEvent]) {
        let gx = reads(gx);
        self.gpgx_reads += gx.len() as u64;
        self.gpgx_rng_reads += gx.iter().filter(|(pc, _)| RNG_HV_PC.contains(pc)).count() as u64;
        if !gx.is_empty() {
            self.gpgx_frames_with_reads += 1;
            self.first_gpgx_read_frame.get_or_insert(frame);
        }
        let Some(jg) = jg else { return };
        let jg = reads(jg);
        *self.jgenesis_reads.get_or_insert(0) += jg.len() as u64;
        *self.jgenesis_rng_reads.get_or_insert(0) +=
            jg.iter().filter(|(pc, _)| RNG_HV_PC.contains(pc)).count() as u64;
        for i in 0..jg.len().max(gx.len()) {
            let (j, g) = (jg.get(i), gx.get(i));
            let mismatch = || Mismatch { frame, index_in_frame: i, jgenesis: show(j), gpgx: show(g) };
            match (j, g) {
                (Some(&(jpc, jv)), Some(&(gpc, gv))) if jpc == gpc => {
                    if jv == gv {
                        self.same_pc_value_equal += 1;
                    } else {
                        self.same_pc_value_differs += 1;
                        if self.first_value_mismatch.is_none() {
                            self.first_value_mismatch = Some(mismatch());
                        }
                    }
                    if RNG_HV_PC.contains(&jpc) {
                        let delta = (
                            i16::from((jv >> 8) as u8) - i16::from((gv >> 8) as u8),
                            i16::from(jv as u8) - i16::from(gv as u8),
                        );
                        match self.rng_read_deltas.iter_mut().find(|(d, _)| *d == delta) {
                            Some((_, n)) => *n += 1,
                            None => self.rng_read_deltas.push((delta, 1)),
                        }
                    }
                }
                _ => {
                    if self.first_pc_mismatch.is_none() {
                        self.first_pc_mismatch = Some(mismatch());
                    }
                }
            }
        }
    }
}
