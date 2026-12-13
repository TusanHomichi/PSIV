//! Adapt each provider once. The limit, clock and sample order belong to the game.
use kit_oracle::backend::{
    EmulatorBackend, EventTrace, Identity, PatchRam, SaveRam, Video, VideoInspect, WorkRam,
};
use kit_oracle::lockstep::Counter;
use std::fmt::Display;

use crate::{Patch, Vdp, compare::Inverse};

// Main_Frame_Count and VDP_Status_Reg live in the high page of 68000 work
// RAM (ps4.constants.asm:2339,2342). The counter is big endian.
pub(crate) const CLOCK: usize = 0xef1c;
const RAM: usize = 0x10000;

/// Bind a console's types to the comparison. The filter must select only
/// reads of the VDP HV counter. Any observed event ends the paired proof.
/// Channel levels must come from the active backends, in ascending order.
pub struct Device<B: EventTrace + VideoInspect> {
    pub core: B,
    /// Map all eight held tape bits in UDLRABCS order.
    pub pad: fn(u8) -> B::Input,
    pub watch_hv: B::Filter,
    pub levels: [[u8; 15]; 3],
    pub vdp: fn(&B::State) -> Vdp<'_>,
}

/// Capabilities required for a paired run. No emulator code is linked here.
pub trait Genesis: EventTrace + PatchRam + SaveRam + Video + VideoInspect {}
impl<T: EventTrace + PatchRam + SaveRam + Video + VideoInspect> Genesis for T {}

pub(crate) struct Sampled<B: Genesis> {
    pub device: Device<B>,
    pub before: Vec<u8>,
    pub after: Vec<u8>,
    pub colors: Inverse,
    events: Vec<B::Event>,
}

fn read_ram<B: WorkRam>(core: &B, out: &mut Vec<u8>) -> Result<(), String>
where
    B::Error: Display,
{
    out.clear();
    core.work_ram(out).map_err(|e| e.to_string())?;
    if out.len() != RAM {
        return Err(format!(
            "expected {RAM} work RAM bytes, found {}",
            out.len()
        ));
    }
    Ok(())
}

pub(crate) fn counter(bytes: &[u8]) -> u16 {
    u16::from_be_bytes([bytes[CLOCK], bytes[CLOCK + 1]])
}

impl<B: Genesis> Sampled<B>
where
    B::Error: Display,
{
    pub fn start(mut device: Device<B>) -> Result<Self, String> {
        let id = device.core.identity();
        if id.boundary.trim().is_empty()
            || id.producer.trim().is_empty()
            || device.core.host_frame() != 0
        {
            return Err("need a named, freshly booted core at frame zero".to_owned());
        }
        let colors = Inverse::new(device.levels)?;
        let mut after = Vec::new();
        read_ram(&device.core, &mut after)?;
        device
            .core
            .start_trace(&device.watch_hv)
            .map_err(|e| e.to_string())?;
        Ok(Self {
            device,
            after,
            before: Vec::new(),
            colors,
            events: Vec::new(),
        })
    }

    pub fn count(&self) -> Result<Counter, String> {
        Ok(counter(&self.after).into())
    }

    pub fn patch(&mut self, write: &Patch) -> Result<(), String> {
        self.device
            .core
            .patch_ram(write.offset, &write.bytes)
            .map_err(|e| e.to_string())?;
        read_ram(&self.device.core, &mut self.after)?;
        if self
            .after
            .get(write.offset..write.offset + write.bytes.len())
            != Some(&write.bytes[..])
        {
            return Err(format!(
                "write at game step {} did not reach work RAM",
                write.step
            ));
        }
        Ok(())
    }

    pub fn hv(&mut self) -> Result<bool, String> {
        self.events.clear();
        self.device
            .core
            .drain_trace(&mut self.events)
            .map_err(|e| e.to_string())?;
        Ok(!self.events.is_empty())
    }
}

impl<B: Genesis> EmulatorBackend for Sampled<B>
where
    B::Error: Display,
{
    type Input = u8;
    type Error = String;
    fn identity(&self) -> Identity<'_> {
        self.device.core.identity()
    }
    fn host_frame(&self) -> u64 {
        self.device.core.host_frame()
    }
    fn advance(&mut self, held: &u8) -> Result<(), String> {
        let pad = (self.device.pad)(*held);
        self.device.core.advance(&pad).map_err(|e| e.to_string())?;
        // Swap on every video frame, including lag. At the increment this
        // is the final observation under the previous counter, even when
        // the two machines took different numbers of frames to get here.
        std::mem::swap(&mut self.before, &mut self.after);
        read_ram(&self.device.core, &mut self.after)
    }
}
