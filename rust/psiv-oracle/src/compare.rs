//! All mismatches count. The breakdown helps investigate the first one on
//! each layer without printing work RAM, save bytes or palette contents.
use crate::host::{Genesis, Sampled};
use kit_oracle::Rgb24;
use kit_oracle::backend::{EmulatorBackend, Identity};
use kit_oracle::lockstep::Position;
use serde::Serialize;
use std::fmt::Display;

/// Canonical VDP memories. VRAM is in bus order, CRAM is packed BBBGGGRRR
/// and VSRAM contains the implemented low eleven bits of each word.
pub struct Vdp<'a> {
    pub vram: &'a [u8],
    pub cram: &'a [u16],
    pub vsram: &'a [u16],
}

impl Vdp<'_> {
    fn check(&self) -> Result<(), String> {
        if self.vram.len() != 65536
            || self.cram.len() != 64
            || self.vsram.len() != 40
            || self.cram.iter().any(|&v| v > 0x1ff)
            || self.vsram.iter().any(|&v| v > 0x7ff)
        {
            return Err("invalid VDP memory dimensions or packing".to_string());
        }
        Ok(())
    }
}

pub(crate) struct Inverse([[u8; 256]; 3]);
impl Inverse {
    pub fn new(levels: [[u8; 15]; 3]) -> Result<Self, String> {
        let mut table = [[u8::MAX; 256]; 3];
        for (row, values) in table.iter_mut().zip(levels) {
            if !values.windows(2).all(|p| p[0] < p[1]) {
                return Err("DAC levels must be strictly increasing".into());
            }
            for (i, c) in values.into_iter().enumerate() {
                row[usize::from(c)] = i as u8;
            }
        }
        Ok(Self(table))
    }
    fn pixel(&self, rgb: [u8; 3]) -> Result<[u8; 3], String> {
        let levels = std::array::from_fn(|i| self.0[i][usize::from(rgb[i])]);
        if levels.contains(&u8::MAX) {
            return Err("channel is off the active DAC ladder".into());
        }
        Ok(levels)
    }
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Source {
    pub producer: String,
    pub boundary: String,
}
impl From<Identity<'_>> for Source {
    fn from(id: Identity<'_>) -> Self {
        Self {
            producer: id.producer.to_owned(),
            boundary: id.boundary.to_owned(),
        }
    }
}

/// One-based input ordinal and the video frames on which the cores read it.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
pub struct At {
    pub step: u64,
    pub reference: u64,
    pub candidate: u64,
}
impl From<Position> for At {
    fn from(p: Position) -> Self {
        Self {
            step: p.input,
            reference: p.reference,
            candidate: p.candidate,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
pub struct First {
    pub at: At,
    /// Byte offset in RAM or VRAM, word offset in CRAM or VSRAM.
    pub offset: usize,
}

#[derive(Default, Debug, Serialize, PartialEq, Eq)]
pub struct Changes {
    pub differing_steps: u64,
    pub first: Option<First>,
}
impl Changes {
    fn record(&mut self, at: At, where_: Option<usize>) {
        if let Some(offset) = where_ {
            self.first.get_or_insert(First { at, offset });
            self.differing_steps += 1;
        }
    }
}

#[derive(Default, Debug, Serialize, PartialEq, Eq)]
pub struct Work {
    pub all: Changes,
    pub stack: Changes,
    pub sound: Changes,
    pub collision_bit: Changes,
    pub other: Changes,
}

impl Work {
    fn sample(&mut self, at: At, a: &[u8], b: &[u8]) {
        if a == b {
            return;
        }
        let (mut stack, mut sound, mut collision, mut other) = (None, None, None, None);
        let mut first = None;
        for (i, (&l, &r)) in a.iter().zip(b).enumerate() {
            if l == r {
                continue;
            }
            first.get_or_insert(i);
            // See the game-clock notes for the stack boundary, driver
            // pages and VDP_Status_Reg. No category is excluded from all.
            let field = match i {
                0x4712..0x4ff0 => &mut stack,
                0x5000..0x5300 => &mut sound,
                0xef23 if l ^ r == 0x20 => &mut collision,
                _ => &mut other,
            };
            field.get_or_insert(i);
        }
        self.all.record(at, first);
        self.stack.record(at, stack);
        self.sound.record(at, sound);
        self.collision_bit.record(at, collision);
        self.other.record(at, other);
    }
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct Pixel {
    pub at: At,
    pub x: usize,
    pub y: usize,
    pub equal_video_memory: bool,
}

#[derive(Default, Debug, Serialize, PartialEq, Eq)]
pub struct Images {
    pub vram: Changes,
    pub cram: Changes,
    pub vsram: Changes,
    pub differing_steps: u64,
    pub differing_pixels: u64,
    pub differing_steps_with_equal_video_memory: u64,
    pub first: Option<Pixel>,
}

fn differing<T: Eq>(a: &[T], b: &[T]) -> Option<usize> {
    if a == b {
        return None;
    }
    Some(
        a.iter()
            .zip(b)
            .position(|(l, r)| l != r)
            .unwrap_or_else(|| a.len().min(b.len())),
    )
}

impl Images {
    fn memory(&mut self, at: At, l: Vdp<'_>, r: Vdp<'_>) -> Result<bool, String> {
        l.check()?;
        r.check()?;
        let v = differing(l.vram, r.vram);
        let c = differing(l.cram, r.cram);
        let s = differing(l.vsram, r.vsram);
        self.vram.record(at, v);
        self.cram.record(at, c);
        self.vsram.record(at, s);
        Ok(v.is_none() && c.is_none() && s.is_none())
    }
    fn pixels(
        &mut self,
        at: At,
        left: (Rgb24<'_>, &Inverse),
        right: (Rgb24<'_>, &Inverse),
        same: bool,
    ) -> Result<(), String> {
        let (a, l) = left;
        let (b, r) = right;
        let size = a.bounds();
        if size != b.bounds() {
            return Err(format!("display sizes disagree at game step {}", at.step));
        }
        let mut count = 0;
        for (y, (row1, row2)) in a
            .rows(size)
            .map_err(|e| e.to_string())?
            .zip(b.rows(size).map_err(|e| e.to_string())?)
            .enumerate()
        {
            for (x, (&p, &q)) in row1
                .as_chunks::<3>()
                .0
                .iter()
                .zip(row2.as_chunks::<3>().0)
                .enumerate()
            {
                if l.pixel(p)? != r.pixel(q)? {
                    self.first.get_or_insert(Pixel {
                        at,
                        x,
                        y,
                        equal_video_memory: same,
                    });
                    count += 1;
                }
            }
        }
        if count > 0 {
            self.differing_pixels += count;
            self.differing_steps += 1;
            self.differing_steps_with_equal_video_memory += u64::from(same);
        }
        Ok(())
    }
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct Stop {
    pub at: At,
    pub reference_read: bool,
    pub candidate_read: bool,
}

/// An observation stopped at an HV read has no verdict for the read or
/// any subsequent step. The two snapshot clocks are both reported.
#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct Report {
    pub reference: Source,
    pub candidate: Source,
    pub reference_tape_frames: u32,
    pub scheduled: u64,
    pub compared: u64,
    pub last_pair: Option<At>,
    pub different_host_frames: u64,
    pub previous_work: Work,
    pub current_work: Work,
    pub video: Images,
    pub saves: Changes,
    pub final_save_equal: Option<bool>,
    pub hv_stop: Option<Stop>,
}

impl Report {
    pub(crate) fn new(
        l: &impl EmulatorBackend,
        r: &impl EmulatorBackend,
        frames: u32,
        steps: usize,
    ) -> Self {
        Self {
            reference: l.identity().into(),
            candidate: r.identity().into(),
            reference_tape_frames: frames,
            scheduled: steps as u64,
            compared: 0,
            last_pair: None,
            different_host_frames: 0,
            previous_work: Work::default(),
            current_work: Work::default(),
            video: Images::default(),
            saves: Changes::default(),
            final_save_equal: None,
            hv_stop: None,
        }
    }

    /// Requires every layer at every scheduled step, including scratch
    /// locations and battery RAM during initialization. Lag and unequal
    /// raw color curves alone are expected when comparing different cores.
    #[must_use]
    pub fn matches(&self) -> bool {
        self.compared != 0
            && self.compared == self.scheduled
            && self.hv_stop.is_none()
            && self.previous_work.all.first.is_none()
            && self.current_work.all.first.is_none()
            && self.video.vram.first.is_none()
            && self.video.cram.first.is_none()
            && self.video.vsram.first.is_none()
            && self.video.first.is_none()
            && self.saves.first.is_none()
    }

    pub(crate) fn observe<L: Genesis, R: Genesis>(
        &mut self,
        at: At,
        l: &mut Sampled<L>,
        r: &mut Sampled<R>,
    ) -> Result<(), String>
    where
        L::Error: Display,
        R::Error: Display,
    {
        self.previous_work.sample(at, &l.before, &r.before);
        self.current_work.sample(at, &l.after, &r.after);
        let ld = &mut l.device;
        let rd = &mut r.device;
        let a = ld.core.video_state().map_err(|e| e.to_string())?;
        let b = rd.core.video_state().map_err(|e| e.to_string())?;
        let same = self.video.memory(at, (ld.vdp)(&a), (rd.vdp)(&b))?;
        self.video.pixels(
            at,
            (ld.core.video().map_err(|e| e.to_string())?, &l.colors),
            (rd.core.video().map_err(|e| e.to_string())?, &r.colors),
            same,
        )?;
        let a = ld.core.save_ram().map_err(|e| e.to_string())?;
        let b = rd.core.save_ram().map_err(|e| e.to_string())?;
        let (Some(a), Some(b)) = (a, b) else {
            return Err("missing cartridge save RAM".into());
        };
        if a.len() != 8192 || b.len() != 8192 {
            return Err("expected 8192 packed save bytes per core".into());
        }
        let diff = differing(&a, &b);
        self.saves.record(at, diff);
        self.final_save_equal = Some(diff.is_none());
        self.different_host_frames += u64::from(at.reference != at.candidate);
        self.compared += 1;
        self.last_pair = Some(at);
        Ok(())
    }
}
