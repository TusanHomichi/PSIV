//! Land Rover-class field rules and the battle member built from a saved car.
//!
//! The numbers in this module are deliberately boring. They are the retail
//! tables, transcribed once, with the bridge responsible for maps, audio and
//! rendering. The field routine is `FieldObj_LandRover` and its callers at
//! `ps4.asm:93123-93207`; movement is `VehicleMove` at
//! `ps4.asm:93478-93599`; the four footprint samplers are
//! `UpdateVehicleCollision` at `ps4.asm:90694-90810`; the selector tables are
//! `loc_45C46` at `ps4.asm:91065-91094` and `ps4.asm:91222-91280`.

use crate::battle::{
    ELEMENT_SLOTS, EQUIPMENT_SLOTS, PartyMember, SKILL_SLOTS, StatPair, StatTriple, Stats,
    TECHNIQUE_SLOTS,
};
use crate::collision::CollisionType;
use crate::field::Input;
use crate::geom::{Cell, Direction};
use crate::map::{FieldMap, MapId, WarpTrigger};
use crate::state::VehicleRecord;

/// The retail vehicle selector range. Zero means the party is on foot.
pub const VEHICLE_INDEX_MIN: u16 = 1;
/// The last selector in `Saved_Vehicle_Stats`.
pub const VEHICLE_INDEX_MAX: u16 = 3;
/// The retail movement table's normal selector, `FieldObj_Step_Offset`.
pub const DEFAULT_STEP_OFFSET: u8 = 1;

/// The position and conditional camera gate produced by the three retail
/// boarding events. `Cell` uses the standing Y convention: its pixel Y is
/// `(cell.y - 1) * 16`, not `cell.y * 16`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoardingSnap {
    /// The vehicle's 32-pixel-lattice anchor, as a standing cell.
    pub cell: Cell,
    /// Whether either original sprite coordinate had bit `$10` set.
    pub pan_camera: bool,
}

/// `Event_BoardingLandRover/IceDigger/Hydrofoil` at US ROM `$06BA1A`,
/// `$06BAF2`, `$06BBCA`: X is masked with `$FFEF`, Y is first advanced by
/// `$10` and then masked, and the *original* X/Y bit `$10` controls the
/// object refresh and blocking camera pan. The arithmetic is 68000 word
/// arithmetic, including wraparound.
#[must_use]
pub fn boarding_snap(cell: Cell) -> BoardingSnap {
    let x = cell.x.wrapping_mul(16);
    let y = cell.y.wrapping_sub(1).wrapping_mul(16);
    let snapped_x = x & 0xFFEF;
    let snapped_y = y.wrapping_add(0x10) & 0xFFEF;
    BoardingSnap {
        cell: Cell::new(snapped_x / 16, (snapped_y / 16).wrapping_add(1)),
        pan_camera: (x | y) & 0x10 != 0,
    }
}

/// `VehicleBoardingFlags` (`$057C02`, `ps4.asm:117189-117199`): the selector
/// mask that a standing tile allows, indexed by the raw collision value
/// (`loc_45806`'s four-cell maximum, masked to four bits).
///
/// The cartridge's `FieldRoutine_Menu` fills `Vehicle_Boarding_Flags`
/// (`$FFFFEC7F`) from this table once, when the camp menu opens
/// (`ps4.asm:117126-117135`); the item actions then test one bit each,
/// Land Rover 0, Ice Digger 1, Hydrofoil 2 (`ps4.asm:123419-123465`).
///
/// | index (raw collision) | `$0` | `1` | `9` | `$A` | `$B` | else |
/// |---|---:|---:|---:|---:|---:|---:|
/// | mask | `$07` | `$00` | `$04` | `$07` | `$07` | `$00` |
///
/// Raw `1` is the map-change tile: no boarding there ("object reload" tiles
/// carry the party between maps). Raw `$A` is sand and `$B` Dezolis snow,
/// where all three machines may board; raw `9` is Motavia water, which only
/// the Hydrofoil can be launched from.
pub const VEHICLE_BOARDING_FLAGS: [u8; 16] = [
    0x07, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x04, 0x07, 0x07, 0x00, 0x00, 0x00, 0x00,
];

/// `Vehicle_Boarding_Flags` for the raw collision value the party stands on.
#[must_use]
pub const fn boarding_flags(raw_standing: u8) -> u8 {
    VEHICLE_BOARDING_FLAGS[(raw_standing & 0x0F) as usize]
}

/// The vehicle's fixed data, from `VehicleData` at `ps4.asm:321152`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VehicleProfile {
    /// The persisted selector value.
    pub index: u16,
    /// The retail label used by debug and battle presentation.
    pub name: &'static str,
    /// The sprite-pack sheet id.
    pub sheet_id: &'static str,
    /// Static HP, `VehicleData`'s first word (`ps4.asm:321152`): the battle
    /// copy's current and maximum HP at every battle's start (`loc_77AE`).
    pub hp: u16,
    /// Static strength.
    pub strength: u8,
    /// Static mental power.
    pub mental: u8,
    /// Static agility.
    pub agility: u8,
    /// Static dexterity.
    pub dexterity: u8,
    /// Static physical attack.
    pub attack: u16,
    /// Static physical defence.
    pub defence: u16,
    /// Static mental defence.
    pub mental_defence: u16,
    /// Static element properties.
    pub properties: [u8; ELEMENT_SLOTS],
    /// Retail skill availability mask.
    pub default_skill_mask: u8,
    /// Retail starting skill uses, before save changes.
    pub default_skill_uses: [u8; SKILL_SLOTS],
}

const VEHICLE_PROFILES: [VehicleProfile; 3] = [
    VehicleProfile {
        index: 1,
        name: "LAND ROVER",
        sheet_id: "LandRover",
        hp: 0x02E4,
        strength: 64,
        mental: 0,
        agility: 60,
        dexterity: 70,
        attack: 200,
        defence: 80,
        mental_defence: 50,
        properties: [1, 2, 1, 1, 1, 2, 3, 0, 0, 0, 0, 0, 0, 2],
        default_skill_mask: 0x03,
        default_skill_uses: [8, 8, 0, 0, 0, 0, 0, 0],
    },
    VehicleProfile {
        index: 2,
        name: "ICE DIGGER",
        sheet_id: "IceDigger",
        hp: 0x03C0,
        strength: 80,
        mental: 0,
        agility: 48,
        dexterity: 70,
        attack: 250,
        defence: 80,
        mental_defence: 50,
        properties: [1, 2, 1, 1, 1, 2, 3, 0, 0, 0, 0, 0, 0, 2],
        default_skill_mask: 0x50,
        default_skill_uses: [8, 4, 0, 0, 0, 0, 0, 0],
    },
    VehicleProfile {
        index: 3,
        name: "HYDROFOIL",
        sheet_id: "Hydrofoil",
        hp: 0x02A8,
        strength: 255,
        mental: 0,
        agility: 96,
        dexterity: 70,
        attack: 150,
        defence: 70,
        mental_defence: 40,
        properties: [1, 2, 1, 1, 1, 2, 3, 0, 0, 0, 0, 0, 0, 2],
        default_skill_mask: 0x0C,
        default_skill_uses: [4, 2, 0, 0, 0, 0, 0, 0],
    },
];

/// Returns the static record selected by `$F43C`, or `None` for on-foot and
/// out-of-range values.
#[must_use]
pub fn profile(index: u16) -> Option<&'static VehicleProfile> {
    VEHICLE_PROFILES
        .iter()
        .find(|profile| profile.index == index)
}

/// Returns the saved vehicle as the one battle fighter retail creates at a
/// battle's start.
///
/// Retail's `loc_78EE` writes `Obj_Fighters = 1` and replaces the ordinary
/// party with fighter id `Vehicle_Index + $B` (`ps4.asm:11408-11414`), and
/// `loc_77AE` fills that fighter from `VehicleData`: its current *and* maximum
/// HP are the static record's (`move.w (a0),curr_hp(a1)` /
/// `move.w (a0)+,max_hp(a1)`, `ps4.asm:11309-11310`). The skill mask and the
/// current skill uses come from `Saved_Vehicle_Stats` (`ps4.asm:11392-11402`),
/// and the battle's end copies only the uses back (`ps4.asm:6372-6389`). So every vehicle battle starts
/// at full static HP: damage never carries from one battle to the next. The
/// saved record's HP is ignored here; [`battle_member_with_hp`] builds a
/// fighter at a given HP for fixtures that model RAM directly.
#[must_use]
pub fn battle_member(index: u16, record: VehicleRecord) -> Option<PartyMember> {
    let hp = profile(index)?.hp;
    battle_member_with_hp(
        index,
        VehicleRecord {
            current_hp: hp,
            max_hp: hp,
            ..record
        },
    )
}

/// The vehicle fighter with `record`'s HP, mask and uses as they stand: an
/// oracle fixture or a test that sets `Vehicle_Stats` directly. A battle the
/// game starts uses [`battle_member`].
///
/// The record keeps its uses by **use slot**, not by mask bit: the first set
/// bit's skill spends use slot 0, the second's use slot 1. A new game seeds
/// pairs `$6/$7` and `$8/$9` for every machine, the Ice Digger's mask `$50`
/// included (`ps4.asm:88707-88730`, after `InitializeCharStats`);
/// `loc_68C0` (`ps4.asm:9889`) turns the skill window's row into the row-th
/// set bit, and `loc_B20A` (`ps4.asm:17037`) spends that row's use,
/// `$6A + 2*row`. So `skills` lists the mask's ids in bit order, and an id's
/// place in it is its use slot, the pairing a character's `skills` and
/// `curr_skill_uses` already have.
#[must_use]
pub fn battle_member_with_hp(index: u16, record: VehicleRecord) -> Option<PartyMember> {
    let profile = profile(index)?;
    let mut skills = [0; SKILL_SLOTS];
    let ids = (0..8_u8)
        .filter(|bit| record.skill_mask & (1 << bit) != 0)
        .map(|bit| bit + 1);
    for (slot, id) in skills.iter_mut().zip(ids) {
        *slot = id;
    }
    Some(PartyMember {
        character: (0x0B_u16 + index) as u8,
        name: profile.name.to_owned(),
        stats: Stats {
            name_bytes: [0; 6],
            profession: 0,
            level: 0,
            experience: 0,
            curr_hp: record.current_hp,
            max_hp: record.max_hp,
            curr_tp: 0,
            max_tp: 0,
            status: 0,
            strength: StatTriple::uniform(profile.strength),
            mental: StatTriple::uniform(profile.mental),
            agility: StatTriple::uniform(profile.agility),
            dexterity: StatTriple::uniform(profile.dexterity),
            attack: StatPair::uniform(profile.attack),
            defence: StatPair::uniform(profile.defence),
            mental_defence: StatPair::uniform(profile.mental_defence),
            element_props: profile.properties,
            element_shadow: profile.properties,
            weapon_elements: [0; 2],
            equipment: [0; EQUIPMENT_SLOTS],
            techniques: [0; TECHNIQUE_SLOTS],
            skills,
            curr_skill_uses: record.current_skill_uses,
            max_skill_uses: record.max_skill_uses,
            physical_prop_save: profile.properties[0],
            enemy_id: 0,
            gain_exp_flag: false,
        },
    })
}

/// What a mounted field tick asks the runtime to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VehicleEffect {
    /// A 32-pixel vehicle step ended.
    StepCompleted {
        /// The new standing cell.
        cell: Cell,
    },
    /// A map transition fired after the vehicle came to rest.
    Warp {
        /// The cell that fired it.
        from: Cell,
        /// The transition table that supplied it.
        trigger: WarpTrigger,
        /// Destination map.
        target_map: MapId,
        /// Destination cell.
        target_cell: Cell,
        /// Destination facing.
        facing: Direction,
        /// Where the followers line up on the load ([`crate::Warp::alignment`]).
        alignment: Option<Direction>,
    },
    /// A map-change tile had no corresponding transition record.
    WarpUnmapped {
        /// The map-change cell.
        cell: Cell,
    },
    /// The Action edge while standing: `loc_56084` writes `Event_Index` `$10`,
    /// `Event_GettingOffVehicle`, which decides whether the party may step
    /// down ([`dismount_allowed`]).
    GetOff,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct VehicleStep {
    direction: Direction,
    to: Cell,
    frame: u8,
    frames: u8,
}

/// Mounted field state on the retail 32-pixel vehicle grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VehicleState {
    index: u16,
    cell: Cell,
    facing: Direction,
    step_offset: u8,
    previous_standing: u8,
    step: Option<VehicleStep>,
    action_latched: bool,
    motion_ticks: u64,
}

impl VehicleState {
    /// Creates a mounted state at the supplied standing cell.
    #[must_use]
    pub fn new(map: &FieldMap, index: u16, cell: Cell, facing: Direction) -> Option<Self> {
        profile(index)?;
        let cell = map.normalize(cell)?;
        Some(Self {
            index,
            cell,
            facing,
            step_offset: DEFAULT_STEP_OFFSET,
            previous_standing: standing_collision(map, cell),
            step: None,
            action_latched: false,
            motion_ticks: 0,
        })
    }

    /// The selected vehicle index (`$F43C`).
    #[must_use]
    pub const fn index(self) -> u16 {
        self.index
    }

    /// The current 32-pixel-grid standing cell.
    #[must_use]
    pub const fn cell(self) -> Cell {
        self.cell
    }

    /// The current facing.
    #[must_use]
    pub const fn facing(self) -> Direction {
        self.facing
    }

    /// Whether the vehicle is between standing cells.
    #[must_use]
    pub const fn is_moving(self) -> bool {
        self.step.is_some()
    }

    /// Retail's `FieldObj_Step_Offset`, masked to its three legal bits.
    #[must_use]
    pub const fn step_offset(self) -> u8 {
        self.step_offset & 3
    }

    /// Changes the step selector used by the next movement. The field routine
    /// only gives Hydrofoil a second table block; selector 2 on Hydrofoil is
    /// outside the retail movement table and is rejected here.
    pub fn set_step_offset(&mut self, value: u8) {
        self.step_offset = value & 3;
    }

    /// The interpolated screen offset in pixels, in the same sign convention
    /// as the field renderer. A 32-pixel step is one vehicle movement unit.
    #[must_use]
    pub fn render_offset_16ths(self) -> (i32, i32) {
        let Some(step) = self.step else {
            return (0, 0);
        };
        let distance = (i32::from(step.frame) * 32) / i32::from(step.frames);
        match step.direction {
            Direction::Up => (0, -distance),
            Direction::Down => (0, distance),
            Direction::Left => (-distance, 0),
            Direction::Right => (distance, 0),
        }
    }

    /// Retail's 8.8 movement constants for the current selector.
    ///
    /// Block 0 is `$0200` (16 frames), block 1 `$0400` (8 frames), and block
    /// 2 `$0800` (4 frames), each over 32 pixels (`ps4.asm:94079`).
    #[must_use]
    pub fn step_timing(self) -> Option<(u8, u16)> {
        let mut block = self.step_offset();
        if self.index == 3 {
            block = block.saturating_add(1);
        }
        match block {
            0 => Some((16, 0x0200)),
            1 => Some((8, 0x0400)),
            2 => Some((4, 0x0800)),
            _ => None,
        }
    }

    /// Consecutive field ticks on which this body moved, including the
    /// landing. Unlike `is_moving`, this remains nonzero on the last tick of
    /// a step. It describes motion only and never gates input or encounters.
    #[must_use]
    pub const fn motion_ticks(self) -> u64 {
        self.motion_ticks
    }

    /// Ticks input through vehicle movement, collision, transitions and
    /// dismount. One call represents one field frame.
    pub fn tick(&mut self, map: &FieldMap, input: Input) -> Vec<VehicleEffect> {
        // FieldObj_VehicleMove ($0478CA) is bypassed during an existing
        // step. Even a released direction carries through the landing. The
        // next stationary/blocked call ($04793C/$047982) returns to rest.
        let in_step = self.is_moving();
        let effects = self.advance(map, input);
        self.motion_ticks = if in_step || self.is_moving() {
            self.motion_ticks.saturating_add(1)
        } else {
            0
        };
        effects
    }

    fn advance(&mut self, map: &FieldMap, input: Input) -> Vec<VehicleEffect> {
        let mut effects = Vec::new();
        let action = input.is_action();
        let action_edge = action && !self.action_latched;
        self.action_latched = action;

        if let Some(mut step) = self.step {
            step.frame = step.frame.saturating_add(1);
            if step.frame >= step.frames {
                self.cell = step.to;
                self.facing = step.direction;
                self.step = None;
                effects.push(VehicleEffect::StepCompleted { cell: self.cell });
                effects.extend(self.transition_effect(map));
            } else {
                self.step = Some(step);
            }
            return effects;
        }

        if action_edge {
            effects.push(VehicleEffect::GetOff);
            return effects;
        }

        let Some(direction) = input.direction() else {
            effects.extend(self.transition_effect(map));
            return effects;
        };
        self.facing = direction;
        let Some((frames, _constant)) = self.step_timing() else {
            return effects;
        };
        let Some(to) = map
            .neighbor(self.cell, direction)
            .and_then(|anchor| map.neighbor(anchor, direction))
        else {
            return effects;
        };
        if !can_enter(self.index, map, self.cell, direction) {
            return effects;
        }
        self.step = Some(VehicleStep {
            direction,
            to,
            frame: 1,
            frames,
        });
        effects
    }

    /// The one warp, if any, the cell just stepped onto starts.
    fn transition_effect(&mut self, map: &FieldMap) -> Option<VehicleEffect> {
        let from = self.cell;
        let warp = |warp: &crate::map::Warp| VehicleEffect::Warp {
            from,
            trigger: warp.trigger,
            target_map: warp.target_map,
            target_cell: warp.target_cell,
            facing: warp.facing,
            alignment: warp.alignment,
        };
        let raw = standing_collision(map, self.cell);
        if raw == 1 {
            if self.previous_standing == 1 {
                return None;
            }
            self.previous_standing = raw;
            return Some(
                map.warp_at(self.cell, WarpTrigger::MapChange)
                    .map_or(VehicleEffect::WarpUnmapped { cell: self.cell }, warp),
            );
        }
        self.previous_standing = raw;
        if CollisionType::from_raw(raw).is_blocking() {
            return None;
        }
        map.warp_at(self.cell, WarpTrigger::NormalGround).map(warp)
    }

    /// Re-anchors the vehicle after the bridge loads a destination map.
    pub fn enter_map(&mut self, map: &FieldMap, cell: Cell, facing: Direction) -> bool {
        let Some(cell) = map.normalize(cell) else {
            return false;
        };
        self.cell = cell;
        self.facing = facing;
        self.previous_standing = standing_collision(map, cell);
        self.step = None;
        self.action_latched = false;
        self.motion_ticks = 0;
        true
    }
}

/// The raw collision value under the vehicle's four 16-pixel footprint cells.
#[must_use]
pub fn standing_collision(map: &FieldMap, cell: Cell) -> u8 {
    footprint_max(map, cell, &[(0, -1), (1, -1), (0, 0), (1, 0)])
}

/// The raw collision values sampled in the requested vehicle direction.
#[must_use]
pub fn directional_collision(map: &FieldMap, cell: Cell, direction: Direction) -> u8 {
    let offsets: &[(i32, i32)] = match direction {
        Direction::Right => &[(2, -1), (3, -1), (2, 0), (3, 0)],
        Direction::Left => &[(-2, -1), (-1, -1), (-2, 0), (-1, 0)],
        Direction::Down => &[(0, 1), (1, 1), (0, 2), (1, 2)],
        Direction::Up => &[(0, -3), (1, -3), (0, -2), (1, -2)],
    };
    footprint_max(map, cell, offsets)
}

/// Returns whether `raw` is passable for a selected vehicle.
#[must_use]
pub const fn can_cross(index: u16, raw: u8) -> bool {
    match index {
        // Land Rover: only 0, 1 and sand (`$A`) are passable.
        1 => matches!(raw, 0 | 1 | 0xA),
        // Ice Digger: 0, 1, sand and ice (`$B`).
        2 => matches!(raw, 0 | 1 | 0xA | 0xB),
        // Hydrofoil: 0, 1, water (`9`) and sand (`$A`).
        3 => matches!(raw, 0 | 1 | 9 | 0xA),
        _ => false,
    }
}

/// Returns whether the whole four-cell vehicle footprint can move one unit.
#[must_use]
pub fn can_enter(index: u16, map: &FieldMap, cell: Cell, direction: Direction) -> bool {
    can_cross(index, directional_collision(map, cell, direction))
}

/// Returns whether the vehicle may dismount on its current standing cell.
/// Retail's `loc_4587A` accepts only a zero collision result.
#[must_use]
pub fn dismount_allowed(map: &FieldMap, cell: Cell) -> bool {
    standing_collision(map, cell) == 0
}

/// Returns whether a mounted vehicle suppresses a random battle on this frame.
/// Vehicle movement uses raw 1/2 and adjacent map-change samples for grace,
/// matching `RunRandomBattles` (`ps4.asm:116840-116884`).
#[must_use]
pub fn encounter_suppressed(map: &FieldMap, cell: Cell) -> bool {
    if matches!(standing_collision(map, cell), 1 | 2) {
        return true;
    }
    Direction::ALL
        .iter()
        .any(|&direction| directional_collision(map, cell, direction) == 1)
}

fn footprint_max(map: &FieldMap, cell: Cell, offsets: &[(i32, i32)]) -> u8 {
    offsets
        .iter()
        .map(|&(dx, dy)| {
            map.normalize_signed(i32::from(cell.x) + dx, i32::from(cell.y) + dy)
                .and_then(|sample| map.collision_at(sample))
                .map(CollisionType::to_raw)
                // The cartridge wraps overworld coordinates, while an absent
                // bounded sample is safest as solid for the vehicle footprint.
                .unwrap_or(0x0F)
        })
        .max()
        .unwrap_or(0x0F)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collision::CollisionGrid;
    use crate::map::{FieldMap, Topology};

    fn map(cells: Vec<u8>) -> FieldMap {
        let grid = CollisionGrid::new(8, 8, cells).expect("test grid");
        FieldMap::with_topology(MapId(0), grid, vec![], vec![], Topology::Torus).expect("test map")
    }

    #[test]
    fn boarding_snap_uses_original_word_bits_and_standing_y() {
        for (from, to, pan_camera) in [
            ((114, 177), (114, 177), false),
            ((115, 177), (114, 177), true),
            ((114, 178), (114, 179), true),
            ((115, 178), (114, 179), true),
            ((4095, 0), (4094, 1), true),
        ] {
            assert_eq!(
                boarding_snap(Cell::new(from.0, from.1)),
                BoardingSnap {
                    cell: Cell::new(to.0, to.1),
                    pan_camera,
                },
                "retail word transform from {from:?}"
            );
        }
    }

    #[test]
    fn selectors_match_retail_vehicle_masks() {
        for raw in 0..=0x0F {
            assert_eq!(can_cross(1, raw), matches!(raw, 0 | 1 | 0xA));
            assert_eq!(can_cross(2, raw), matches!(raw, 0 | 1 | 0xA | 0xB));
            assert_eq!(can_cross(3, raw), matches!(raw, 0 | 1 | 9 | 0xA));
        }
    }

    /// `VehicleBoardingFlags` is indexed by the standing raw collision, not by
    /// the map: the menu samples the party's four cells and keeps the maximum
    /// (`loc_45806`), then masks it to four bits (`ps4.asm:117132-117135`).
    #[test]
    fn boarding_flags_follow_the_standing_raw_collision() {
        // Normal ground: all three machines.
        assert_eq!(boarding_flags(0), 0x07);
        // A map-change tile carries the party between maps; nothing boards.
        assert_eq!(boarding_flags(1), 0x00);
        assert_eq!(boarding_flags(2), 0x00);
        assert_eq!(boarding_flags(8), 0x00);
        // Motavia water: the Hydrofoil only.
        assert_eq!(boarding_flags(9), 0x04);
        // Sand and Dezolis snow: all three.
        assert_eq!(boarding_flags(0xA), 0x07);
        assert_eq!(boarding_flags(0xB), 0x07);
        // Everything the table has no row for fails closed, and the index is
        // the low nibble: `FieldRoutine_Menu` masks the sampled byte with
        // `andi.w #$F` before it reads the table (`ps4.asm:117133`).
        assert_eq!(boarding_flags(0x0F), 0x00);
        for raw in 0..=0xFFu8 {
            assert_eq!(
                boarding_flags(raw),
                VEHICLE_BOARDING_FLAGS[usize::from(raw & 0x0F)],
                "raw {raw:#04X}"
            );
        }
        // The table is the nibble's own index space.
        assert_eq!(VEHICLE_BOARDING_FLAGS.len(), 16);
    }

    #[test]
    fn land_rover_samples_a_two_by_two_footprint() {
        let mut cells = vec![0; 64];
        cells[3 * 8 + 3] = 0xB;
        let map = map(cells);
        assert_eq!(standing_collision(&map, Cell::new(2, 4)), 0xB);
        assert_eq!(
            directional_collision(&map, Cell::new(1, 4), Direction::Right),
            0xB
        );
    }

    #[test]
    fn movement_is_four_pixels_per_frame_at_default_selector() {
        let map = map(vec![0; 64]);
        let mut state =
            VehicleState::new(&map, 1, Cell::new(2, 2), Direction::Down).expect("vehicle");
        assert_eq!(state.step_timing(), Some((8, 0x0400)));
        state.tick(&map, Input::Direction(Direction::Right));
        assert_eq!(state.render_offset_16ths(), (4, 0));
    }

    #[test]
    fn motion_includes_landings_and_turns_until_a_stopped_or_blocked_tick() {
        let ground = map(vec![0; 64]);
        let mut state = VehicleState::new(&ground, 1, Cell::new(2, 2), Direction::Down).unwrap();
        let right = Input::Direction(Direction::Right);
        for tick in 1..=24 {
            let input = match tick {
                1..=8 | 17 => right,
                9..=16 => Input::Direction(Direction::Left),
                _ => Input::Neutral,
            };
            let effects = state.tick(&ground, input);
            assert_eq!(state.motion_ticks(), tick);
            assert_eq!(state.is_moving(), tick % 8 != 0);
            assert_eq!(
                effects
                    .iter()
                    .any(|e| matches!(e, VehicleEffect::StepCompleted { .. })),
                tick % 8 == 0
            );
        }
        state.tick(&ground, Input::Neutral);
        assert_eq!(state.motion_ticks(), 0);
        for tick in 1..=8 {
            state.tick(&ground, right);
            assert_eq!(state.motion_ticks(), tick);
        }
        state.tick(&map(vec![8; 64]), right);
        assert_eq!(state.motion_ticks(), 0);
        state.tick(&ground, right);
        assert_eq!(state.motion_ticks(), 1);
        assert!(state.enter_map(&ground, Cell::new(4, 4), Direction::Left));
        assert_eq!(state.motion_ticks(), 0);
    }

    /// A battle starts the vehicle at its static HP whatever the saved record
    /// holds (`loc_77AE`); the mask and uses come from the record. Negative:
    /// the explicit-HP constructor keeps the record's HP.
    #[test]
    fn battle_member_starts_at_static_hp_with_saved_mask_and_uses() {
        let record = VehicleRecord {
            current_hp: 0x0065,
            max_hp: 0x03C0,
            skill_mask: 0x50,
            current_skill_uses: [1, 2, 3, 4, 5, 6, 7, 8],
            max_skill_uses: [8, 7, 6, 5, 4, 3, 2, 1],
            ..VehicleRecord::default()
        };
        let member = battle_member(2, record).expect("Ice Digger");
        assert_eq!(member.stats.curr_hp, 0x03C0);
        assert_eq!(member.stats.max_hp, 0x03C0);
        assert_eq!(member.stats.curr_skill_uses, record.current_skill_uses);
        assert_eq!(member.stats.max_skill_uses, record.max_skill_uses);
        let at = battle_member_with_hp(2, record).expect("Ice Digger");
        assert_eq!(at.stats.curr_hp, 0x0065);
    }

    #[test]
    fn battle_member_with_hp_carries_saved_hp_mask_and_uses() {
        let record = VehicleRecord {
            current_hp: 0x0123,
            max_hp: 0x0456,
            skill_mask: 0x05,
            current_skill_uses: [1, 2, 3, 4, 5, 6, 7, 8],
            max_skill_uses: [8, 7, 6, 5, 4, 3, 2, 1],
            ..VehicleRecord::default()
        };
        let member = battle_member_with_hp(1, record).expect("Land Rover");
        assert_eq!(member.character, 0x0C);
        assert_eq!(member.stats.curr_hp, 0x0123);
        assert_eq!(member.stats.max_hp, 0x0456);
        assert_eq!(member.stats.skills, [1, 3, 0, 0, 0, 0, 0, 0]);
        assert_eq!(member.stats.curr_skill_uses, record.current_skill_uses);
        assert_eq!(member.stats.max_skill_uses, record.max_skill_uses);
    }

    /// A new game's three records (`ps4.asm:88707-88730`) pair each mask's
    /// skills with use slots 0 and 1: the Ice Digger's NAPALM (5) and
    /// N-SPHER (7) carry 8 and 4, the Hydrofoil's TH.GRID (3) and X-BURST (4)
    /// 8 and 2. Negative: indexing the uses by bit reads the Ice Digger's
    /// `[4]` and `[6]`, both zero.
    #[test]
    fn a_new_game_vehicle_pairs_its_mask_skills_with_use_slots_0_and_1() {
        let game = crate::GameState::new();
        for (index, ids, uses) in [
            (1, [1, 2], [8, 8]),
            (2, [5, 7], [8, 4]),
            (3, [3, 4], [8, 2]),
        ] {
            let member = battle_member(index, game.vehicles()[usize::from(index) - 1])
                .expect("a retail vehicle");
            assert_eq!(member.stats.skills[..2], ids, "Vehicle_Index {index}");
            assert_eq!(member.stats.skills[2..], [0; 6], "Vehicle_Index {index}");
            assert_eq!(member.stats.curr_skill_uses[..2], uses);
            assert_eq!(member.stats.max_skill_uses[..2], uses);
        }
    }
}
