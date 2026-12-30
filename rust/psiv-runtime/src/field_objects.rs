//! Runtime glue for the shared field-object tick.

use psiv_core::{BespokeContext, BespokeFlags, BespokeKind, Cell, MAX_PARTY_MEMBERS};

use crate::geometry::{driver_of, object_position};
use crate::{Runtime, RuntimeEvent};

impl Runtime {
    /// One frame of field-object visibility: the retail camera box, with
    /// off-screen routines frozen before any movement or RNG draw.
    pub(crate) fn update_visibility(&mut self) {
        let flags = BespokeFlags::from_state(&self.game);
        self.bespoke.sync_flags(&mut self.map, flags);
        let camera = self.camera;
        // Both sets are kept in object order, so one forward pass pairs each
        // object with its walker or actor (the first, should two share it).
        let wanderers = self.wander.wanderers();
        let actors = self.bespoke.actors();
        let (mut next_wanderer, mut next_actor) = (0, 0);
        self.offscreen.clear();
        self.offscreen
            .extend(self.map.npcs().iter().enumerate().map(|(index, npc)| {
                while wanderers
                    .get(next_wanderer)
                    .is_some_and(|w| w.npc_index() < index)
                {
                    next_wanderer += 1;
                }
                while actors
                    .get(next_actor)
                    .is_some_and(|actor| actor.npc_index() < index)
                {
                    next_actor += 1;
                }
                if !npc.active {
                    return true;
                }
                // An object whose routine never calls the test keeps the
                // flag its slot was initialised with and is updated
                // wherever it is.
                if !psiv_core::type_tests_visibility(npc.id.0) {
                    return false;
                }
                let wanderer = wanderers
                    .get(next_wanderer)
                    .filter(|w| w.npc_index() == index);
                let bespoke = actors
                    .get(next_actor)
                    .filter(|actor| actor.npc_index() == index);
                let (x, y) = object_position(npc, wanderer, bespoke);
                !camera.sees_with_camera_bypass(x, y, npc.camera_bypass)
            }));
    }

    /// Invalidate routine phase on external writes to facing or position.
    pub(crate) fn clear_object_animation(&mut self, index: usize) {
        self.wander.clear_animation(index);
        self.bespoke.clear_motion_animation(index);
    }

    pub(crate) fn invalidate_object_motion(&mut self, index: usize) {
        self.wander.invalidate_motion(index);
        self.bespoke.invalidate_motion(index);
    }

    /// Whether object `index` was off screen this frame. Some routines
    /// still advance their mapping counter without moving.
    #[must_use]
    pub fn object_offscreen(&self, index: usize) -> bool {
        self.offscreen.get(index).copied().unwrap_or(true)
    }

    /// The party leader's pixel position for `Field_UpdateObjects`, reading
    /// scripted `Character_1` during an active scene.
    fn leader_driver_pixels(&self) -> (i32, i32) {
        self.scene_party_actor(0).map_or_else(
            || {
                let driver = driver_of(self.party.leader());
                (driver.x >> 16, driver.y >> 16)
            },
            |actor| {
                let (ox, oy) = actor.render_offset_16ths(self.party.leader().step_frames());
                let at = psiv_core::PixelPos::from_cell(actor.cell);
                (at.x + ox, at.y + oy)
            },
        )
    }

    /// One frame of a scene's `RunObjectRoutine` loop: only object `npc`
    /// runs. Its routine's `FieldObj_OnScreenTest` comes first, on the
    /// position the last frame left; off screen, a departing routine clears
    /// its own slot, which is what releases the scene.
    pub(crate) fn tick_scene_object(&mut self, npc: usize, events: &mut Vec<RuntimeEvent>) {
        let Some(object) = self.map.npcs().get(npc).copied() else {
            return;
        };
        if !object.active {
            return;
        }
        let actor = self.bespoke.get(npc);
        let (x, y) = object_position(&object, None, actor);
        if !self
            .camera
            .sees_with_camera_bypass(x, y, object.camera_bypass)
        {
            if actor.is_some_and(|a| matches!(a.kind(), BespokeKind::Departing { .. })) {
                self.bespoke.remove(npc);
                let _ = self.map.set_npc_active(npc, false);
                events.push(RuntimeEvent::NpcsDespawned {
                    first: npc,
                    count: 1,
                });
            } else {
                self.bespoke.tick_offscreen(npc);
            }
            return;
        }
        let (cells, count) = self.party_cells();
        let party_cells = &cells[..count];
        let context = BespokeContext {
            frame: self.frames,
            driver_pixels: self.leader_driver_pixels(),
            party: party_cells,
            flags: BespokeFlags::from_state(&self.game),
        };
        self.bespoke
            .tick_one_for_npc(npc, &mut self.map, &mut self.rng, context);
    }

    /// `$338` draw state, without a renderer-owned clock.
    pub fn eclipse_torch_objects(&self) -> impl Iterator<Item = &psiv_core::EclipseTorchObject> {
        self.eclipse_torch.values()
    }

    /// One `Field_UpdateObjects` pass over the active `$338` Eclipse Torch
    /// flame objects (called on field ticks and on scene `DoMainUpdatesLoop`
    /// frames, never on VInt-only frames).
    pub(crate) fn tick_eclipse_torch(&mut self) {
        self.eclipse_torch.retain(|_, object| {
            object.object_pass();
            object.active()
        });
    }

    pub(crate) fn tick_field_objects(&mut self) {
        self.tick_eclipse_torch();
        self.effects.cram.step_refaze_flash();
        if self.wander.is_empty() && self.bespoke.is_empty() {
            return;
        }
        let (cells, count) = self.party_cells();
        let party_cells = &cells[..count];
        let context = BespokeContext {
            frame: self.frames,
            driver_pixels: self.leader_driver_pixels(),
            party: party_cells,
            flags: BespokeFlags::from_state(&self.game),
        };
        for index in 0..self.map.npcs().len() {
            if !self.map.npcs()[index].active {
                continue;
            }
            let visible = !self.offscreen.get(index).copied().unwrap_or(true);
            if self.wander.get(index).is_some() {
                self.wander.tick_one_for_npc(
                    index,
                    &mut self.map,
                    &mut self.rng,
                    party_cells,
                    context.driver_pixels,
                    visible,
                );
            } else if visible {
                self.bespoke
                    .tick_one_for_npc(index, &mut self.map, &mut self.rng, context);
            } else {
                self.bespoke.tick_offscreen(index);
            }
        }
    }

    /// The Zio scene's object-update calls. The palette ramp only runs map
    /// updates, so the last visible beam mapping remains in the SAT throughout.
    pub(crate) fn tick_barrier_beams(&mut self, reveal: bool) {
        if reveal {
            self.bespoke.reveal_beams();
        }
        let driver_pixels = self.scene_party_actor(0).map_or_else(
            || {
                let p = driver_of(self.party.leader());
                (p.x >> 16, p.y >> 16)
            },
            |actor| {
                (
                    i32::from(actor.cell.x) * 16,
                    (i32::from(actor.cell.y) - 1) * 16,
                )
            },
        );
        let indices: Vec<_> = self
            .bespoke
            .actors()
            .iter()
            .filter(|actor| actor.beam_draw().is_some())
            .map(|actor| actor.npc_index())
            .collect();
        let flags = BespokeFlags::from_state(&self.game);
        for index in indices {
            self.bespoke.tick_one_for_npc(
                index,
                &mut self.map,
                &mut self.rng,
                BespokeContext {
                    frame: self.frames,
                    driver_pixels,
                    party: &[],
                    flags,
                },
            );
        }
    }

    /// The party's cells, leader first, without a per-frame allocation: a
    /// party never exceeds [`MAX_PARTY_MEMBERS`]. During a scene, reads the
    /// scripted party actors' live cells (`Character_1..5`).
    fn party_cells(&self) -> ([Cell; MAX_PARTY_MEMBERS], usize) {
        let mut cells = [Cell::default(); MAX_PARTY_MEMBERS];
        let mut count = 0;
        for index in 0..self.party.len().min(MAX_PARTY_MEMBERS) {
            let cell = self
                .scene_party_actor(index)
                .map(|actor| actor.cell)
                .or_else(|| self.party.member(index).map(|member| member.cell));
            if let Some(cell) = cell {
                cells[count] = cell;
                count += 1;
            }
        }
        (cells, count)
    }
}
