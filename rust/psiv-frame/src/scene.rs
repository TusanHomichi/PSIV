//! Scene visuals accumulated from ordered runtime operations. The caller
//! supplies the activity once per presentation tick. Drawing or inspecting
//! an object never advances its motion.

pub mod planes;
pub mod window;

use std::collections::{BTreeMap, BTreeSet};

#[cfg(test)]
use psiv_data::DialogueSet;

/// Renderer state that has no place in `psiv-runtime`'s field semantics.
#[derive(Debug, Default)]
pub struct SceneVisuals {
    /// `InitVramAndCram` wiped the stage: no map, no actors, until a map
    /// redraw reloads the art. Distinct from `render_sprites`, which mirrors
    /// retail's explicit cutscene sprite toggle and survives map loads.
    vram_blanked: bool,
    /// `ClearPlanes` or a scene picture `DmaPlanes` hid the field map planes
    /// while leaving sprites and CRAM intact until a map redraw restores them.
    map_blanked: bool,
    temporary_objects: BTreeMap<usize, TemporaryObject>,
    hidden_characters: BTreeSet<u8>,
    loaded_art: BTreeSet<(u32, u16)>,
    npc_art_tiles: BTreeMap<usize, u16>,
    rewritten_since: BTreeMap<usize, RewrittenStart>,
    /// `CreateFieldObject` and `ObjectOp::Spawn` ops observed since the last
    /// field-object reload, for verifying parity with [`crate::animation::FieldAnimation`].
    scene_creations_seen: u64,
    /// All temporary-object mutations observed since the last field-object reload.
    temporary_ops_seen: u64,
    /// `reset_scene` calls observed since the last field-object reload.
    resets_seen: u64,
    /// Monotonic count of `reload_field_objects` calls (`MapChanged`,
    /// `FieldReload`, or title entry), so a stale `SceneVisuals` carrying
    /// retained temporary actors cannot leak across a map reload.
    reloads_seen: u64,
    /// ROM address selected by the latest `SetDialogueTree` in this scene.
    pub current_dialogue_tree: Option<u32>,
    #[cfg(test)]
    dialogue_trees: BTreeMap<u32, u8>,
}

/// Latched observation start tick for one rewritten map NPC slot, bound to the
/// `(object_id, art_tile)` pair that was active when it first became drawable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RewrittenStart {
    object_id: u16,
    art_tile: u16,
    tick: u64,
}

/// The literal fields of a retail temporary object.  A matching map sprite is
/// used when available; no synthetic art is invented when the pack has not
/// decoded the object's Nemesis blob yet.
#[derive(Debug, Clone, Copy)]
pub struct TemporaryObject {
    pub object_id: u16,
    pub art_tile: u16,
    pub frames_left: u16,
    pub elapsed: u64,
    pub destination: Option<(i32, i32)>,
    persistent: bool,
    motion: Option<ObjectMotion>,
    /// The walk's target, and whether it closes the Y gap first.
    walk: Option<(i32, i32, bool)>,
    /// Zero-based age of the last movement update for FieldObj_NPCScriptMove.
    /// The rendered pose survives the target being reached.
    pub(crate) script_move_age: Option<u64>,
    /// Last facing direction from a scripted walk, retained after arrival.
    pub walk_dir: Option<psiv_core::Direction>,
    /// Raw retail `facing_dir` word written by `SetObjectFacingWord` (e.g. `$10`).
    pub facing_word: Option<u16>,
}

impl TemporaryObject {
    #[must_use]
    pub fn is_walking(&self) -> bool {
        self.walk.is_some()
    }

    #[must_use]
    pub const fn is_persistent(&self) -> bool {
        self.persistent
    }
}

/// `FieldObj_GetAutoInput` (`ps4.asm:93232`) uses a normal step of two pixels.
const WALK_PIXELS: i32 = 2;

#[derive(Debug, Clone, Copy)]
struct ObjectMotion {
    position: (i64, i64),
    step: (i32, i32),
    remaining: u16,
}

impl SceneVisuals {
    pub fn reset_scene(&mut self) {
        self.vram_blanked = false;
        self.map_blanked = false;
        // Persistent scene-created field objects (e.g. StripClub dancers and
        // third flying coat) and VRAM LoadArt uploads survive scene end on the
        // cartridge until `reload_field_objects` runs on map change or title.
        self.temporary_objects.retain(|_, object| object.persistent);
        self.hidden_characters.clear();
        self.current_dialogue_tree = None;
        self.resets_seen += 1;
    }

    pub fn set_character_visible(&mut self, who: u8, visible: bool) {
        if visible {
            self.hidden_characters.remove(&who);
        } else {
            self.hidden_characters.insert(who);
        }
    }

    pub fn character_visible(&self, who: u8) -> bool {
        !self.hidden_characters.contains(&who)
    }

    /// Whether the field sprites show: always outside a scene; in one, unless
    /// the runtime's panel byte hides them (`panel_mode`, from
    /// `Runtime::panel_dialogue_mode`) or the VDP was wiped.
    pub fn sprites_visible(
        &self,
        scene_event: Option<psiv_core::EventIndex>,
        panel_mode: bool,
    ) -> bool {
        scene_event.is_none() || self.scene_sprites_visible(panel_mode)
    }

    /// Visibility while consuming a scene op, independent of the final frame state.
    pub fn scene_sprites_visible(&self, panel_mode: bool) -> bool {
        !panel_mode && !self.vram_blanked
    }

    pub fn set_vram_blanked(&mut self, blanked: bool) {
        self.vram_blanked = blanked;
    }

    #[must_use]
    pub const fn vram_blanked(&self) -> bool {
        self.vram_blanked
    }

    pub fn set_map_blanked(&mut self, blanked: bool) {
        self.map_blanked = blanked;
    }

    #[must_use]
    pub const fn map_blanked(&self) -> bool {
        self.map_blanked
    }

    /// Clears both VRAM and map-plane blanking after a map redraw restores the
    /// field's tile planes (`load_map_visuals`, `ReloadMapChunks`,
    /// `RebuildSprites`, `MapChanged`, `MapRefreshed`, `SceneEnded`).
    pub fn restore_field_planes(&mut self) {
        self.vram_blanked = false;
        self.map_blanked = false;
    }

    /// Whether the field's map planes (base, conveyor belts and priority
    /// overlay) are currently visible rather than blanked by `InitVramAndCram`,
    /// `ClearPlanes`, or a scene picture `DmaPlanes`.
    #[must_use]
    pub const fn map_visible(&self) -> bool {
        !self.vram_blanked && !self.map_blanked
    }

    pub fn load_art(&mut self, rom_addr: u32, tile: u16) {
        self.loaded_art.insert((rom_addr, tile));
    }

    pub fn art_loaded(&self, rom_addr: u32, tile: u16) -> bool {
        self.loaded_art.contains(&(rom_addr, tile))
    }

    pub fn set_npc_art_tile(&mut self, slot: usize, tile: u16) {
        self.npc_art_tiles.insert(slot, tile);
        if self
            .rewritten_since
            .get(&slot)
            .is_some_and(|start| start.art_tile != tile)
        {
            self.rewritten_since.remove(&slot);
        }
    }

    pub fn npc_art_tile(&self, slot: usize) -> Option<u16> {
        self.npc_art_tiles.get(&slot).copied()
    }

    /// Tick when `slot`'s rewritten routine first became observable with an
    /// authored playback sequence on this map, if already observed.
    #[must_use]
    pub fn rewritten_start(&self, slot: usize) -> Option<u64> {
        self.rewritten_since.get(&slot).map(|start| start.tick)
    }

    /// Observed start tick for `slot` only when it matches the live
    /// `(object_id, art_tile)` identity, refusing stale routine/tile history.
    #[must_use]
    pub(crate) fn rewritten_start_for(
        &self,
        slot: usize,
        object_id: u16,
        art_tile: u16,
    ) -> Option<u64> {
        let start = self.rewritten_since.get(&slot)?;
        (start.object_id == object_id && start.art_tile == art_tile).then_some(start.tick)
    }

    /// Synchronizes rewritten NPC playback start ticks for one observed
    /// simulation step: prunes slots that left rewritten playback (unless
    /// temporarily shadowed by a drawn temporary object with the same live
    /// identity) and latches newly observable slots at `tick`.
    pub(crate) fn sync_rewritten_starts(
        &mut self,
        active_playback: &[(usize, u16, u16)],
        shadowed_same: &BTreeSet<(usize, u16, u16)>,
        tick: u64,
    ) {
        self.rewritten_since.retain(|&slot, start| {
            let key = (slot, start.object_id, start.art_tile);
            active_playback.contains(&key) || shadowed_same.contains(&key)
        });
        for &(slot, object_id, art_tile) in active_playback {
            self.rewritten_since.entry(slot).or_insert(RewrittenStart {
                object_id,
                art_tile,
                tick,
            });
        }
    }

    #[cfg(test)]
    fn configure_dialogue_trees(&mut self, set: &DialogueSet) {
        self.dialogue_trees = set
            .trees
            .trees
            .iter()
            .filter_map(|tree| tree.rom_address().map(|address| (address, tree.tree)))
            .collect();
    }

    /// The dialogue tree a running scene's entries index into.
    ///
    /// The runtime resolves a scene's *dialogue entries* itself
    /// (`Runtime::scene_dialogue_tree`, from the same `SetDialogueTree` op);
    /// this test-only lookup is what
    /// `every_scene_dialogue_tree_resolves_from_the_original_pack` drives, the
    /// pack census that proves all 43 trees are reachable from the scene
    /// ops' recorded addresses.
    #[cfg(test)]
    fn scene_dialogue_tree(&self, fallback: u8) -> Option<u8> {
        match self.current_dialogue_tree {
            Some(address) => self.dialogue_trees.get(&address).copied(),
            None => Some(fallback),
        }
    }

    pub fn temporary_draws(&self) -> &BTreeMap<usize, TemporaryObject> {
        &self.temporary_objects
    }

    /// Whether `slot` currently holds an unexpired temporary object.
    #[must_use]
    pub fn has_active_temporary(&self, slot: usize) -> bool {
        self.temporary_objects
            .get(&slot)
            .is_some_and(|object| object.frames_left > 0)
    }

    pub(crate) fn scene_creations_seen(&self) -> u64 {
        self.scene_creations_seen
    }

    pub(crate) fn temporary_ops_seen(&self) -> u64 {
        self.temporary_ops_seen
    }

    pub(crate) fn resets_seen(&self) -> u64 {
        self.resets_seen
    }

    pub(crate) fn reloads_seen(&self) -> u64 {
        self.reloads_seen
    }

    fn insert_temporary(&mut self, slot: usize, object: TemporaryObject) {
        self.temporary_objects.insert(slot, object);
    }

    pub fn object_animation(&mut self, slot: usize, object_id: u16, art_tile: u16, frames: u16) {
        self.temporary_ops_seen += 1;
        self.insert_temporary(
            slot,
            TemporaryObject {
                object_id,
                art_tile,
                frames_left: frames,
                elapsed: 0,
                destination: None,
                persistent: false,
                motion: None,
                walk: None,
                script_move_age: None,
                walk_dir: None,
                facing_word: None,
            },
        );
    }

    pub fn set_object_facing_word(&mut self, slot: usize, word: u16) {
        self.temporary_ops_seen += 1;
        if let Some(object) = self.temporary_objects.get_mut(&slot) {
            object.facing_word = Some(word);
        }
    }

    pub fn object_destination(&mut self, slot: usize, x: i32, y: i32) {
        self.temporary_ops_seen += 1;
        if let Some(object) = self.temporary_objects.get_mut(&slot) {
            object.destination = Some((x, y));
            object.motion = None;
        }
    }

    /// `FieldObj_GetAutoInput`'s walk at two pixels a frame (the normal
    /// step, `$0200`): X first, then Y, unless `Char_Move_Flags` bit 1 asks
    /// for Y first.
    pub fn walk_object(&mut self, slot: usize, x: i32, y: i32, y_first: bool) {
        self.temporary_ops_seen += 1;
        if let Some(object) = self.temporary_objects.get_mut(&slot) {
            object.motion = None;
            if object.walk.is_none() {
                object.script_move_age = None;
            }
            object.walk = Some((x, y, y_first));
        }
    }

    pub fn create_field_object(&mut self, slot: usize, id: u16, tile: u16, x: i32, y: i32) {
        self.scene_creations_seen += 1;
        self.temporary_ops_seen += 1;
        self.insert_temporary(
            slot,
            TemporaryObject {
                object_id: id,
                art_tile: tile,
                frames_left: u16::MAX,
                elapsed: 0,
                destination: Some((x, y)),
                persistent: true,
                motion: None,
                walk: None,
                script_move_age: None,
                walk_dir: None,
                facing_word: None,
            },
        );
    }

    /// Registers an `ObjectOp::Spawn` actor whose live position and facing come
    /// from the runtime's scene cast (`destination: None`) until despawn/reload.
    pub fn spawn_cast_object(&mut self, slot: usize, id: u16, tile: u16) {
        self.scene_creations_seen += 1;
        self.temporary_ops_seen += 1;
        self.insert_temporary(
            slot,
            TemporaryObject {
                object_id: id,
                art_tile: tile,
                frames_left: u16::MAX,
                elapsed: 0,
                destination: None,
                persistent: true,
                motion: None,
                walk: None,
                script_move_age: None,
                walk_dir: None,
                facing_word: None,
            },
        );
    }

    /// Records an `ObjectOp::Spawn` with zero routine or zero art tile (an
    /// invisible blocker such as `Event_FaintingPriest`'s slot 10) so observed
    /// software draws know no temporary sprite was missed.
    pub fn observe_invisible_spawn(&mut self) {
        self.scene_creations_seen += 1;
        self.temporary_ops_seen += 1;
    }

    pub fn step_field_object(&mut self, slot: usize, step_x: i32, step_y: i32, frames: u16) {
        self.temporary_ops_seen += 1;
        if let Some(object) = self.temporary_objects.get_mut(&slot)
            && let Some((x, y)) = object.destination
        {
            object.motion = (frames > 0).then_some(ObjectMotion {
                position: object
                    .motion
                    .map_or((i64::from(x) << 16, i64::from(y) << 16), |motion| {
                        motion.position
                    }),
                step: (step_x, step_y),
                remaining: frames,
            });
        }
    }

    pub fn despawn_objects(&mut self, first: usize, count: usize) {
        self.temporary_ops_seen += 1;
        let end = first.saturating_add(count);
        self.temporary_objects
            .retain(|slot, _| !(first..end).contains(slot));
        self.rewritten_since
            .retain(|slot, _| !(first..end).contains(slot));
    }

    pub fn reload_field_objects(&mut self) {
        self.temporary_objects.clear();
        self.loaded_art.clear();
        self.npc_art_tiles.clear();
        self.rewritten_since.clear();
        self.scene_creations_seen = 0;
        self.temporary_ops_seen = 0;
        self.resets_seen = 0;
        self.reloads_seen += 1;
    }

    /// Apply one runtime event before sampling the field for this step.
    /// `rebuild` is the boolean returned by
    /// [`crate::animation::FieldAnimation::event`] for the same event.
    pub fn observe_event(&mut self, event: &psiv_runtime::RuntimeEvent, rebuild: bool) {
        use psiv_runtime::RuntimeEvent;
        match event {
            RuntimeEvent::MapChanged { .. } => {
                self.reload_field_objects();
                self.restore_field_planes();
            }
            RuntimeEvent::MapRefreshed => {
                self.restore_field_planes();
            }
            RuntimeEvent::NpcRestored { .. } => {
                if rebuild {
                    self.restore_field_planes();
                }
            }
            RuntimeEvent::NpcsDespawned { first, count } => {
                self.despawn_objects(*first, *count);
            }
            RuntimeEvent::SceneEnded => {
                if rebuild {
                    self.reset_scene();
                    self.restore_field_planes();
                }
            }
            RuntimeEvent::ScenePresentation { op, .. } => {
                self.observe_scene_op(op);
            }
            _ => {}
        }
    }

    /// Updates the field visuals for one scene operation. The shared
    /// [`crate::presenter::PresentationState`] handles the other scene layers.
    pub fn observe_scene_op(&mut self, op: &psiv_core::SceneOp) {
        use psiv_core::{ActorRef, ObjectOp, PresentationOp, SceneOp};
        match op {
            SceneOp::InitVramAndCram => self.set_vram_blanked(true),
            SceneOp::LoadArt { rom_addr, tile } => self.load_art(*rom_addr, *tile),
            SceneOp::ObjectAnimation {
                slot,
                object_id,
                art_tile,
                frames,
            } => self.object_animation(*slot, *object_id, *art_tile, *frames),
            SceneOp::CreateFieldObject {
                slot,
                object_id,
                art_tile,
                x,
                y,
            } => self.create_field_object(*slot, *object_id, *art_tile, *x, *y),
            SceneOp::Object(ObjectOp::Spawn {
                slot,
                routine,
                art_tile,
                ..
            }) => {
                if *routine != 0 && *art_tile != 0 {
                    self.spawn_cast_object(*slot, *routine, *art_tile);
                } else {
                    self.observe_invisible_spawn();
                }
            }
            SceneOp::StepFieldObject {
                slot,
                step_x,
                step_y,
                frames,
            } => self.step_field_object(*slot, *step_x, *step_y, *frames),
            SceneOp::SetArtTile {
                actor: ActorRef::Npc(slot),
                tile,
            } => self.set_npc_art_tile(*slot, *tile),
            SceneOp::SetDialogueTree(rom_addr) => {
                self.current_dialogue_tree = Some(*rom_addr);
            }
            SceneOp::Presentation(op) => match op {
                PresentationOp::SetCharacterVisible { who, visible } => {
                    self.set_character_visible(who.0, *visible);
                }
                PresentationOp::FieldReload { .. } => {
                    self.reload_field_objects();
                    self.reset_scene();
                }
                PresentationOp::ClearPlanes => {
                    self.set_map_blanked(true);
                }
                PresentationOp::ReloadMapChunks | PresentationOp::RebuildSprites => {
                    self.restore_field_planes();
                }
                PresentationOp::SetObjectDestination { slot, x, y } => {
                    self.object_destination(*slot, *x, *y);
                }
                PresentationOp::WalkObject {
                    slot,
                    x,
                    y,
                    y_first,
                } => self.walk_object(*slot, *x, *y, *y_first),
                PresentationOp::DriftObject {
                    slot,
                    step_x,
                    step_y,
                } => self.step_field_object(*slot, *step_x, *step_y, u16::MAX),
                PresentationOp::SetObjectFacingWord { slot, facing_word } => {
                    self.set_object_facing_word(*slot, *facing_word);
                }
                _ => {}
            },
            _ => {}
        }
    }

    /// Advance the cast on field-owned ticks. A debug fixture without a
    /// session supplies `None` and advances on every tick.
    pub fn tick(&mut self, activity: Option<psiv_runtime::Activity>) {
        if activity.is_none_or(psiv_runtime::Activity::runs_field_objects) {
            self.advance_objects();
        }
    }

    fn advance_objects(&mut self) {
        for object in self.temporary_objects.values_mut() {
            if !object.persistent {
                object.frames_left = object.frames_left.saturating_sub(1);
            }
            if let Some(motion) = object.motion.as_mut()
                && motion.remaining > 0
            {
                motion.position.0 += i64::from(motion.step.0);
                motion.position.1 += i64::from(motion.step.1);
                object.destination = Some((
                    (motion.position.0 >> 16) as i32,
                    (motion.position.1 >> 16) as i32,
                ));
                motion.remaining -= 1;
            }
            if let (Some((tx, ty, y_first)), Some((x, y))) = (object.walk, object.destination) {
                let toward =
                    |from: i32, to: i32| from + (to - from).clamp(-WALK_PIXELS, WALK_PIXELS);
                let y_now = if y_first { y != ty } else { x == tx };
                let (nx, ny) = if y_now {
                    (x, toward(y, ty))
                } else {
                    (toward(x, tx), y)
                };
                object.walk_dir = if nx < x {
                    Some(psiv_core::Direction::Left)
                } else if nx > x {
                    Some(psiv_core::Direction::Right)
                } else if ny < y {
                    Some(psiv_core::Direction::Up)
                } else if ny > y {
                    Some(psiv_core::Direction::Down)
                } else {
                    object.walk_dir
                };
                // FieldObjectsJmpTbl $194 selects FieldObj_NPCScriptMove.
                // Its mapping follows object updates, including across turns,
                // independently of the shell clock and paused field frames.
                if object.object_id == 0x194 && (nx, ny) != (x, y) {
                    object.script_move_age = Some(object.script_move_age.map_or(0, |age| age + 1));
                }
                object.destination = Some((nx, ny));
                if object.destination == Some((tx, ty)) {
                    object.walk = None;
                }
            }
            object.elapsed += 1;
        }
    }
}

#[cfg(test)]
mod tests;
