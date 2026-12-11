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
    /// Watched-PC hits on jgenesis (`--pc-watch`), the trace's positive
    /// control: a watch on `VInt` must hit once per V-interrupt.
    pub jgenesis_pc_hits: Option<u64>,
    pub jgenesis_frames_with_pc_hits: Option<u64>,
    /// Reads at matching positions with the same PC but a different value.
    pub same_pc_value_differs: u64,
    pub same_pc_value_equal: u64,
    pub first_pc_mismatch: Option<Mismatch>,
    pub first_value_mismatch: Option<Mismatch>,
    /// Value deltas (jgenesis minus gpgx, H and V bytes) at UpdateRNGSeed2
    /// reads where both cores executed the same read: (delta, count).
    pub rng_read_deltas: Vec<((i16, i16), u64)>,
    /// `UpdateRNGSeed2` HV reads paired by sequence number across the whole
    /// run, each tagged with the game frame it ran in: the comparison that
    /// survives host-frame offsets (see `clock.rs`).
    pub rng_sequence: Option<RngSequence>,
    #[serde(skip)]
    jg_rng: Vec<(u64, u16)>,
    #[serde(skip)]
    gx_rng: Vec<(u64, u16)>,
}

#[derive(Debug, Serialize)]
pub struct RngPair {
    pub index: usize,
    /// (game frame, HV value) on each core.
    pub jgenesis: (u64, String),
    pub gpgx: (u64, String),
}

#[derive(Debug, Serialize)]
pub struct RngSequence {
    pub jgenesis_reads: usize,
    pub gpgx_reads: usize,
    pub paired: usize,
    /// Pairs read in the same game frame.
    pub same_game_frame: usize,
    pub equal_values: usize,
    pub first_different_game_frame: Option<RngPair>,
    pub first_different_value: Option<RngPair>,
    /// The first pairs, for reading the beam positions side by side.
    pub head: Vec<RngPair>,
    /// (H delta, V delta) jgenesis minus gpgx over pairs in the same game
    /// frame, most common first.
    pub same_frame_deltas: Vec<((i16, i16), usize)>,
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
    /// `jg_game`/`gx_game`: each core's game frame in progress during this
    /// host frame (completed game frames before it, plus one).
    pub fn frame(
        &mut self,
        frame: u64,
        (jg_game, gx_game): (u64, u64),
        jg: Option<&[TraceEvent]>,
        gx: &[TraceEvent],
    ) {
        let gx = reads(gx);
        self.gx_rng.extend(
            gx.iter()
                .filter(|(pc, _)| RNG_HV_PC.contains(pc))
                .map(|&(_, v)| (gx_game, v)),
        );
        if let Some(jg) = jg {
            self.jg_rng.extend(
                reads(jg)
                    .iter()
                    .filter(|(pc, _)| RNG_HV_PC.contains(pc))
                    .map(|&(_, v)| (jg_game, v)),
            );
        }
        self.gpgx_reads += gx.len() as u64;
        self.gpgx_rng_reads += gx.iter().filter(|(pc, _)| RNG_HV_PC.contains(pc)).count() as u64;
        if !gx.is_empty() {
            self.gpgx_frames_with_reads += 1;
            self.first_gpgx_read_frame.get_or_insert(frame);
        }
        let Some(jg) = jg else { return };
        let hits = jg
            .iter()
            .filter(|e| matches!(e, TraceEvent::PcHit { .. }))
            .count() as u64;
        *self.jgenesis_pc_hits.get_or_insert(0) += hits;
        *self.jgenesis_frames_with_pc_hits.get_or_insert(0) += u64::from(hits > 0);
        let jg = reads(jg);
        *self.jgenesis_reads.get_or_insert(0) += jg.len() as u64;
        *self.jgenesis_rng_reads.get_or_insert(0) +=
            jg.iter().filter(|(pc, _)| RNG_HV_PC.contains(pc)).count() as u64;
        for i in 0..jg.len().max(gx.len()) {
            let (j, g) = (jg.get(i), gx.get(i));
            let mismatch = || Mismatch {
                frame,
                index_in_frame: i,
                jgenesis: show(j),
                gpgx: show(g),
            };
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

    /// Pairs the RNG-window reads by sequence number.
    pub fn finish(&mut self) {
        let pair = |index: usize, (jf, jv): (u64, u16), (gf, gv): (u64, u16)| RngPair {
            index,
            jgenesis: (jf, format!("{jv:04X}")),
            gpgx: (gf, format!("{gv:04X}")),
        };
        let pairs: Vec<_> = self
            .jg_rng
            .iter()
            .zip(&self.gx_rng)
            .map(|(&j, &g)| (j, g))
            .collect();
        let mut deltas: Vec<((i16, i16), usize)> = Vec::new();
        for &((jf, jv), (gf, gv)) in &pairs {
            if jf == gf {
                let d = (
                    i16::from((jv >> 8) as u8) - i16::from((gv >> 8) as u8),
                    i16::from(jv as u8) - i16::from(gv as u8),
                );
                match deltas.iter_mut().find(|(k, _)| *k == d) {
                    Some((_, n)) => *n += 1,
                    None => deltas.push((d, 1)),
                }
            }
        }
        deltas.sort_by_key(|&(_, n)| std::cmp::Reverse(n));
        self.rng_sequence = Some(RngSequence {
            jgenesis_reads: self.jg_rng.len(),
            gpgx_reads: self.gx_rng.len(),
            paired: pairs.len(),
            same_game_frame: pairs.iter().filter(|(j, g)| j.0 == g.0).count(),
            equal_values: pairs.iter().filter(|(j, g)| j.1 == g.1).count(),
            first_different_game_frame: pairs
                .iter()
                .position(|(j, g)| j.0 != g.0)
                .map(|i| pair(i, pairs[i].0, pairs[i].1)),
            first_different_value: pairs
                .iter()
                .position(|(j, g)| j.1 != g.1)
                .map(|i| pair(i, pairs[i].0, pairs[i].1)),
            head: pairs
                .iter()
                .take(12)
                .enumerate()
                .map(|(i, &(j, g))| pair(i, j, g))
                .collect(),
            same_frame_deltas: deltas,
        });
    }
}
