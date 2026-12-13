//! Two synthetic cores with different color curves and independent lag.
//! All schedules and data in this test are invented.
use std::{cell::RefCell, num::NonZeroU32, rc::Rc};

use kit_oracle::Rgb24;
use kit_oracle::backend::{
    EmulatorBackend, EventTrace, Identity, PatchRam, SaveRam, Video, VideoInspect, WorkRam,
};
use psiv_oracle::{At, Device, Patch, Recording, Tape, Vdp, compare, record};

const MAIN: usize = 0xef1c;
type Seen = Rc<RefCell<Vec<u8>>>;

struct Memory {
    vram: Vec<u8>,
    cram: [u16; 64],
    vsram: [u16; 40],
}

struct Host {
    frame: u64,
    name: &'static str,
    increments: Vec<u16>,
    seen: Seen,
    patches: Seen,
    ram: Vec<u8>,
    battery: Option<Vec<u8>>,
    hv_frame: u64,
    armed: bool,
    pending: bool,
    rgb: Vec<u8>,
    width: usize,
    vram: usize,
    fault: Option<(u64, usize, u8)>,
    pixel: Option<(u64, usize, u8)>,
    ignore_patch: bool,
}

impl EmulatorBackend for Host {
    type Input = u8;
    type Error = &'static str;
    fn identity(&self) -> Identity<'_> {
        Identity {
            producer: self.name,
            boundary: "test frame",
        }
    }
    fn host_frame(&self) -> u64 {
        self.frame
    }
    fn advance(&mut self, held: &u8) -> Result<(), Self::Error> {
        let step = self
            .increments
            .get(self.frame as usize)
            .copied()
            .unwrap_or(0);
        self.frame += 1;
        self.seen.borrow_mut().push(*held);
        let count = u16::from_be_bytes(self.ram[MAIN..MAIN + 2].try_into().unwrap());
        self.ram[MAIN..MAIN + 2].copy_from_slice(&count.wrapping_add(step).to_be_bytes());
        if step != 0 {
            self.ram[9] = *held;
        }
        if let Some((n, i, value)) = self.fault
            && n == self.frame
        {
            self.ram[i] = value;
        }
        if let Some((n, i, value)) = self.pixel
            && n == self.frame
        {
            self.rgb[i] = value;
        }
        self.pending |= self.armed && self.frame == self.hv_frame;
        Ok(())
    }
}
impl Video for Host {
    fn video(&self) -> Result<Rgb24<'_>, Self::Error> {
        Rgb24::new(self.width, 4 / self.width, &self.rgb).map_err(|_| "bad image")
    }
}
impl WorkRam for Host {
    fn work_ram(&self, out: &mut Vec<u8>) -> Result<(), Self::Error> {
        out.clone_from(&self.ram);
        Ok(())
    }
}
impl PatchRam for Host {
    fn patch_ram(&mut self, offset: usize, bytes: &[u8]) -> Result<(), Self::Error> {
        self.patches.borrow_mut().push(self.frame as u8);
        if !self.ignore_patch {
            self.ram[offset..offset + bytes.len()].copy_from_slice(bytes);
        }
        Ok(())
    }
}
impl SaveRam for Host {
    fn save_ram(&mut self) -> Result<Option<Vec<u8>>, Self::Error> {
        Ok(self.battery.clone())
    }
}
impl EventTrace for Host {
    type Filter = bool;
    type Event = ();
    fn start_trace(&mut self, filter: &bool) -> Result<(), Self::Error> {
        self.armed = *filter;
        Ok(())
    }
    fn drain_trace(&mut self, out: &mut Vec<()>) -> Result<(), Self::Error> {
        if std::mem::take(&mut self.pending) {
            out.push(());
        }
        Ok(())
    }
}
impl VideoInspect for Host {
    type State = Memory;
    fn video_state(&mut self) -> Result<Memory, Self::Error> {
        let mut vram = vec![0; 65536];
        vram[self.vram] = 1;
        Ok(Memory {
            vram,
            cram: [0; 64],
            vsram: [0; 40],
        })
    }
}

fn host(steps: &[u16], scale: u8) -> Device<Host> {
    let mut ram = vec![0; 65536];
    ram[MAIN..MAIN + 2].copy_from_slice(&u16::MAX.to_be_bytes());
    let rgb = (0..12u8).map(|p| p * scale).collect();
    let core = Host {
        frame: 0,
        name: "synthetic",
        increments: steps.to_vec(),
        ram,
        seen: Seen::default(),
        patches: Seen::default(),
        battery: Some(vec![0; 8192]),
        hv_frame: 0,
        armed: false,
        pending: false,
        rgb,
        width: 2,
        vram: 0,
        fault: None,
        pixel: None,
        ignore_patch: false,
    };
    Device {
        core,
        pad: |b| b,
        watch_hv: true,
        levels: [std::array::from_fn(|i| i as u8 * scale); 3],
        vdp: |s| Vdp {
            vram: &s.vram,
            cram: &s.cram,
            vsram: &s.vsram,
        },
    }
}
fn reference() -> Device<Host> {
    host(&[0, 1, 1, 0, 1], 2)
}
fn candidate() -> Device<Host> {
    host(&[1, 0, 0, 1, 1], 3)
}
fn tape() -> Tape {
    Tape::parse("1 .\n1 URC\n1 S\n1 .\n1 DBA").unwrap()
}
fn recorded() -> Recording {
    record(reference(), &tape(), vec![]).unwrap()
}
fn limit() -> NonZeroU32 {
    NonZeroU32::new(4).unwrap()
}

#[test]
fn the_clock_skips_unused_levels_wraps_and_holds_the_consumed_buttons() {
    let log = recorded();
    assert_eq!(
        log.reads().collect::<Vec<_>>(),
        [(2, 0x49), (3, 0x80), (5, 0x32)]
    );
    let l = reference();
    let r = candidate();
    let left = l.core.seen.clone();
    let right = r.core.seen.clone();
    let result = compare(&log, l, r, limit()).unwrap();
    assert_eq!(&*left.borrow(), &[0x49, 0x49, 0x80, 0x32, 0x32]);
    assert_eq!(&*right.borrow(), &[0x49, 0x80, 0x80, 0x80, 0x32]);
    assert!(result.matches());
    assert_eq!(result.compared, 3);
    assert_eq!(result.different_host_frames, 2);
    assert_eq!(
        result.last_pair.unwrap(),
        At {
            step: 3,
            reference: 5,
            candidate: 5
        }
    );
    assert_eq!(serde_json::to_value(&result).unwrap()["scheduled"], 3);
}

#[test]
fn a_patch_is_applied_once_on_each_host_even_during_lag() {
    let writes = vec![Patch {
        step: 2,
        offset: 32,
        bytes: vec![1, 2],
    }];
    let input = reference();
    let calls = input.core.patches.clone();
    let log = record(input, &tape(), writes).unwrap();
    let l = reference();
    let r = candidate();
    let left = l.core.patches.clone();
    let right = r.core.patches.clone();
    assert!(compare(&log, l, r, limit()).unwrap().matches());
    assert_eq!(&*calls.borrow(), &[2]);
    assert_eq!(&*left.borrow(), &[2]);
    assert_eq!(&*right.borrow(), &[1]);
    let mut bad = candidate();
    bad.core.ignore_patch = true;
    assert!(
        compare(&log, reference(), bad, limit())
            .unwrap_err()
            .contains("did not reach")
    );
}

#[test]
fn reject_writes_over_the_clock_out_of_bounds_or_on_unreached_steps() {
    for (step, offset, n) in [
        (0, 2, 1),
        (4, 2, 1),
        (1, MAIN - 1, 2),
        (1, MAIN + 1, 1),
        (1, 65535, 2),
        (1, usize::MAX, 1),
        (2, 0, 0),
    ] {
        assert!(
            record(
                reference(),
                &tape(),
                vec![Patch {
                    step,
                    offset,
                    bytes: vec![1; n]
                }]
            )
            .is_err()
        );
    }
    let writes = vec![
        Patch {
            step: 2,
            offset: 0,
            bytes: vec![1],
        },
        Patch {
            step: 1,
            offset: 3,
            bytes: vec![1],
        },
    ];
    assert!(record(reference(), &tape(), writes).is_err());
    assert!(
        record(
            host(&[1, 0], 2),
            &tape(),
            vec![Patch {
                step: 2,
                offset: 3,
                bytes: vec![1]
            }]
        )
        .is_err()
    );
}

#[test]
fn even_a_read_during_lag_stops_before_the_affected_pair() {
    for (left, right) in [(true, false), (false, true), (true, true)] {
        let mut l = reference();
        let mut r = candidate();
        if left {
            l.core.hv_frame = 3;
        }
        if right {
            r.core.hv_frame = 2;
        }
        let l_steps = l.core.seen.clone();
        let r_steps = r.core.seen.clone();
        let report = compare(&recorded(), l, r, limit()).unwrap();
        assert!(!report.matches());
        assert_eq!(report.compared, 1);
        let stop = report.hv_stop.unwrap();
        assert_eq!(
            stop.at,
            At {
                step: 2,
                reference: 3,
                candidate: 4
            }
        );
        assert_eq!((stop.reference_read, stop.candidate_read), (left, right));
        assert_eq!((l_steps.borrow().len(), r_steps.borrow().len()), (3, 4));
    }
}

#[test]
fn ram_uses_the_last_snapshot_before_the_read_and_also_keeps_the_current_one() {
    let mut r = candidate();
    // Third video frame is the second skipped interrupt. The next
    // consumed button overwrites it before the end of that frame.
    r.core.fault = Some((3, 9, 7));
    let out = compare(&recorded(), reference(), r, limit()).unwrap();
    assert!(!out.matches());
    assert_eq!(out.previous_work.other.first.unwrap().offset, 9);
    assert_eq!(out.previous_work.other.first.unwrap().at.step, 2);
    assert_eq!(out.previous_work.all.differing_steps, 1);
    assert_eq!(out.current_work.all.differing_steps, 0);
}

#[test]
fn diagnostic_subsets_never_erase_a_ram_difference() {
    for (offset, byte, expected) in [
        (0x4711, 1, 3),
        (0x4712, 1, 0),
        (0x4fef, 1, 0),
        (0x4ff0, 1, 3),
        (0x5000, 2, 1),
        (0x52ff, 2, 1),
        (0x5300, 2, 3),
        (0xef23, 0x20, 2),
        (0xef23, 0x21, 3),
        (71, 9, 3),
    ] {
        let mut r = candidate();
        r.core.fault = Some((4, offset, byte));
        let out = compare(&recorded(), reference(), r, limit()).unwrap();
        assert!(!out.matches());
        let w = out.current_work;
        assert_eq!(w.all.first.unwrap().at.step, 2);
        let pieces = [w.stack, w.sound, w.collision_bit, w.other];
        assert_eq!(pieces[expected].first.unwrap().offset, offset);
        assert_eq!(pieces.iter().map(|p| p.differing_steps).sum::<u64>(), 2);
    }
}

#[test]
fn pixel_differences_name_the_game_step_both_video_frames_and_the_pixel() {
    for changed in [false, true] {
        let mut r = candidate();
        r.core.pixel = Some((4, 11, 0));
        if changed {
            r.core.vram = 1;
        }
        let out = compare(&recorded(), reference(), r, limit()).unwrap();
        assert!(!out.matches());
        let p = out.video.first.unwrap();
        assert_eq!(
            p.at,
            At {
                step: 2,
                reference: 3,
                candidate: 4
            }
        );
        assert_eq!((p.x, p.y), (1, 1));
        assert_eq!(p.equal_video_memory, !changed);
        assert_eq!(out.video.differing_pixels, 2);
        assert_eq!(out.video.differing_steps, 2);
        assert_eq!(out.video.vram.differing_steps, if changed { 3 } else { 0 });
        assert_eq!(
            out.video.differing_steps_with_equal_video_memory,
            if changed { 0 } else { 2 }
        );
    }
}

#[test]
fn equal_pixels_cannot_hide_a_vdp_or_save_difference() {
    let mut r = candidate();
    r.core.vram = 3;
    let out = compare(&recorded(), reference(), r, limit()).unwrap();
    assert!(!out.matches());
    assert_eq!(out.video.vram.first.unwrap().offset, 0);
    assert_eq!(out.video.differing_steps, 0);
    let mut r = candidate();
    r.core.battery.as_mut().unwrap()[8191] = 6;
    let out = compare(&recorded(), reference(), r, limit()).unwrap();
    assert!(!out.matches());
    assert_eq!(out.saves.first.unwrap().offset, 8191);
    assert_eq!(out.final_save_equal, Some(false));
}

#[test]
fn malformed_observations_and_unreproducible_references_are_errors() {
    let inputs = recorded();
    for i in 0..10 {
        let mut l = reference();
        let mut r = candidate();
        match i {
            0 => r.core.ram.clear(),
            1 => r.core.width = 1,
            2 => r.core.rgb[0] = 255,
            3 => r.levels[1][4] = 0,
            4 => r.core.battery = None,
            5 => r.core.battery = Some(vec![0; 16384]),
            6 => l.core.name = "changed",
            7 => l.core.fault = Some((3, 0, 1)),
            8 => l.core.increments = vec![1, 1, 1],
            9 => l.core.frame = 2,
            _ => unreachable!(),
        }
        assert!(compare(&inputs, l, r, limit()).is_err(), "case {i}");
    }
}

#[test]
fn too_many_video_frames_are_refused_before_replay() {
    let tape = Tape::parse("4294967295 .\n1 A").unwrap();
    let reference = reference();
    let calls = reference.core.seen.clone();
    assert!(record(reference, &tape, vec![]).is_err());
    assert!(calls.borrow().is_empty());
}

#[test]
fn a_stall_or_skipped_counter_does_not_count_as_a_shorter_route() {
    for increments in [vec![0; 5], vec![2, 1, 1]] {
        assert!(record(host(&increments, 2), &tape(), vec![]).is_err());
        assert!(compare(&recorded(), reference(), host(&increments, 3), limit()).is_err());
    }
}
