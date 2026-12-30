//! Per-frame cartridge map programs. Source/order census: docs/field/MAP_UPDATES.md.

use std::collections::BTreeMap;
use std::sync::Arc;

use psiv_core::battle::{Rng2, Rolls};
use psiv_core::{CameraPlane, Flag};
use psiv_data::{MapRecord, PalettePhase, PaletteWrite, ScrollMode, UpdateBank, UpdateProgram};

use crate::Runtime;

/// A source routine whose required native input does not exist (#41).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsupportedMapUpdate {
    /// Table index.
    pub index: u8,
    /// Absent buffer/subsystem, as recorded by extraction.
    pub missing: String,
}

/// Exact sparse word writes to the scroll staging buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScrollWrite {
    /// Byte displacement in the retail staging buffer.
    pub offset: u16,
    /// Raw word, preserving signed two's-complement values.
    pub word: u16,
}

/// Read-only map-update presentation and volatile field state. The palette
/// words the programs write live in the runtime's CRAM model
/// ([`crate::Runtime::cram`]), their one writer.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct MapUpdateView {
    /// $ECF2, $ECF3 and $ECFF. Byte arithmetic always wraps.
    pub counters: [u8; 3],
    /// Last field frame that actually called RunMapUpdates.
    pub last_frame: Option<u16>,
    /// Number of calls since the map was loaded/refreshed.
    pub calls: u64,
    /// Scroll staging-buffer writes from the most recent call.
    pub scroll_writes: Vec<ScrollWrite>,
    /// The writes target VSRAM rather than the horizontal-scroll table.
    pub vertical_scroll: bool,
    /// Live Random_Battles_Flag override, if an update writes it.
    pub random_battles: Option<bool>,
    /// Active tile-DMA art-cycle frame (`0` = base tileset; `1..` = alternate
    /// `art_cycle_images` frames for Garuberk Tower eyes, `#101`).
    pub tile_art_frame: u8,
    /// Active conveyor-belt chunk blits `(chunk_x, chunk_y, atlas_tile_index)`
    /// produced by `$11` (`MapUpdate_VahFortConveyorBelts`) and `$12`
    /// (`MapUpdate_WpnPlntConveyorBelts`), `#99`.
    pub belt_blits: Vec<(u32, u32, u32)>,
    /// Monotonic revision bumped whenever `belt_blits` changes.
    pub belt_revision: u64,
    /// Missing native inputs, surfaced rather than approximated.
    pub unsupported: Vec<UnsupportedMapUpdate>,
    /// Pre-indexed `chunk_id -> atlas_tile_index` for `ConveyorBelts` updates,
    /// built once on map load instead of scanning `patch_tiles.tiles` every even frame.
    belt_tile_by_chunk: Option<Arc<BTreeMap<u16, u32>>>,
}

impl MapUpdateView {
    pub(crate) fn loaded(record: &MapRecord) -> Self {
        let has_belts = record
            .map_updates
            .iter()
            .flatten()
            .any(|entry| matches!(entry.program, UpdateProgram::ConveyorBelts { .. }));
        let belt_tile_by_chunk = has_belts
            .then_some(record.patch_tiles.as_ref())
            .flatten()
            .map(|atlas| {
                let mut index = BTreeMap::new();
                for tile in &atlas.tiles {
                    if let Some(chunk_id) = tile.chunk_id {
                        // Match `Iterator::find` first-match semantics.
                        index.entry(chunk_id).or_insert(tile.index);
                    }
                }
                Arc::new(index)
            });
        Self {
            unsupported: record
                .map_updates
                .iter()
                .flatten()
                .filter_map(|entry| {
                    if let UpdateProgram::Unsupported { missing } = &entry.program {
                        Some(UnsupportedMapUpdate {
                            index: entry.index,
                            missing: missing.clone(),
                        })
                    } else {
                        None
                    }
                })
                .collect(),
            belt_tile_by_chunk,
            ..Self::default()
        }
    }

    fn scroll(&mut self, offset: u16, word: u16) {
        self.scroll_writes.push(ScrollWrite { offset, word });
    }
}

fn writes(cram: &mut crate::cram::Cram, writes: &[PaletteWrite]) {
    for write in writes {
        cram.write(usize::from(write.slot), write.word);
    }
}

/// `MapUpdate_TheEdgePart2_PalLine2` (`$055CDA`) / `EdgeLine` step: on frames
/// with `Main_Frame_Count & 3 == 0`, writes the active frame's backdrop and
/// line-2 entries and advances `$FFFFECF3` (`counters[1]`), wrapping to 0.
fn step_edge_line(
    cram: &mut crate::cram::Cram,
    view: &mut MapUpdateView,
    frames: u16,
    table: &[Vec<PaletteWrite>],
) {
    if table.is_empty() {
        return;
    }
    if frames & 3 == 0 {
        // The counter is shared with other programs and kept across loads:
        // one a longer table left restarts here.
        if usize::from(view.counters[1]) >= table.len() {
            view.counters[1] = 0;
        }
        writes(cram, &table[usize::from(view.counters[1])]);
        view.counters[1] = view.counters[1].wrapping_add(1);
        if usize::from(view.counters[1]) >= table.len() {
            view.counters[1] = 0;
        }
    }
}

/// Retail wave-scroll step (`loc_55D1E` / `loc_55D78` / unsigned scroll):
/// advances its counter (`$FFFFECF2` for unsigned, `$FFFFECFF` for signed and
/// vertical), populates `scroll_writes`, and for `ScrollMode::Vertical`
/// writes `scroll_writes[0].word` into `Camera_Y_Pos_FG`.
fn step_scroll(
    camera: &mut psiv_core::Camera,
    view: &mut MapUpdateView,
    mode: ScrollMode,
    samples: &[u8],
) {
    let counter = if mode == ScrollMode::Unsigned { 0 } else { 2 };
    view.counters[counter] = view.counters[counter].wrapping_add(1);
    let phase = view.counters[counter];
    let (fg_x, _) = camera.position_on(CameraPlane::Foreground);
    let (_, bg_y) = camera.position_on(CameraPlane::Background);
    view.vertical_scroll = mode == ScrollMode::Vertical;
    let count = if view.vertical_scroll { 20 } else { 256 };
    for row in 0..count {
        let stride = match mode {
            ScrollMode::Unsigned => 0x60,
            ScrollMode::Signed => 4,
            ScrollMode::Vertical => 0x2C,
        };
        let sample = samples[usize::from(phase.wrapping_add((row * stride) as u8))];
        let displacement = match mode {
            ScrollMode::Unsigned => i16::from(sample >> 3),
            ScrollMode::Signed => (i16::from(sample as i8) >> 4) - 16,
            ScrollMode::Vertical => i16::from(sample as i8) >> 5,
        };
        if view.vertical_scroll {
            view.scroll(row * 4, displacement as u16);
            view.scroll(row * 4 + 2, bg_y as u16);
        } else {
            view.scroll(row * 4, (fg_x as i16).wrapping_neg() as u16);
            view.scroll(row * 4 + 2, displacement as u16);
        }
    }
    if view.vertical_scroll {
        camera.write_y_word(CameraPlane::Foreground, view.scroll_writes[0].word);
    }
}

/// Live state for `Cutscene_ProfoundDarkness`'s 600-pass `loc_78ECE` loop
/// (`$078ECE..$078F3D`, US `revision > 0`).
pub(crate) struct ProfoundDarknessLoop {
    /// Remaining `loc_78ED4` passes; stays `Some` with `left == 0` through
    /// the final pass's frame so the vertical scroll and `Camera_Y_Pos_FG`
    /// remain observable until the release tick clears them (`$078E76`).
    left: u16,
    /// Retail `d6` countdown (`moveq #$10, d6`, reloaded from `UpdateRNGSeed2`).
    countdown: u16,
    /// Extracted 256-byte `loc_423B4` wave table used by `loc_55D78`, located
    /// once from the loaded pack when the loop starts.
    scroll_samples: Option<Vec<u8>>,
    /// Pre-loop camera frozen for sprite placement and viewport framing:
    /// `loc_78ECE` rewrites `Camera_Y_Pos_FG` via `loc_55D78` without calling
    /// `Field_UpdateObjects` or rebuilding the VDP sprite table, so party
    /// sprites stay stationary at their pre-loop screen coordinates.
    sprite_camera: psiv_core::Camera,
}

impl ProfoundDarknessLoop {
    pub(crate) const fn sprite_camera(&self) -> &psiv_core::Camera {
        &self.sprite_camera
    }
}

fn find_scroll_samples(data: &psiv_data::GameData, current: psiv_data::MapId) -> Option<Vec<u8>> {
    let from = |record: &MapRecord| -> Option<Vec<u8>> {
        record.map_updates.as_deref()?.iter().find_map(|entry| {
            if let UpdateProgram::Scroll { samples, .. } = &entry.program
                && samples.len() == 256
            {
                Some(samples.clone())
            } else {
                None
            }
        })
    };
    data.map(current)
        .and_then(from)
        .or_else(|| data.maps().find_map(|(_, record)| from(record)))
}

/// Retail `loc_55864` / `loc_6F91E` / `loc_6F9BC`: ping-pong `$FFFFECF2`
/// (`counters[0]`) across `0..frame_count` using `$FFFFECF3` (`counters[1]`)
/// as direction (`0` = up, `1` = down), holding each endpoint for one step on
/// reversal (`1, 2, 2, 1, 0, 0, ...` starting from `(0, 0)`).
pub(crate) fn step_tile_dma_ping_pong(counters: &mut [u8; 3], frame_count: u8) -> u8 {
    let max = frame_count.saturating_sub(1);
    if counters[1] == 0 {
        let next = counters[0].wrapping_add(1);
        if next <= max {
            counters[0] = next;
        } else {
            counters[0] = max;
            counters[1] = counters[1].wrapping_add(1) & 1;
        }
    } else {
        let next = counters[0].wrapping_sub(1);
        if (next as i8) >= 0 {
            counters[0] = next;
        } else {
            counters[0] = 0;
            counters[1] = counters[1].wrapping_add(1) & 1;
        }
    }
    counters[0]
}

fn flag(bank: UpdateBank, id: u8) -> Flag {
    match bank {
        UpdateBank::Event => Flag::event(u16::from(id)),
        UpdateBank::Chest => Flag::chest(u16::from(id)),
        UpdateBank::Temp => Flag::temp(u16::from(id)),
    }
}

impl Runtime {
    /// Run once at the retail update point, never as a vblank side effect.
    pub(crate) fn run_map_updates(&mut self) {
        let y = self.scene_party_actor(0).map_or_else(
            || (crate::geometry::driver_of(self.party.leader()).y >> 16) as u16,
            |actor| {
                ((i32::from(actor.cell.y) - 1) * 16
                    + actor
                        .render_offset_16ths(self.party.leader().step_frames())
                        .1) as u16
            },
        );
        let Some(record) = self.data.map(psiv_data::MapId(self.map.id().0)) else {
            return;
        };
        let Some(updates) = &record.map_updates else {
            return;
        };
        let crate::EffectOutcome {
            updates: view,
            cram,
            ..
        } = &mut self.effects;
        view.last_frame = Some(self.frames);
        view.calls += 1;
        view.scroll_writes.clear();
        view.vertical_scroll = false;
        for entry in updates {
            match &entry.program {
                UpdateProgram::Noop | UpdateProgram::Unsupported { .. } => {}
                UpdateProgram::Palette {
                    gates,
                    bypass,
                    cycles,
                    stopped,
                } => {
                    let active = bypass
                        .is_some_and(|id| self.game.is_set(Flag::event(u16::from(id))))
                        || gates
                            .iter()
                            .all(|g| self.game.is_set(flag(g.bank, g.flag)) == g.set);
                    if !active {
                        writes(cram, stopped);
                        continue;
                    }
                    for cycle in cycles {
                        let clock = if cycle.timer {
                            view.counters[0] = view.counters[0].wrapping_add(1);
                            u16::from(view.counters[0])
                        } else {
                            self.frames
                        };
                        if clock & cycle.frame_mask != 0 {
                            continue;
                        }
                        let phase = match cycle.phase {
                            PalettePhase::Frame { mask, shift } => {
                                usize::from((clock & mask) >> shift)
                            }
                            PalettePhase::Counter { slot } => {
                                let counter = &mut view.counters[usize::from(slot)];
                                if usize::from(*counter) >= cycle.frames.len() {
                                    *counter = 0;
                                }
                                let phase = usize::from(*counter);
                                *counter = counter.wrapping_add(1);
                                phase
                            }
                        };
                        writes(cram, &cycle.frames[phase]);
                    }
                }
                UpdateProgram::Flags {
                    chests,
                    flag: id,
                    clear_chest,
                } => {
                    if *clear_chest {
                        let _ = self.game.clear(Flag::chest(u16::from(*id)));
                    } else if chests
                        .iter()
                        .all(|id| self.game.is_set(Flag::chest(u16::from(*id))))
                    {
                        let _ = self.game.set(Flag::event(u16::from(*id)));
                    }
                }
                UpdateProgram::Camera {
                    foreground,
                    x_shift,
                    y_shift,
                } => {
                    let plane = if *foreground {
                        CameraPlane::Foreground
                    } else {
                        CameraPlane::Background
                    };
                    self.camera.damp_step(plane, *x_shift, *y_shift);
                }
                UpdateProgram::Tunnels => {
                    let (fg_x, _) = self.camera.position_on(CameraPlane::Foreground);
                    let (bg_x, _) = self.camera.position_on(CameraPlane::Background);
                    for row in 0..32 {
                        view.scroll(row * 32, (fg_x as i16).wrapping_neg() as u16);
                    }
                    for row in 0..32 {
                        let word = (bg_x as i16).wrapping_mul(if row < 16 { -1 } else { -2 });
                        view.scroll(2 + row * 32, word as u16);
                    }
                    self.camera.shift_x_step(CameraPlane::Background, 2);
                }
                UpdateProgram::Scroll { mode, samples } => {
                    step_scroll(&mut self.camera, view, *mode, samples);
                }
                UpdateProgram::Crystals { colors, rest } => {
                    view.counters[0] = view.counters[0].wrapping_sub(1);
                    if view.counters[0] != 0 {
                        cram.write(2, *rest);
                        cram.write(18, *rest);
                    } else if self.frames & 3 != 0 {
                        view.counters[0] = 1;
                    } else if view.counters[1] == 4 {
                        let mut rng2 = Rng2::with_surrogate(&mut self.rng, self.frames);
                        view.counters[0] = rng2.next_roll() as u8;
                        view.counters[1] = 0;
                    } else {
                        let color = colors[usize::from(view.counters[1])];
                        cram.write(2, color);
                        cram.write(18, color);
                        view.counters[1] = view.counters[1].wrapping_add(1);
                        view.counters[0] = 1;
                    }
                }
                UpdateProgram::Edge { colors } => {
                    for slot in 0..14 {
                        cram.write(slot, 0);
                    }
                    if self.frames & 1 == 0 {
                        if view.counters[0] >= 13 {
                            view.counters[0] = 0;
                        }
                        for (i, &color) in colors.iter().enumerate() {
                            cram.write(1 + (usize::from(view.counters[0]) + i) % 13, color);
                        }
                        view.counters[0] = view.counters[0].wrapping_add(1);
                    }
                }
                UpdateProgram::EdgeLine { frames, .. } => {
                    step_edge_line(cram, view, self.frames, frames);
                }
                UpdateProgram::Music {
                    secondary_map,
                    sound,
                } => {
                    self.saved_map_index_2 = *secondary_map;
                    self.saved_sound_index = *sound;
                }
                UpdateProgram::Encounters { y_max } => {
                    view.random_battles = Some(y > *y_max);
                }
                UpdateProgram::TileDmaCycle {
                    gates,
                    frame_mask,
                    frame_count,
                } => {
                    let active = gates
                        .iter()
                        .all(|g| self.game.is_set(flag(g.bank, g.flag)) == g.set);
                    if active && self.frames & frame_mask == 0 {
                        view.tile_art_frame =
                            step_tile_dma_ping_pong(&mut view.counters, *frame_count);
                    }
                }
                UpdateProgram::ConveyorBelts { groups } => {
                    // Retail `$054F20` / `$055094`: `Main_Frame_Count & 7` picks
                    // the 8-byte phase table (flipped by the group's temp flag)
                    // and `btst #0, (Main_Frame_Count+1).w` refreshes Plane A on
                    // even frames only.
                    if self.frames & 1 != 0 {
                        continue;
                    }
                    let Some(tile_by_chunk) = view.belt_tile_by_chunk.as_deref() else {
                        continue;
                    };
                    let phase = usize::from(self.frames & 7);
                    let game = &self.game;
                    let blits = groups.iter().flat_map(|group| {
                        let chunk_id = if group
                            .temp_flag
                            .is_some_and(|f| game.is_set(Flag::temp(u16::from(f))))
                        {
                            group.frames_set[phase]
                        } else {
                            group.frames_clear[phase]
                        };
                        tile_by_chunk
                            .get(&u16::from(chunk_id))
                            .copied()
                            .into_iter()
                            .flat_map(move |tile_index| {
                                group.chunks.iter().map(move |&(cx, cy)| {
                                    (u32::from(cx), u32::from(cy), tile_index)
                                })
                            })
                    });
                    // Most even frames repeat the last phase's blits: compare
                    // before building a new list.
                    if !blits.clone().eq(view.belt_blits.iter().copied()) {
                        view.belt_blits = blits.collect();
                        view.belt_revision = view.belt_revision.wrapping_add(1);
                    }
                }
            }
        }
    }

    /// Installs `Cutscene_ProfoundDarkness`'s `loc_78ECE` loop (`$078ECE..$078F3D`)
    /// and executes pass 0 on the op's tick (before its first `VInt_Prepare`).
    pub(crate) fn start_profound_darkness_loop(
        &mut self,
        passes: u16,
        initial_countdown: u16,
        events: &mut Vec<crate::RuntimeEvent>,
    ) {
        if passes == 0 {
            return;
        }
        let scroll_samples = find_scroll_samples(&self.data, psiv_data::MapId(self.map.id().0));
        self.scene_scope.profound_darkness = Some(ProfoundDarknessLoop {
            left: passes,
            countdown: initial_countdown,
            scroll_samples,
            sprite_camera: self.camera,
        });
        self.step_profound_darkness_pass(events);
    }

    /// Advances an active `loc_78ECE` loop on subsequent scene ticks, or clears
    /// its vertical-scroll staging state (`$078E76`: `move.w #$8B00, (a6)`) on
    /// the tick the loop releases.
    pub(crate) fn tick_profound_darkness_loop(&mut self, events: &mut Vec<crate::RuntimeEvent>) {
        let Some(left) = self
            .scene_scope
            .profound_darkness
            .as_ref()
            .map(|loop_state| loop_state.left)
        else {
            return;
        };
        if left == 0 {
            self.scene_scope.profound_darkness = None;
            self.effects.updates.vertical_scroll = false;
            self.effects.updates.scroll_writes.clear();
            return;
        }
        self.step_profound_darkness_pass(events);
    }

    /// One pass of `loc_78ED4`: `MapUpdate_TheEdgePart2_PalLine2` (`$055CDA`),
    /// `loc_55D78` (`$055D78`), and the US `revision > 0` countdown/flash body
    /// (`$078EE8..$078F31`), without calling `RunMapUpdates`.
    fn step_profound_darkness_pass(&mut self, events: &mut Vec<crate::RuntimeEvent>) {
        let Some(mut state) = self.scene_scope.profound_darkness.take() else {
            return;
        };
        if let Some(frames) = self
            .data
            .map(psiv_data::MapId(self.map.id().0))
            .and_then(|record| record.map_updates.as_deref())
            .and_then(|updates| {
                updates.iter().find_map(|entry| match &entry.program {
                    UpdateProgram::EdgeLine {
                        sliding: true,
                        frames,
                    } => Some(frames.as_slice()),
                    _ => None,
                })
            })
        {
            let crate::EffectOutcome {
                updates: view,
                cram,
                ..
            } = &mut self.effects;
            step_edge_line(cram, view, self.frames, frames);
        }
        if let Some(samples) = state.scroll_samples.as_deref() {
            let view = &mut self.effects.updates;
            view.scroll_writes.clear();
            step_scroll(&mut self.camera, view, ScrollMode::Vertical, samples);
        }
        let step = {
            let mut rng2 = Rng2::with_surrogate(&mut self.rng, self.frames);
            self.effects
                .cram
                .apply_profound_darkness_flash(&mut state.countdown, &mut rng2)
        };
        if step.play_tandle {
            events.push(crate::RuntimeEvent::ScenePresentation {
                panel_dialogue_mode: self.panel_dialogue_mode(),
                op: psiv_core::SceneOp::PlaySound(psiv_core::palette::SFX_TANDLE),
            });
        }
        state.left = state.left.saturating_sub(1);
        self.scene_scope.profound_darkness = Some(state);
    }
}

#[cfg(test)]
mod tests {
    use super::step_tile_dma_ping_pong;

    #[test]
    fn ping_pong_matches_retail_endpoint_hold_sequence() {
        let mut counters = [0u8; 3];
        let seq: Vec<u8> = (0..12)
            .map(|_| step_tile_dma_ping_pong(&mut counters, 3))
            .collect();
        assert_eq!(seq, [1, 2, 2, 1, 0, 0, 1, 2, 2, 1, 0, 0]);
        assert_eq!(counters, [0, 0, 0]);
    }
}
