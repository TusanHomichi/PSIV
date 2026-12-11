//! Layered per-frame comparison: work RAM, then VDP memories, then pixels,
//! with pixels compared both as RGB and as colour-ladder levels so a DAC
//! difference is reported as its own layer, not as a logic divergence.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use oracle_kit::Frame;
use oracle_kit::genesis::{DacLadder, VdpState};
use serde::Serialize;

use crate::ram_map::RamMap;

/// `Main_Frame_Count` (`$FFFFEF1C`, constants:2339): the V-int counter, the
/// game-visible marker frame alignment is measured against.
pub(crate) const MAIN_FRAME_COUNT: usize = 0xEF1C;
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
    /// Frames the cores rendered at different sizes (not compared further).
    pub size_mismatch_frames: u64,
    /// The first ladder-differing pixel (x, y) on a frame whose CRAM, VRAM
    /// and VSRAM are equal: there the cores drew different pixels from the
    /// same video memory.
    pub first_vdp_equal_ladder_diff: Option<(u64, u32, u32)>,
    /// Each such frame (first [`LISTED`]) with its ladder-differing pixel count.
    pub vdp_equal_ladder_diff_frames: Vec<(u64, u64)>,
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
    /// Work RAM compared per game frame rather than per emulator frame: each
    /// side's last snapshot before its `Main_Frame_Count` advances, matched by
    /// how many times it has advanced. Lag frames that differ between the
    /// cores shift emulator frames but not this.
    pub game_frames: Layer,
    pub game_frame_first: Option<GameFrameDiff>,
    /// Fields that ever differed at a game-frame-aligned sample, first ordinal.
    pub game_frame_fields: BTreeMap<String, u64>,
    pub game_frame_unmapped: BTreeSet<String>,
    /// [`StackRegion`] as bus addresses, and the game-frame comparison with
    /// it left out: what remains is game-visible state.
    pub stack_region: (String, String),
    pub game_frames_outside_stack: Layer,
    pub game_frame_first_outside_stack: Option<GameFrameDiff>,
    /// Distinct unmapped addresses outside the stack that ever differed, and
    /// the earliest few by first differing game frame.
    pub unmapped_outside_stack_addresses: usize,
    pub unmapped_outside_stack_first: Vec<(String, u64)>,
    /// The same addresses by 256-byte page, earliest page first: where in
    /// work RAM unnamed state diverged, and when.
    pub unmapped_outside_stack_pages: Vec<UnmappedPage>,
    /// Emulator frames in which `Main_Frame_Count` did not advance (lag
    /// frames, plus frames where the game does not count), and the first few.
    pub jgenesis_lag_frames: u64,
    pub gpgx_lag_frames: u64,
    pub jgenesis_first_lag_frames: Vec<u64>,
    pub gpgx_first_lag_frames: Vec<u64>,
    /// First emulator frame where one core advanced the count and the other
    /// did not.
    pub first_lag_disagreement: Option<u64>,
    pub cram: Layer,
    pub cram_first_words: Vec<WordDiff>,
    pub vsram: Layer,
    pub vram: Layer,
    pub vram_differing_bytes_at_first: usize,
    pub registers: Layer,
    pub pixels_rgb: Layer,
    pub pixels_ladder: Layer,
    /// The two pixel layers restricted to frames whose CRAM, VRAM and VSRAM
    /// are equal on both cores (registers are not in the test: jgenesis does
    /// not expose them, upstream U5). An RGB difference that the ladder layer
    /// does not show is the DAC alone.
    pub pixels_rgb_vdp_equal: Layer,
    pub pixels_ladder_vdp_equal: Layer,
    pub pixel_stats: PixelStats,
    pub save_ram_equal: Option<bool>,
}

/// Work RAM the 68000 stack occupies: from the end of the last field the
/// map names below the initial stack pointer up to that pointer. The
/// initial SSP is ROM vector 0 (`System_Stack`, `$FFFF4FF0`, `ps4.asm:53`).
/// Interrupt frames push registers here at whatever instruction the
/// interrupt lands on, so cores that differ by a few cycles leave different
/// residue in it without any game-visible difference.
#[derive(Debug, Clone, Copy)]
pub struct StackRegion {
    pub start: usize,
    pub end: usize,
}

impl StackRegion {
    /// # Errors
    ///
    /// A ROM shorter than a vector, an SSP outside work RAM, or no named
    /// field below it.
    pub fn from_rom(rom: &[u8], map: &RamMap) -> Result<Self, String> {
        let ssp = rom
            .get(0..4)
            .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
            .ok_or("ROM has no vector table")?;
        // The 68000 drives 24 address lines; work RAM is $FF0000-$FFFFFF.
        let ssp24 = ssp & 0x00FF_FFFF;
        if ssp24 < 0xFF_0000 {
            return Err(format!("initial SSP ${ssp:08X} is outside work RAM"));
        }
        let end = (ssp24 & 0xFFFF) as usize;
        let start = map
            .fields
            .iter()
            .map(|f| f.offset + f.size)
            .filter(|&e| e <= end)
            .max()
            .ok_or("no ram_map field lies below the initial SSP")?;
        Ok(Self { start, end })
    }

    fn contains(&self, offset: usize) -> bool {
        (self.start..self.end).contains(&offset)
    }
}

/// Unmapped work RAM outside the stack that differed, one 256-byte page.
#[derive(Debug, Serialize)]
pub struct UnmappedPage {
    /// Bus address of the page's first byte.
    pub page: String,
    /// Distinct addresses in the page that ever differed.
    pub bytes: usize,
    /// The earliest game frame any of them differed, and the emulator frame
    /// each core sampled it at.
    pub first_ordinal: u64,
    pub jgenesis_frame: u64,
    pub gpgx_frame: u64,
}

#[derive(Debug, Serialize)]
pub struct GameFrameDiff {
    pub ordinal: u64,
    pub jgenesis_frame: u64,
    pub gpgx_frame: u64,
    pub differing_bytes: usize,
    pub bytes: Vec<ByteDiff>,
}

/// One side's game-frame sampler.
#[derive(Default)]
struct GameClock {
    count: Option<u16>,
    ordinal: u64,
    last: Option<(u64, Vec<u8>)>,
    finished: VecDeque<(u64, u64, Vec<u8>)>,
}

impl GameClock {
    fn sample(&mut self, frame: u64, ram: &[u8]) {
        let count = word(ram, MAIN_FRAME_COUNT);
        if self.count.is_some_and(|c| c != count)
            && let Some((last_frame, last)) = self.last.take()
        {
            self.ordinal += 1;
            self.finished.push_back((self.ordinal, last_frame, last));
        }
        self.count = Some(count);
        self.last = Some((frame, ram.to_vec()));
    }
}

pub struct Comparator<'m> {
    map: &'m RamMap,
    jg_history: VecDeque<Vec<u8>>,
    gx_history: VecDeque<Vec<u8>>,
    last_offset: Option<i32>,
    jg_clock: GameClock,
    gx_clock: GameClock,
    stack: StackRegion,
    /// Set by [`Self::vdp`] for the frame [`Self::pixels`] compares next.
    vdp_equal: bool,
    /// Unmapped outside-stack address -> (first ordinal, jgenesis frame, gpgx frame).
    unmapped_outside_stack: BTreeMap<usize, (u64, u64, u64)>,
    pub report: Report,
}

fn word(ram: &[u8], offset: usize) -> u16 {
    u16::from_be_bytes([ram[offset], ram[offset + 1]])
}

impl<'m> Comparator<'m> {
    pub fn new(map: &'m RamMap, stack: StackRegion) -> Self {
        let bus = |o: usize| format!("{:08X}", 0xFFFF_0000u32 | o as u32);
        let report = Report {
            stack_region: (bus(stack.start), bus(stack.end - 1)),
            ..Report::default()
        };
        Self {
            map,
            jg_history: VecDeque::new(),
            gx_history: VecDeque::new(),
            last_offset: None,
            jg_clock: GameClock::default(),
            gx_clock: GameClock::default(),
            stack,
            vdp_equal: false,
            unmapped_outside_stack: BTreeMap::new(),
            report,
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
                self.report
                    .fields_first_differing
                    .entry(field.name.clone())
                    .or_insert(frame);
            }
            if !named && self.report.unmapped_first_differing.len() < 64 {
                self.report
                    .unmapped_first_differing
                    .entry(format!("{:08X}", 0xFFFF_0000u32 | a as u32))
                    .or_insert(frame);
            }
        }

        let (jo, go) = (self.jg_clock.ordinal, self.gx_clock.ordinal);
        self.jg_clock.sample(frame, jg);
        self.gx_clock.sample(frame, gx);
        let (jlag, glag) = (self.jg_clock.ordinal == jo, self.gx_clock.ordinal == go);
        let r = &mut self.report;
        for (lag, count, first) in [
            (
                jlag,
                &mut r.jgenesis_lag_frames,
                &mut r.jgenesis_first_lag_frames,
            ),
            (glag, &mut r.gpgx_lag_frames, &mut r.gpgx_first_lag_frames),
        ] {
            if lag {
                *count += 1;
                if first.len() < 16 {
                    first.push(frame);
                }
            }
        }
        if jlag != glag {
            r.first_lag_disagreement.get_or_insert(frame);
        }
        self.game_frames();

        for (history, ram) in [(&mut self.jg_history, jg), (&mut self.gx_history, gx)] {
            if history.len() == SHIFT_WINDOW {
                history.pop_front();
            }
            history.push_back(ram.to_vec());
        }
    }

    fn byte_diffs(&self, jg: &[u8], gx: &[u8], differing: &[usize]) -> Vec<ByteDiff> {
        differing
            .iter()
            .take(LISTED)
            .map(|&a| ByteDiff {
                address: format!("{:08X}", 0xFFFF_0000u32 | a as u32),
                fields: self.map.fields_at(a).map(|f| f.name.clone()).collect(),
                jgenesis: jg[a],
                gpgx: gx[a],
            })
            .collect()
    }

    fn game_frames(&mut self) {
        while !self.jg_clock.finished.is_empty() && !self.gx_clock.finished.is_empty() {
            let (ordinal, jf, jram) = self.jg_clock.finished.pop_front().expect("checked");
            let (_, gf, gram) = self.gx_clock.finished.pop_front().expect("checked");
            let differing: Vec<usize> = (0..jram.len()).filter(|&a| jram[a] != gram[a]).collect();
            if self
                .report
                .game_frames
                .record(ordinal, !differing.is_empty())
            {
                self.report.game_frame_first = Some(GameFrameDiff {
                    ordinal,
                    jgenesis_frame: jf,
                    gpgx_frame: gf,
                    differing_bytes: differing.len(),
                    bytes: self.byte_diffs(&jram, &gram, &differing),
                });
            }
            let outside: Vec<usize> = differing
                .iter()
                .copied()
                .filter(|&a| !self.stack.contains(a))
                .collect();
            if self
                .report
                .game_frames_outside_stack
                .record(ordinal, !outside.is_empty())
            {
                self.report.game_frame_first_outside_stack = Some(GameFrameDiff {
                    ordinal,
                    jgenesis_frame: jf,
                    gpgx_frame: gf,
                    differing_bytes: outside.len(),
                    bytes: self.byte_diffs(&jram, &gram, &outside),
                });
            }
            for &a in &outside {
                if self.map.fields_at(a).next().is_none() {
                    self.unmapped_outside_stack
                        .entry(a)
                        .or_insert((ordinal, jf, gf));
                }
            }
            for &a in &differing {
                let mut named = false;
                for field in self.map.fields_at(a) {
                    named = true;
                    self.report
                        .game_frame_fields
                        .entry(field.name.clone())
                        .or_insert(ordinal);
                }
                if !named && self.report.game_frame_unmapped.len() < 64 {
                    self.report
                        .game_frame_unmapped
                        .insert(format!("{:08X}", 0xFFFF_0000u32 | a as u32));
                }
            }
        }
    }

    /// Closes the report: the unmapped-outside-stack summary.
    pub fn finish(&mut self) {
        let bus = |a: usize| format!("{:08X}", 0xFFFF_0000u32 | a as u32);
        let mut pages: BTreeMap<usize, UnmappedPage> = BTreeMap::new();
        for (&a, &(ordinal, jf, gf)) in &self.unmapped_outside_stack {
            let page = pages.entry(a & !0xFF).or_insert_with(|| UnmappedPage {
                page: bus(a & !0xFF),
                bytes: 0,
                first_ordinal: ordinal,
                jgenesis_frame: jf,
                gpgx_frame: gf,
            });
            page.bytes += 1;
            if ordinal < page.first_ordinal {
                (page.first_ordinal, page.jgenesis_frame, page.gpgx_frame) = (ordinal, jf, gf);
            }
        }
        let mut pages: Vec<UnmappedPage> = pages.into_values().collect();
        pages.sort_by(|a, b| (a.first_ordinal, &a.page).cmp(&(b.first_ordinal, &b.page)));
        self.report.unmapped_outside_stack_pages = pages;

        let mut first: Vec<(usize, u64)> = self
            .unmapped_outside_stack
            .iter()
            .map(|(&a, &(o, ..))| (a, o))
            .collect();
        first.sort_by_key(|&(a, o)| (o, a));
        self.report.unmapped_outside_stack_addresses = first.len();
        self.report.unmapped_outside_stack_first = first
            .into_iter()
            .take(LISTED)
            .map(|(a, o)| (bus(a), o))
            .collect();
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
            .map(|i| WordDiff {
                index: i,
                jgenesis: jg.cram[i],
                gpgx: gx.cram[i],
            })
            .collect();
        let cram_equal = cram_diffs.is_empty();
        if self.report.cram.record(frame, !cram_diffs.is_empty()) {
            self.report.cram_first_words = cram_diffs.into_iter().take(LISTED).collect();
        }
        self.report.vsram.record(frame, jg.vsram != gx.vsram);
        let vram_diff = jg
            .vram
            .iter()
            .zip(gx.vram.iter())
            .filter(|(a, b)| a != b)
            .count();
        if self.report.vram.record(frame, vram_diff != 0) {
            self.report.vram_differing_bytes_at_first = vram_diff;
        }
        self.vdp_equal = cram_equal && jg.vsram == gx.vsram && vram_diff == 0;
        if let (Some(a), Some(b)) = (jg.registers, gx.registers) {
            self.report.registers.record(frame, a != b);
        }
    }

    pub fn pixels(&mut self, frame: u64, jg: (&Frame, &DacLadder), gx: (&Frame, &DacLadder)) {
        let ((jf, jdac), (gf, gdac)) = (jg, gx);
        let stats = &mut self.report.pixel_stats;
        if (jf.width, jf.height) != (gf.width, gf.height) {
            stats
                .width_height
                .get_or_insert(((jf.width, jf.height), (gf.width, gf.height)));
            stats.size_mismatch_frames += 1;
            self.report.pixels_rgb.record(frame, true);
            self.report.pixels_ladder.record(frame, true);
            return;
        }
        self.report.pixels_rgb.record(frame, jf.rgb != gf.rgb);
        let mut ladder_diff = 0u64;
        let mut first_diff = None;
        let mut off = (0u64, 0u64);
        for (i, (&j, &g)) in jf.rgb.iter().zip(&gf.rgb).enumerate() {
            let (jl, gl) = (jdac.levels(j), gdac.levels(g));
            off.0 += u64::from(jl.is_none());
            off.1 += u64::from(gl.is_none());
            if jl.is_none() || gl.is_none() || jl != gl {
                first_diff.get_or_insert(i);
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
        if self.vdp_equal {
            self.report
                .pixels_rgb_vdp_equal
                .record(frame, jf.rgb != gf.rgb);
            self.report
                .pixels_ladder_vdp_equal
                .record(frame, ladder_diff != 0);
            if ladder_diff != 0 && stats.vdp_equal_ladder_diff_frames.len() < LISTED {
                stats
                    .vdp_equal_ladder_diff_frames
                    .push((frame, ladder_diff));
            }
            if let Some(i) = first_diff
                && stats.first_vdp_equal_ladder_diff.is_none()
            {
                let width = jf.width as usize;
                stats.first_vdp_equal_ladder_diff =
                    Some((frame, (i % width) as u32, (i / width) as u32));
            }
        }
    }
}
