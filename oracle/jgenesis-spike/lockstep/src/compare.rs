//! Layered per-frame comparison: work RAM, then VDP memories, then pixels,
//! with pixels compared both as RGB and as colour-ladder levels so a DAC
//! difference is reported as its own layer, not as a logic divergence.

use std::collections::{BTreeMap, VecDeque};

use oracle_kit::Frame;
use oracle_kit::genesis::{DacLadder, VdpState};
use serde::Serialize;

use crate::ram_map::RamMap;

/// `Main_Frame_Count` (`$FFFFEF1C`, constants:2339): the V-int counter, the
/// game-visible marker frame alignment is measured against.
const MAIN_FRAME_COUNT: usize = 0xEF1C;
/// Frames of RAM history kept to test for a constant frame shift.
const SHIFT_WINDOW: usize = 4;
/// Differing bytes listed for a layer's first divergence.
const LISTED: usize = 24;

#[derive(Debug, Default, Serialize)]
pub struct Layer {
    pub first_divergence: Option<u64>,
    pub frames_differing: u64,
    /// Frames this layer could be compared on (both backends expose it).
    pub frames_compared: u64,
}

impl Layer {
    fn record(&mut self, frame: u64, differs: bool) -> bool {
        self.frames_compared += 1;
        if differs {
            self.frames_differing += 1;
            if self.first_divergence.is_none() {
                self.first_divergence = Some(frame);
                return true;
            }
        }
        false
    }
}

#[derive(Debug, Serialize)]
pub struct ByteDiff {
    pub address: String,
    pub fields: Vec<String>,
    pub jgenesis: u8,
    pub gpgx: u8,
}

#[derive(Debug, Serialize)]
pub struct WordDiff {
    pub index: usize,
    pub jgenesis: u16,
    pub gpgx: u16,
}

#[derive(Debug, Default, Serialize)]
pub struct PixelStats {
    pub width_height: Option<((u32, u32), (u32, u32))>,
    pub jgenesis_off_ladder_pixels: u64,
    pub gpgx_off_ladder_pixels: u64,
    pub first_off_ladder_frame: Option<u64>,
    pub first_ladder_diff_pixels: u64,
}

#[derive(Debug, Default, Serialize)]
pub struct Report {
    pub frames: u64,
    pub work_ram: Layer,
    pub work_ram_first_bytes: Vec<ByteDiff>,
    pub work_ram_differing_bytes_at_first: usize,
    /// Whether, at the first RAM divergence, one side matched the other a few
    /// frames earlier (a frame-boundary shift rather than a behaviour change).
    pub work_ram_shift_at_first: Option<i64>,
    /// Every RAM-map field that ever differed, with the first frame it did.
    pub fields_first_differing: BTreeMap<String, u64>,
    /// Differing bytes no RAM-map field covers, first frame each (first 64).
    pub unmapped_first_differing: BTreeMap<String, u64>,
    /// `Main_Frame_Count` (jgenesis minus gpgx) whenever it changes.
    pub main_frame_count_offsets: Vec<(u64, i32)>,
    pub cram: Layer,
    pub cram_first_words: Vec<WordDiff>,
    pub vsram: Layer,
    pub vram: Layer,
    pub vram_differing_bytes_at_first: usize,
    pub registers: Layer,
    pub pixels_rgb: Layer,
    pub pixels_ladder: Layer,
    pub pixel_stats: PixelStats,
    pub save_ram_equal: Option<bool>,
}

pub struct Comparator<'m> {
    map: &'m RamMap,
    jg_history: VecDeque<Vec<u8>>,
    gx_history: VecDeque<Vec<u8>>,
    last_offset: Option<i32>,
    pub report: Report,
}

fn word(ram: &[u8], offset: usize) -> u16 {
    u16::from_be_bytes([ram[offset], ram[offset + 1]])
}

impl<'m> Comparator<'m> {
    pub fn new(map: &'m RamMap) -> Self {
        Self {
            map,
            jg_history: VecDeque::new(),
            gx_history: VecDeque::new(),
            last_offset: None,
            report: Report::default(),
        }
    }

    pub fn work_ram(&mut self, frame: u64, jg: &[u8], gx: &[u8]) {
        let offset = i32::from(word(jg, MAIN_FRAME_COUNT)) - i32::from(word(gx, MAIN_FRAME_COUNT));
        if self.last_offset != Some(offset) {
            self.report.main_frame_count_offsets.push((frame, offset));
            self.last_offset = Some(offset);
        }

        let differing: Vec<usize> = (0..jg.len()).filter(|&a| jg[a] != gx[a]).collect();
        let first = self.report.work_ram.record(frame, !differing.is_empty());
        if first {
            self.report.work_ram_differing_bytes_at_first = differing.len();
            self.report.work_ram_first_bytes = differing
                .iter()
                .take(LISTED)
                .map(|&a| ByteDiff {
                    address: format!("{:08X}", 0xFFFF_0000u32 | a as u32),
                    fields: self.map.fields_at(a).map(|f| f.name.clone()).collect(),
                    jgenesis: jg[a],
                    gpgx: gx[a],
                })
                .collect();
            self.report.work_ram_shift_at_first = self.shift(jg, gx);
        }
        for &a in &differing {
            let mut named = false;
            for field in self.map.fields_at(a) {
                named = true;
                self.report.fields_first_differing.entry(field.name.clone()).or_insert(frame);
            }
            if !named && self.report.unmapped_first_differing.len() < 64 {
                self.report
                    .unmapped_first_differing
                    .entry(format!("{:08X}", 0xFFFF_0000u32 | a as u32))
                    .or_insert(frame);
            }
        }

        for (history, ram) in [(&mut self.jg_history, jg), (&mut self.gx_history, gx)] {
            if history.len() == SHIFT_WINDOW {
                history.pop_front();
            }
            history.push_back(ram.to_vec());
        }
    }

    /// `Some(k)`: jgenesis now equals gpgx `k` frames ago (k > 0), or gpgx
    /// now equals jgenesis `-k` frames ago (k < 0).
    fn shift(&self, jg: &[u8], gx: &[u8]) -> Option<i64> {
        for k in 1..=self.gx_history.len() {
            if self.gx_history[self.gx_history.len() - k] == jg {
                return Some(k as i64);
            }
            if self.jg_history[self.jg_history.len() - k] == gx {
                return Some(-(k as i64));
            }
        }
        None
    }

    pub fn vdp(&mut self, frame: u64, jg: &VdpState, gx: &VdpState) {
        let cram_diffs: Vec<WordDiff> = (0..jg.cram.len())
            .filter(|&i| jg.cram[i] != gx.cram[i])
            .map(|i| WordDiff { index: i, jgenesis: jg.cram[i], gpgx: gx.cram[i] })
            .collect();
        if self.report.cram.record(frame, !cram_diffs.is_empty()) {
            self.report.cram_first_words = cram_diffs.into_iter().take(LISTED).collect();
        }
        self.report.vsram.record(frame, jg.vsram != gx.vsram);
        let vram_diff = jg.vram.iter().zip(gx.vram.iter()).filter(|(a, b)| a != b).count();
        if self.report.vram.record(frame, vram_diff != 0) {
            self.report.vram_differing_bytes_at_first = vram_diff;
        }
        if let (Some(a), Some(b)) = (jg.registers, gx.registers) {
            self.report.registers.record(frame, a != b);
        }
    }

    pub fn pixels(&mut self, frame: u64, jg: (&Frame, &DacLadder), gx: (&Frame, &DacLadder)) {
        let ((jf, jdac), (gf, gdac)) = (jg, gx);
        let stats = &mut self.report.pixel_stats;
        if (jf.width, jf.height) != (gf.width, gf.height) {
            stats.width_height.get_or_insert(((jf.width, jf.height), (gf.width, gf.height)));
            self.report.pixels_rgb.record(frame, true);
            self.report.pixels_ladder.record(frame, true);
            return;
        }
        self.report.pixels_rgb.record(frame, jf.rgb != gf.rgb);
        let mut ladder_diff = 0u64;
        let mut off = (0u64, 0u64);
        for (&j, &g) in jf.rgb.iter().zip(&gf.rgb) {
            let (jl, gl) = (jdac.levels(j), gdac.levels(g));
            off.0 += u64::from(jl.is_none());
            off.1 += u64::from(gl.is_none());
            if jl.is_none() || gl.is_none() || jl != gl {
                ladder_diff += 1;
            }
        }
        stats.jgenesis_off_ladder_pixels += off.0;
        stats.gpgx_off_ladder_pixels += off.1;
        if off != (0, 0) {
            stats.first_off_ladder_frame.get_or_insert(frame);
        }
        if self.report.pixels_ladder.record(frame, ladder_diff != 0) {
            stats.first_ladder_diff_pixels = ladder_diff;
        }
    }
}
