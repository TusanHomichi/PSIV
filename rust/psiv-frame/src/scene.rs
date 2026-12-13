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
    temporary_objects: BTreeMap<usize, TemporaryObject>,
    hidden_characters: BTreeSet<u8>,
    loaded_art: BTreeSet<(u32, u16)>,
    npc_art_tiles: BTreeMap<usize, u16>,
    rewritten_since: BTreeMap<usize, u64>,
    /// ROM address selected by the latest `SetDialogueTree` in this scene.
    pub current_dialogue_tree: Option<u32>,
    #[cfg(test)]
    dialogue_trees: BTreeMap<u32, u8>,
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
    /// Last facing direction from a scripted walk (retained after arrival so
    /// the idle pose keeps facing the walk's direction).
    pub walk_dir: Option<psiv_core::Direction>,
    /// Raw retail `facing_dir` word written by `SetObjectFacingWord` (e.g. `$10`).
    pub facing_word: Option<u16>,
}

impl TemporaryObject {
    pub fn is_walking(&self) -> bool {
        self.walk.is_some()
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
        // Persistent scene-created field objects (e.g. StripClub dancers and
        // third flying coat) and VRAM LoadArt uploads survive scene end on the
        // cartridge until `reload_field_objects` runs on map change or title.
        self.temporary_objects.retain(|_, object| object.persistent);
        self.hidden_characters.clear();
        self.current_dialogue_tree = None;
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

    pub fn load_art(&mut self, rom_addr: u32, tile: u16) {
        self.loaded_art.insert((rom_addr, tile));
    }

    pub fn art_loaded(&self, rom_addr: u32, tile: u16) -> bool {
        self.loaded_art.contains(&(rom_addr, tile))
    }

    pub fn set_npc_art_tile(&mut self, slot: usize, tile: u16) {
        self.npc_art_tiles.insert(slot, tile);
    }

    pub fn npc_art_tile(&self, slot: usize) -> Option<u16> {
        self.npc_art_tiles.get(&slot).copied()
    }

    /// Ticks elapsed since `slot`'s rewritten routine first drew on this map,
    /// so play-once animations (e.g. `FieldObj_FaintedPriest`) play from frame 0.
    pub fn rewritten_age(&mut self, slot: usize, tick: u64) -> u64 {
        let start = *self.rewritten_since.entry(slot).or_insert(tick);
        tick.saturating_sub(start)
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

    pub fn object_animation(&mut self, slot: usize, object_id: u16, art_tile: u16, frames: u16) {
        self.temporary_objects.insert(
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
                walk_dir: None,
                facing_word: None,
            },
        );
    }

    pub fn set_object_facing_word(&mut self, slot: usize, word: u16) {
        if let Some(object) = self.temporary_objects.get_mut(&slot) {
            object.facing_word = Some(word);
        }
    }

    pub fn object_destination(&mut self, slot: usize, x: i32, y: i32) {
        if let Some(object) = self.temporary_objects.get_mut(&slot) {
            object.destination = Some((x, y));
            object.motion = None;
        }
    }

    /// `FieldObj_GetAutoInput`'s walk at two pixels a frame (the normal
    /// step, `$0200`): X first, then Y, unless `Char_Move_Flags` bit 1 asks
    /// for Y first.
    pub fn walk_object(&mut self, slot: usize, x: i32, y: i32, y_first: bool) {
        if let Some(object) = self.temporary_objects.get_mut(&slot) {
            object.motion = None;
            object.walk = Some((x, y, y_first));
        }
    }

    pub fn create_field_object(&mut self, slot: usize, id: u16, tile: u16, x: i32, y: i32) {
        self.object_animation(slot, id, tile, u16::MAX);
        let object = self.temporary_objects.get_mut(&slot).unwrap();
        object.persistent = true;
        object.destination = Some((x, y));
    }

    /// Registers an `ObjectOp::Spawn` actor whose live position and facing come
    /// from the runtime's scene cast (`destination: None`) until despawn/reload.
    pub fn spawn_cast_object(&mut self, slot: usize, id: u16, tile: u16) {
        self.object_animation(slot, id, tile, u16::MAX);
        let object = self.temporary_objects.get_mut(&slot).unwrap();
        object.persistent = true;
    }

    pub fn step_field_object(&mut self, slot: usize, step_x: i32, step_y: i32, frames: u16) {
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
        self.temporary_objects
            .retain(|slot, _| !(first..first + count).contains(slot));
    }

    pub fn reload_field_objects(&mut self) {
        self.temporary_objects.clear();
        self.loaded_art.clear();
        self.npc_art_tiles.clear();
        self.rewritten_since.clear();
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
mod tests {
    use super::SceneVisuals;

    #[test]
    fn field_object_keeps_its_identity_and_fractional_position_until_despawn() {
        let mut state = SceneVisuals::default();
        state.create_field_object(7, 0x188, 0x3A5, 480, 160);
        for _ in 0..500 {
            state.advance_objects();
        }
        assert_eq!(state.temporary_objects[&7].destination, Some((480, 160)));
        assert!(state.temporary_objects[&7].frames_left > 0);
        state.step_field_object(7, 0, 0x8000, 64);
        for _ in 0..63 {
            state.advance_objects();
        }
        assert_eq!(state.temporary_objects[&7].destination, Some((480, 191)));
        state.advance_objects();
        assert_eq!(state.temporary_objects[&7].destination, Some((480, 192)));
        for _ in 0..100 {
            state.advance_objects();
        }
        assert_eq!(state.temporary_objects[&7].destination, Some((480, 192)));
        assert_eq!(state.temporary_objects[&7].object_id, 0x188);
        state.step_field_object(7, -0x8000, 0, 1);
        state.advance_objects();
        assert_eq!(state.temporary_objects[&7].destination, Some((479, 192)));
        state.step_field_object(7, 0x8000, 0, 1);
        state.advance_objects();
        assert_eq!(
            state.temporary_objects[&7].destination,
            Some((480, 192)),
            "successive calls preserve the fraction"
        );
        state.despawn_objects(0, 7);
        assert_eq!(state.temporary_objects.len(), 1);
        state.despawn_objects(7, 1);
        assert!(state.temporary_objects.is_empty());
    }

    #[test]
    fn every_scene_dialogue_tree_resolves_from_the_original_pack() {
        let Some(pack) = psiv_testkit::runtime_pack("manifest.json") else {
            return;
        };
        let set = psiv_data::DialogueSet::load(&pack).expect("original dialogue pack");
        let mut state = SceneVisuals::default();
        state.configure_dialogue_trees(&set);
        assert_eq!(state.dialogue_trees.len(), 43);
        assert_eq!(state.scene_dialogue_tree(4), Some(4));
        for scene in psiv_core::SCENES {
            for op in scene.ops {
                if let psiv_core::SceneOp::SetDialogueTree(rom_addr) = op {
                    state.current_dialogue_tree = Some(*rom_addr);
                    assert!(
                        state.scene_dialogue_tree(4).is_some(),
                        "{}: {rom_addr:#x}",
                        scene.name
                    );
                }
            }
        }
        // Alshline explicitly switches away from Zema's map tree. Its first
        // conversation pauses and resumes; the map-tree entries are empty.
        state.current_dialogue_tree = Some(0x1E0BA0);
        assert_eq!(state.scene_dialogue_tree(4), Some(3));
        for entry in [0x67, 0x68, 0x69] {
            assert!(!set.entry(3, entry).unwrap().text.is_empty());
            assert!(set.entry(4, entry).unwrap().text.is_empty());
        }
        state.current_dialogue_tree = Some(0x123456);
        assert_eq!(
            state.scene_dialogue_tree(4),
            None,
            "unknown addresses must not silently use town text"
        );
        state.reset_scene();
        assert_eq!(state.scene_dialogue_tree(4), Some(4));
        assert_eq!(
            state.dialogue_trees.len(),
            43,
            "scene reset retains pack metadata"
        );
    }

    #[test]
    fn the_panel_byte_hides_sprites_only_in_a_scene_and_a_blank_vram_hides_them_too() {
        let mut state = SceneVisuals::default();
        let cutscene = Some(psiv_core::EventIndex(0x8005));
        assert!(state.sprites_visible(cutscene, false));
        assert!(!state.sprites_visible(cutscene, true));
        assert!(state.sprites_visible(None, true));
        state.set_vram_blanked(true);
        assert!(!state.sprites_visible(cutscene, false));
        state.set_vram_blanked(false);
        assert!(state.sprites_visible(cutscene, false));
    }

    /// `FieldObj_GetAutoInput`'s order: the X gap closes first, then Y, two
    /// pixels a frame, and the object stays where it stops.
    #[test]
    fn a_walking_object_closes_x_then_y_at_two_pixels_a_frame() {
        let mut state = SceneVisuals::default();
        state.create_field_object(1, 0x344, 0x3BA, 0x160, 0x190);
        state.walk_object(1, 0x220, 0x210, false);
        for _ in 0..96 {
            state.advance_objects();
        }
        assert_eq!(
            state.temporary_objects[&1].destination,
            Some((0x220, 0x190))
        );
        state.advance_objects();
        assert_eq!(
            state.temporary_objects[&1].destination,
            Some((0x220, 0x192))
        );
        for _ in 0..63 {
            state.advance_objects();
        }
        assert_eq!(
            state.temporary_objects[&1].destination,
            Some((0x220, 0x210))
        );
        for _ in 0..10 {
            state.advance_objects();
        }
        assert_eq!(
            state.temporary_objects[&1].destination,
            Some((0x220, 0x210))
        );
    }

    /// Under `Char_Move_Flags` bit 1 the Y gap closes first: Monsen's second
    /// villager leaves `($2E0,$230)` up a cell before it walks left to
    /// `($230,$220)`, and stays there.
    #[test]
    fn a_walking_object_closes_y_then_x_when_bit_1_is_set() {
        let mut state = SceneVisuals::default();
        state.create_field_object(9, 0x194, 0x3E3, 0x2E0, 0x230);
        state.walk_object(9, 0x230, 0x220, true);
        for _ in 0..8 {
            state.advance_objects();
        }
        assert_eq!(
            state.temporary_objects[&9].destination,
            Some((0x2E0, 0x220))
        );
        state.advance_objects();
        assert_eq!(
            state.temporary_objects[&9].destination,
            Some((0x2DE, 0x220))
        );
        for _ in 0..87 {
            state.advance_objects();
        }
        assert_eq!(
            state.temporary_objects[&9].destination,
            Some((0x230, 0x220))
        );
        for _ in 0..10 {
            state.advance_objects();
        }
        assert_eq!(
            state.temporary_objects[&9].destination,
            Some((0x230, 0x220))
        );
    }

    /// A Y-first walk with no Y gap is an X walk.
    #[test]
    fn a_y_first_walk_on_one_row_closes_x() {
        let mut state = SceneVisuals::default();
        state.create_field_object(10, 0x194, 0x42B, 0x310, 0x210);
        state.walk_object(10, 0x3D0, 0x210, true);
        state.advance_objects();
        assert_eq!(
            state.temporary_objects[&10].destination,
            Some((0x312, 0x210))
        );
    }

    #[test]
    fn reset_scene_retains_persistent_field_objects_and_loaded_art_until_reload() {
        let mut state = SceneVisuals::default();
        state.load_art(0x14A1CC, 0x372);
        state.object_animation(4, 0x214, 0x179, 20);
        state.create_field_object(1, 0x35C, 0x3BA, 0x220, 0x210);
        state.set_object_facing_word(1, 0x10);
        assert_eq!(state.temporary_objects[&1].facing_word, Some(0x10));

        state.reset_scene();
        assert!(!state.temporary_objects.contains_key(&4));
        assert!(state.temporary_objects.contains_key(&1));
        assert!(state.art_loaded(0x14A1CC, 0x372));

        // Replacing the routine clears any earlier facing_word override.
        state.create_field_object(1, 0x35C, 0x3BA, 0x220, 0x210);
        assert_eq!(state.temporary_objects[&1].facing_word, None);

        state.reload_field_objects();
        assert!(state.temporary_objects.is_empty());
        assert!(!state.art_loaded(0x14A1CC, 0x372));
    }

    #[test]
    fn completed_walk_retains_last_facing_for_idle_pose() {
        let mut state = SceneVisuals::default();
        state.create_field_object(9, 0x194, 0x202, 0x3E0, 0x130);
        state.walk_object(9, 0x3E0, 0x120, false);
        for _ in 0..7 {
            state.advance_objects();
            assert!(state.temporary_objects[&9].is_walking());
            assert_eq!(
                state.temporary_objects[&9].walk_dir,
                Some(psiv_core::Direction::Up)
            );
        }
        state.advance_objects();
        assert_eq!(
            state.temporary_objects[&9].destination,
            Some((0x3E0, 0x120))
        );
        assert!(!state.temporary_objects[&9].is_walking());
        assert_eq!(
            state.temporary_objects[&9].walk_dir,
            Some(psiv_core::Direction::Up)
        );
    }

    #[test]
    fn spawn_cast_object_follows_cast_until_despawn_and_rewritten_age_starts_at_zero() {
        let mut state = SceneVisuals::default();
        state.spawn_cast_object(2, 0x368, 0x342);
        let obj = state.temporary_objects[&2];
        assert_eq!((obj.object_id, obj.art_tile), (0x368, 0x342));
        assert_eq!(obj.destination, None);
        assert!(obj.persistent);
        state.reset_scene();
        assert!(state.temporary_objects.contains_key(&2));
        state.despawn_objects(2, 1);
        assert!(!state.temporary_objects.contains_key(&2));

        assert_eq!(state.rewritten_age(9, 100), 0);
        assert_eq!(state.rewritten_age(9, 145), 45);
        state.reload_field_objects();
        assert_eq!(state.rewritten_age(9, 200), 0);
    }
}
