//! Pack-to-engine conversion: bridge errors, map construction, and record helpers.

use std::fmt;

use crate::effects::EffectOutcome;
use psiv_core::{
    BespokeFlag, BespokeKind, BespokeRandom, BespokeSet, Cell, CollisionGrid, Direction, FieldMap,
    FollowTarget, GameState, Leash, MapId, Npc, NpcId, PATTERN_48F36, PATTERN_49128,
    PATTERN_ESPER_GUARD, PATTERN_ESPER_GUARD_SECOND, PATTERN_MUSK_GUARD, PATTERN_TYPE5,
    PATTERN_TYPE17, PATTERN_TYPE35, PATTERN_TYPE36, WanderKind, WanderSet, WanderSpeed, Warp,
    WarpTrigger,
};
use psiv_data::{GameData, MapRecord, TransitionTable};

/// A defect found while converting a pack record into an engine map.
///
/// Bridge errors mean the pack and the engine disagree about what a map is —
/// a data bug or a schema drift, never a gameplay condition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BridgeError {
    /// A dimension or coordinate did not fit the engine's cell space.
    OutOfRange(String),
    /// The engine rejected the converted map.
    Rejected(String),
    /// A warp's facing byte is not one of the four the ROM defines.
    BadWarpFacing {
        /// The map being converted.
        map: u16,
        /// The warp's index in the record.
        warp: u32,
        /// The raw facing byte.
        byte: u8,
    },
    /// The requested map is not in the pack.
    NotPacked(u16),
}

impl fmt::Display for BridgeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BridgeError::OutOfRange(what) => write!(f, "value out of engine range: {what}"),
            BridgeError::Rejected(why) => write!(f, "engine rejected converted map: {why}"),
            BridgeError::BadWarpFacing { map, warp, byte } => write!(
                f,
                "map {map:#05x} warp {warp}: facing byte {byte:#04x} is not one of 0/4/8/$C"
            ),
            BridgeError::NotPacked(id) => write!(f, "map {id:#05x} is not in the pack"),
        }
    }
}

impl std::error::Error for BridgeError {}

/// A warp record's character alignment byte as the direction the followers
/// line up in: `loc_535D4` jumps into `loc_53642`'s five-entry table by it
/// (`ps4.asm:110886-110918`): 0 none, 4 down, 8 up, `$C` left, `$10` right.
fn warp_alignment(map: u16, warp: u32, byte: u8) -> Result<Option<Direction>, BridgeError> {
    match byte {
        0 => Ok(None),
        4 => Ok(Some(Direction::Down)),
        8 => Ok(Some(Direction::Up)),
        12 => Ok(Some(Direction::Left)),
        16 => Ok(Some(Direction::Right)),
        _ => Err(BridgeError::Rejected(format!(
            "map {map:#05x} warp {warp}: alignment byte {byte:#04x} is not one of 0/4/8/$C/$10"
        ))),
    }
}

fn cell_u16(x: u32, y: u32, what: &str) -> Result<Cell, BridgeError> {
    let x = u16::try_from(x).map_err(|_| BridgeError::OutOfRange(format!("{what} x={x}")))?;
    let y = u16::try_from(y).map_err(|_| BridgeError::OutOfRange(format!("{what} y={y}")))?;
    Ok(Cell::new(x, y))
}

fn direction(d: psiv_data::Direction) -> Direction {
    match d {
        psiv_data::Direction::Up => Direction::Up,
        psiv_data::Direction::Down => Direction::Down,
        psiv_data::Direction::Left => Direction::Left,
        psiv_data::Direction::Right => Direction::Right,
    }
}

/// A placed object with no art and no dialogue entry is collision-only.
///
/// Invisible objects with a nonzero dialogue id are real hidden triggers in
/// the pack, so `sprite_reason` alone is not a talk filter. Conversely, an
/// artless object with dialogue id zero has nothing for the runtime's dialogue
/// consumer to open. Keep this derived from the pack's existing fields rather
/// than teaching the core about field-object symbols.
fn dialogue_probe_eligible(npc: &psiv_data::Npc) -> bool {
    npc.sprite_reason.is_none() || npc.dialogue_id != 0
}

/// Converts one pack record into an engine [`FieldMap`].
///
/// Warps with no trigger area (`rect == None` — dead data the manifest
/// counts) are dropped. A warp facing byte outside the ROM's four values is a
/// hard error; an NPC facing byte outside them falls back to down, because
/// scenery objects reuse the byte for non-directional state and their facing
/// never affects collision.
pub fn field_map(record: &MapRecord) -> Result<FieldMap, BridgeError> {
    field_map_patched(record, None)
}

/// [`field_map`], with a map-effects outcome applied during construction —
/// the cartridge's own order: `MapDataManager` runs inside map load, so a
/// patched map never exists unpatched.
pub fn field_map_patched(
    record: &MapRecord,
    outcome: Option<&EffectOutcome>,
) -> Result<FieldMap, BridgeError> {
    field_map_retaining_objects(record, outcome, &[])
}

/// The field map a fresh map entry builds: the effect-patched layout and
/// objects, then the treasure chests with lids from the saved chest flags.
/// Every fresh entry (map change, save load) and every offline planner uses
/// this one builder, so no caller can get a map that silently lacks chests.
///
/// # Errors
///
/// [`BridgeError`] when the record does not convert.
pub fn field_map_entered(
    record: &MapRecord,
    effects: &EffectOutcome,
    game: &GameState,
) -> Result<FieldMap, BridgeError> {
    let mut map = field_map_patched(record, Some(effects))?;
    attach_chests(&mut map, record, game, &[], effects)?;
    Ok(map)
}

/// LoadTreasureChests follows map NPC allocation. Keep live lids on a battle
/// or chunk refresh; a real map entry reconstructs them from the saved flags.
pub(super) fn attach_chests(
    map: &mut FieldMap,
    record: &MapRecord,
    game: &GameState,
    objects: &[Npc],
    outcome: &EffectOutcome,
) -> Result<(), BridgeError> {
    let chests = record
        .treasure_chests
        .iter()
        .enumerate()
        .map(|(index, record)| {
            let range = |what| BridgeError::OutOfRange(format!("chest {index}: {what}"));
            let contents = match record.contents_type {
                psiv_data::ContentsType::Item => psiv_core::ChestContents::Item(
                    record
                        .item_id
                        .and_then(|id| u8::try_from(id).ok())
                        .filter(|id| *id != 0)
                        .ok_or_else(|| range("item"))?,
                ),
                psiv_data::ContentsType::Meseta => {
                    psiv_core::ChestContents::Meseta(record.meseta.ok_or_else(|| range("meseta"))?)
                }
            };
            Ok(psiv_core::Chest {
                cell: cell_u16(record.x_cell, record.y_cell, "chest")?,
                flag: u8::try_from(record.chest_flag).map_err(|_| range("flag"))?,
                contents,
                white: record.white_chest,
                index,
            })
        })
        .collect::<Result<Vec<_>, BridgeError>>()?;
    let base = map.npcs().len();
    map.with_chests(chests, |chest| {
        objects.get(base + chest.index).map_or_else(
            || game.chest_is_open(chest),
            |npc| npc.facing == Direction::Up,
        )
    })
    .map_err(|e| BridgeError::Rejected(e.to_string()))?;
    for index in base..map.npcs().len() {
        let active =
            objects.get(index).is_none_or(|npc| npc.active) && !outcome.despawns.contains(&index);
        map.set_npc_active(index, active)
            .map_err(|e| BridgeError::Rejected(e.to_string()))?;
    }
    Ok(())
}

/// Battle return skips LoadMapObjects, but still runs MapDataManager. Retain
/// the live object records before applying its new despawns and type writes.
pub(super) fn field_map_retaining_objects(
    record: &MapRecord,
    outcome: Option<&EffectOutcome>,
    objects: &[Npc],
) -> Result<FieldMap, BridgeError> {
    if let Some(out) = outcome
        && !out.unknown_banks.is_empty()
    {
        return Err(BridgeError::Rejected(format!(
            "map {}: effect schema drift: {:?}",
            record.label(),
            out.unknown_banks
        )));
    }
    // The grid: the variant's collision when a layout_replace is active,
    // the record's otherwise; then any resolved layout_write cells.
    let (width_u32, height_u32, mut cells): (u32, u32, Vec<u8>) = match outcome
        .and_then(|o| o.variant)
    {
        Some(index) => {
            let variant = record.layout_variants.get(index).ok_or_else(|| {
                BridgeError::Rejected(format!("map {}: variant {index} missing", record.label()))
            })?;
            let flat: Vec<u8> = variant.collision.rows.iter().flatten().copied().collect();
            (
                variant.collision.width_cells,
                variant.collision.height_cells,
                flat,
            )
        }
        None => {
            let grid = &record.collision.grid;
            (
                grid.width(),
                grid.height(),
                grid.cells().iter().map(|c| c.code()).collect(),
            )
        }
    };
    if let Some(out) = outcome {
        for &(x, y, collision) in &out.cell_patches {
            if x < width_u32 && y < height_u32 {
                cells[(y * width_u32 + x) as usize] = collision;
            } else {
                return Err(BridgeError::OutOfRange(format!(
                    "map {}: layout_write cell ({x},{y})",
                    record.label()
                )));
            }
        }
    }
    let width = u16::try_from(width_u32)
        .map_err(|_| BridgeError::OutOfRange(format!("width {width_u32}")))?;
    let height = u16::try_from(height_u32)
        .map_err(|_| BridgeError::OutOfRange(format!("height {height_u32}")))?;
    let grid = CollisionGrid::new(width, height, cells)
        .map_err(|e| BridgeError::Rejected(e.to_string()))?;

    let mut warps = Vec::new();
    for warp in &record.warps {
        let Some(rect) = &warp.rect else { continue };
        let origin = cell_u16(rect.x, rect.y, "warp rect")?;
        let far = cell_u16(
            rect.x + rect.width.saturating_sub(1),
            rect.y + rect.height.saturating_sub(1),
            "warp rect end",
        )?;
        let source = psiv_core::CellRect::new(
            origin.x,
            origin.y,
            far.x - origin.x + 1,
            far.y - origin.y + 1,
        );
        let trigger = match warp.table {
            TransitionTable::Normal => WarpTrigger::NormalGround,
            TransitionTable::MapChange => WarpTrigger::MapChange,
        };
        let facing = warp
            .facing
            .direction()
            .map(direction)
            .ok_or(BridgeError::BadWarpFacing {
                map: record.id.0,
                warp: warp.index,
                byte: warp.facing.id,
            })?;
        warps.push(Warp {
            source,
            trigger,
            target_map: MapId(warp.target.id.0),
            target_cell: cell_u16(
                warp.destination.x_cell,
                warp.destination.y_cell,
                "warp destination",
            )?,
            facing,
            alignment: warp_alignment(record.id.0, warp.index, warp.character_alignment)?,
        });
    }

    let mut npcs = Vec::new();
    for (index, npc) in record.npcs.iter().enumerate() {
        let cell = cell_u16(npc.x_cell, npc.y_cell, "npc")?;
        let facing = npc
            .facing
            .direction()
            .map(direction)
            .unwrap_or(Direction::Down);
        // 85 retail objects sit on half-cells; the sub-cell offset is what
        // lets the ±8px talk range reach them from both straddled cells.
        let offset =
            psiv_core::SubCellOffset::new((npc.x_pixels % 16) as u8, (npc.y_pixels % 16) as u8);
        // Effects apply at construction: a rewritten object carries its new
        // id from the first tick, a despawned one is born inactive.
        let mut object = objects.get(index).copied().unwrap_or_else(|| {
            Npc::with_offset(NpcId(npc.object_id), cell, offset, facing)
                .with_camera_bypass(npc.camera_bypass)
                .with_interactable(npc.interactable)
                .with_talkable(dialogue_probe_eligible(npc))
        });
        let object_id = outcome
            .and_then(|o| {
                // `MapDataManager` writes in list order, so the last
                // rewrite of an object is the id it keeps.
                o.rewrites
                    .iter()
                    .rfind(|(i, _)| *i == index)
                    .map(|(_, id)| *id)
            })
            .unwrap_or(object.id.0);
        object.id = NpcId(object_id);
        object.active &= outcome.is_none_or(|o| !o.despawns.contains(&index));
        if let Some(&(x, y)) = outcome.and_then(|o| o.positions.get(&index)) {
            // An axis the routine leaves alone keeps the object's own word:
            // the record's on a fresh load, the live one (cell and sub-cell
            // offset, the standing-cell shift undone) on a refresh that keeps
            // the objects.
            let (live_x, live_y) = match objects.get(index) {
                Some(live) => (
                    u32::from(live.cell.x) * 16 + u32::from(live.offset.x),
                    u32::from(live.cell.y).saturating_sub(1) * 16 + u32::from(live.offset.y),
                ),
                None => (npc.x_pixels, npc.y_pixels),
            };
            let x = x.map_or(live_x, u32::from);
            let y = y.map_or(live_y, u32::from);
            object.cell = cell_u16(x / 16, y / 16 + 1, "npc")?;
            object.offset = psiv_core::SubCellOffset::new((x % 16) as u8, (y % 16) as u8);
        }
        npcs.push(object);
    }

    // The overworlds are tori: the cartridge itself selects the paged/wrapping
    // path by `Field_Map_Index & $FFFE == 0`, so hard-coding ids 0 and 1 here
    // is fidelity, not shortcut. Layout patches are event-flag-gated and no
    // flags exist at a fresh spawn, so none apply yet; when flag state lands,
    // the bridge applies active patches to the grid and rebuilds the map (see
    // FieldMap's contract docs).
    let topology = match record.id.0 {
        0 | 1 => psiv_core::Topology::Torus,
        _ => psiv_core::Topology::Bounded,
    };
    FieldMap::with_topology(MapId(record.id.0), grid, warps, npcs, topology)
        .map_err(|e| BridgeError::Rejected(e.to_string()))
}

/// The wandering objects on a map: the packed routines whose random calls have
/// been transcribed in `docs/field/NPC_WANDER.md`. Fixed-position and bespoke
/// routines remain out of this list; they are not silently approximated as
/// generic walkers.
pub(super) fn build_wander(map: &FieldMap, record: &MapRecord) -> Result<WanderSet, BridgeError> {
    let objects: Vec<(usize, WanderKind)> = (0..record.npcs.len())
        .filter(|&i| map.npcs().get(i).is_some_and(|object| object.active))
        .filter_map(|i| Some((i, wander_kind(live_symbol(map, record, i))?)))
        .collect();
    WanderSet::build(map, &objects).map_err(|e| BridgeError::Rejected(e.to_string()))
}

/// The routine that runs object `i`: the record's own, unless a map-load
/// routine (`MapDataManager`'s `move.w #id, (a4)`) or a scene wrote another id
/// over it, in which case the live id's routine. Movement follows the routine
/// word, not the record it was loaded from.
fn live_symbol<'a>(map: &FieldMap, record: &'a MapRecord, i: usize) -> Option<&'a str> {
    let npc = record.npcs.get(i)?;
    match map.npcs().get(i) {
        Some(object) if object.id.0 != npc.object_id => psiv_data::field_object_symbol(object.id.0),
        _ => npc.symbol.as_deref(),
    }
}

/// The transcribed random walkers, by routine symbol.
fn wander_kind(symbol: Option<&str>) -> Option<WanderKind> {
    Some(match symbol? {
        "NPCType2" => WanderKind::Type2,
        "NPCType3" => WanderKind::Type3,
        "NPCType4" => WanderKind::Type4,
        "NPCType28" => WanderKind::Type28,
        "loc_490B8" => WanderKind::StoreWoman,
        "loc_49746" => WanderKind::ClinicWoman,
        "Penguin" => WanderKind::Penguin,
        "Butterfly" => WanderKind::Butterfly,
        "MuskCat" => WanderKind::MuskCat,
        "Xanafalgue" => WanderKind::Xanafalgue,
        _ => return None,
    })
}

/// Gives every retained object whose routine word or presence a refresh
/// changed the controller its new routine has: a map-load rewrite on a walk
/// that keeps the objects (`rewalk_map_retaining_objects`, the scene layout
/// writes) is a `move.w #id, (a4)` like a scene's, so the old routine stops
/// and the new one starts as its init leaves it. Objects the refresh left
/// alone keep their controllers, clocks and steps.
pub(super) fn reconcile_controllers(
    before: &[Npc],
    map: &FieldMap,
    record: &MapRecord,
    wander: &mut WanderSet,
    bespoke: &mut BespokeSet,
) {
    for (i, object) in map.npcs().iter().enumerate() {
        let Some(old) = before.get(i) else { continue };
        if old.id == object.id && old.active == object.active {
            continue;
        }
        wander.remove(i);
        bespoke.remove(i);
        if !object.active {
            continue;
        }
        if let Some(kind) = wander_kind(live_symbol(map, record, i)) {
            wander.install(i, kind);
        }
        if let Some(kind) = bespoke_kind_at(map, record, i) {
            bespoke.install(i, kind);
        }
    }
}

const fn leash(x_max: u8, y_max: u8, x: u8, y: u8) -> Leash {
    Leash { x_max, y_max, x, y }
}

const fn fixed(command: u8, speed: WanderSpeed, leash: Leash) -> BespokeKind {
    BespokeKind::Fixed {
        command,
        speed,
        leash,
    }
}

const fn pattern(commands: &'static [u8], speed: WanderSpeed, leash: Leash) -> BespokeKind {
    BespokeKind::Pattern {
        commands,
        speed,
        leash,
    }
}

/// Converts every post-wave-7 routine into an explicit core classification.
///
/// The match is intentionally symbol-based. Object ids are the jump-table
/// offsets, but the pack already gives us the disassembly symbol and that is
/// the stable provenance key used by the census.
fn bespoke_kind(symbol: Option<&str>) -> Option<BespokeKind> {
    use BespokeKind::{
        FlaggedFollow, FlaggedPattern, FlaggedRandom, Follow, PresentationOnly, Random,
        SceneDriven, StaticAnimation,
    };
    Some(match symbol? {
        // Deterministic field walkers and fixed attempts.
        "NPCType5" => pattern(PATTERN_TYPE5, WanderSpeed::Selector1, leash(2, 2, 0, 2)),
        "NPCType6" => FlaggedFollow {
            flag: BespokeFlag::PrincipalConfession,
            before: 2,
            target: FollowTarget::LeaderGuard,
            follow_when_set: false,
            speed: WanderSpeed::Selector2,
            leash: leash(2, 0, 1, 0),
        },
        "NPCType7" => Follow {
            target: FollowTarget::LeaderRanch,
            speed: WanderSpeed::Selector1,
            leash: leash(1, 0, 1, 0),
        },
        "NPCType8" => FlaggedRandom {
            flag: BespokeFlag::IgglanovaZema,
            kind: BespokeRandom::Igglanova,
            speed: WanderSpeed::Selector0,
            leash: leash(16, 16, 8, 8),
        },
        "NPCType9" => fixed(1, WanderSpeed::Selector0, leash(16, 0, 8, 0)),
        "NPCType10" => fixed(3, WanderSpeed::Selector0, leash(0, 16, 0, 8)),
        "NPCType11" => Random {
            kind: BespokeRandom::SequenceChoice,
            speed: WanderSpeed::Selector1,
            leash: leash(11, 1, 4, 1),
        },
        "NPCType12" => Random {
            kind: BespokeRandom::Mouse,
            speed: WanderSpeed::Selector1,
            leash: leash(16, 16, 8, 8),
        },
        "NPCType13" => Random {
            kind: BespokeRandom::FilteredCardinal,
            speed: WanderSpeed::Selector0,
            leash: leash(4, 0, 0, 0),
        },
        "NPCType14" => StaticAnimation,
        "NPCType16" => fixed(2, WanderSpeed::Selector0, leash(16, 0, 8, 0)),
        "NPCType17" => pattern(PATTERN_TYPE17, WanderSpeed::Selector1, leash(4, 4, 0, 0)),
        "NPCType18" => fixed(3, WanderSpeed::Selector0, Leash::ZERO),
        "NPCType19" => fixed(1, WanderSpeed::Selector0, Leash::ZERO),
        "NPCType20" | "NPCType21" | "NPCType22" | "NPCType23" | "NPCType24" | "NPCType25"
        | "NPCType26" | "NPCType29" => StaticAnimation,
        "NPCType27" => fixed(2, WanderSpeed::Selector1, leash(16, 0, 8, 0)),
        "NPCType30" => fixed(4, WanderSpeed::Selector0, leash(2, 16, 2, 8)),
        "NPCType31" => fixed(2, WanderSpeed::Selector0, leash(16, 0, 8, 0)),
        "NPCType33" => fixed(3, WanderSpeed::Selector0, leash(0, 16, 0, 8)),
        "NPCType34" => fixed(4, WanderSpeed::Selector0, leash(0, 16, 0, 8)),
        "NPCType35" => pattern(PATTERN_TYPE35, WanderSpeed::Selector1, leash(6, 4, 0, 0)),
        "NPCType36" => pattern(PATTERN_TYPE36, WanderSpeed::Selector1, leash(6, 4, 2, 0)),
        "Mouse" => Random {
            kind: BespokeRandom::Mouse,
            speed: WanderSpeed::Selector0,
            leash: leash(16, 16, 8, 8),
        },
        "Prisoner" => Random {
            kind: BespokeRandom::Prisoner,
            speed: WanderSpeed::Selector0,
            leash: leash(1, 0, 0, 0),
        },
        "Rocky" => pattern(PATTERN_TYPE5, WanderSpeed::Selector0, leash(4, 4, 2, 2)),
        "SmallWhiteDuck" | "SmallBrownDuck" => Random {
            kind: BespokeRandom::FilteredCardinal,
            speed: WanderSpeed::Selector0,
            leash: leash(32, 32, 16, 16),
        },
        "loc_48F36" => pattern(PATTERN_48F36, WanderSpeed::Selector0, leash(4, 0, 1, 0)),
        "loc_48F96" => fixed(2, WanderSpeed::Selector0, Leash::ZERO),
        "loc_48FF4" => fixed(4, WanderSpeed::Selector0, leash(0, 16, 0, 8)),
        "loc_49128" => pattern(PATTERN_49128, WanderSpeed::Selector0, leash(16, 4, 1, 0)),
        "loc_49192" => Follow {
            target: FollowTarget::PreviousObject,
            speed: WanderSpeed::Selector0,
            leash: leash(32, 32, 16, 16),
        },
        "loc_497A8" => fixed(4, WanderSpeed::Selector0, leash(4, 4, 4, 2)),
        "loc_4980A" => fixed(3, WanderSpeed::Selector0, leash(4, 4, 0, 2)),
        "loc_4986C" => fixed(2, WanderSpeed::Selector0, leash(1, 0, 0, 0)),
        "loc_498CA" => fixed(2, WanderSpeed::Selector0, Leash::ZERO),
        "NPCHahnNearBasement" => pattern(&[3, 4], WanderSpeed::Selector1, leash(1, 0, 1, 0)),
        "Pana" => fixed(2, WanderSpeed::Selector0, leash(16, 0, 8, 0)),
        "Juza" => fixed(2, WanderSpeed::Selector0, Leash::ZERO),
        "StrayRocky" => fixed(3, WanderSpeed::Selector0, leash(2, 0, 0, 0)),
        "EsperGuard" => FlaggedPattern {
            flag: BespokeFlag::EspMansionGuards,
            before: 2,
            after: PATTERN_ESPER_GUARD,
            speed: WanderSpeed::Selector0,
            leash: leash(16, 0, 8, 0),
        },
        "InnerEsperGuards" => FlaggedPattern {
            flag: BespokeFlag::InnerSanctuary,
            before: 1,
            after: PATTERN_ESPER_GUARD,
            speed: WanderSpeed::Selector0,
            leash: leash(16, 0, 8, 0),
        },
        "MuskCatGuard" => FlaggedPattern {
            flag: BespokeFlag::MuskCats,
            before: 2,
            after: PATTERN_MUSK_GUARD,
            speed: WanderSpeed::Selector0,
            leash: leash(16, 0, 8, 0),
        },
        "FellowPenguin" => BespokeKind::FlaggedFollow {
            flag: BespokeFlag::Penguin,
            before: 2,
            target: FollowTarget::PartyTail,
            follow_when_set: true,
            speed: WanderSpeed::Selector0,
            leash: leash(4, 4, 2, 4),
        },
        "loc_496C6" => Follow {
            target: FollowTarget::ObjectAt(9),
            speed: WanderSpeed::Selector0,
            leash: leash(32, 32, 16, 16),
        },
        // `FieldObj_Tinkerbell` (`$330`, `ps4.asm:96627`): installed onto
        // RockyHouse object 2 by `MapDataMan_RockyHouse` once Rocky is home;
        // records Rocky's (`$FFFFC3C0`, object 3) cell whenever he is between
        // steps and walks there with `$2020/$1010` leash.
        "Tinkerbell" => Follow {
            target: FollowTarget::ObjectCell(3),
            speed: WanderSpeed::Selector0,
            leash: leash(32, 32, 16, 16),
        },

        // Input, mode, and cast-owned actors. Their input is scene authority,
        // so inventing a field AI here would put scene logic in the bridge.
        "AlysAngerTower"
        | "DemiSpaceportWaiting"
        | "GryzSpaceportWaiting"
        | "HahnSpaceportWaiting"
        | "KingRappyFlyingAway"
        | "KyraSpaceportWaiting"
        | "NPCDemiSpaceport"
        | "NPCGryz"
        | "NPCGryzSpaceport"
        | "NPCHahnSpaceport"
        | "NPCKyra"
        | "NPCKyraSpaceport"
        | "NPCRajaSpaceport"
        | "NPCRika"
        | "NPCScriptMove"
        | "NPCWren"
        | "Raja"
        | "RajaSpaceportWaiting"
        | "Rika"
        | "NPCAlysPiata" => SceneDriven,

        // Fixed art/animation routines: they update position and animation
        // state, but never consume the field RNG or choose a cell direction.
        "BigFire"
        | "CaveWallPiece"
        | "DElmLars"
        | "DarkForce1"
        | "DarkForce2"
        | "DeVars"
        | "DemiTrapped"
        | "DorinChair"
        | "EclipseTorch"
        | "FractOoze"
        | "Igglanova"
        | "KingRappy"
        | "LutzMirror"
        | "LyingDownMuskCat"
        | "MuskCatChiefBottomHalf"
        | "MuskCatChiefTopHalf"
        | "NPCAlysInBed"
        | "NPCHahn"
        | "NPCRune"
        | "Pennant"
        | "PrisonDoor"
        | "ProfHoltPetrified"
        | "RajaInBed"
        | "SaLews"
        | "SandWormCarving"
        | "StudentInBed"
        | "TallasShoes"
        | "TonoeBasementDoor"
        | "TrappingRopes"
        | "ZemaRocks"
        | "GravestoneHalf"
        | "loc_49212"
        | "loc_49406"
        | "loc_49442"
        | "loc_49502"
        | "loc_49542"
        | "loc_4BDF0"
        | "loc_4BE38"
        | "loc_4BE80" => StaticAnimation,

        // These bodies have deterministic render/animation state, but their
        // movement is not a cell walk and belongs to the visual/special-object
        // lane. MileSandWorm's later draw is gated by visual animation state,
        // which this field lane deliberately does not synthesize.
        "BarrierBeam1" | "BarrierBeam3" => BespokeKind::BarrierBeam { even: false },
        "BarrierBeam2" | "BarrierBeam4" => BespokeKind::BarrierBeam { even: true },
        "Barrier" | "BigDuck" | "Blindheads" | "ChestBarrier" | "GiLeFarg"
        | "XeAThoulAirCastle" | "MileSandWorm" => PresentationOnly,
        _ => return None,
    })
}

/// The second Esper guard's route: right where the first goes left.
fn esper_second_guard(kind: BespokeKind, second: bool) -> BespokeKind {
    match kind {
        BespokeKind::FlaggedPattern {
            flag,
            before,
            speed,
            leash,
            ..
        } if second => BespokeKind::FlaggedPattern {
            flag,
            before,
            after: PATTERN_ESPER_GUARD_SECOND,
            speed,
            leash,
        },
        other => other,
    }
}

/// Builds the explicit post-wave-7 actor set for a map.
pub(super) fn build_bespoke(map: &FieldMap, record: &MapRecord) -> Result<BespokeSet, BridgeError> {
    let objects: Vec<(usize, BespokeKind)> = (0..record.npcs.len())
        .filter(|&i| map.npcs().get(i).is_some_and(|object| object.active))
        .filter_map(|i| Some((i, bespoke_kind_at(map, record, i)?)))
        .collect();
    BespokeSet::build(map, &objects).map_err(|e| BridgeError::Rejected(e.to_string()))
}

/// Object `i`'s bespoke routine, from its live routine word.
fn bespoke_kind_at(map: &FieldMap, record: &MapRecord, i: usize) -> Option<BespokeKind> {
    let symbol = live_symbol(map, record, i);
    let rewritten = map
        .npcs()
        .get(i)
        .zip(record.npcs.get(i))
        .is_some_and(|(object, npc)| object.id.0 != npc.object_id);
    let kind = match bespoke_kind(symbol) {
        Some(kind) => kind,
        // A scene-only routine (`scene_routine_kind`) a map-load wrote.
        None if rewritten => map
            .npcs()
            .get(i)
            .and_then(|object| psiv_core::scene_routine_kind(object.id.0))?,
        None => return None,
    };
    // `FieldObj_EsperGuard` / `FieldObj_InnerEsperGuards` read the route
    // table of the second guard when the object before them has the guard's
    // id word (`cmpi.w #$8268 / #$826C, -$40(a4)`, `ps4.asm:97172`, `:97206`).
    let follows_a_guard = i > 0
        && matches!(symbol, Some("EsperGuard" | "InnerEsperGuards"))
        && live_symbol(map, record, i - 1) == symbol;
    Some(esper_second_guard(kind, follows_a_guard))
}

/// Object initialisers in the retail routine clear these two transient/story
/// bits before their first main pass. Doing it after `MapDataManager` effects
/// preserves the cartridge's order without making the save format scene-aware.
pub(super) fn clear_bespoke_entry_flags(game: &mut GameState, record: &MapRecord) {
    if record
        .npcs
        .iter()
        .any(|npc| npc.symbol.as_deref() == Some("FellowPenguin"))
    {
        let _ = game.clear(psiv_core::Flag::event(0x8A));
    }
    if record
        .npcs
        .iter()
        .any(|npc| npc.symbol.as_deref() == Some("EsperGuard"))
    {
        let _ = game.clear(psiv_core::Flag::temp(0x1A));
    }
}

/// Character id by party-sheet symbol (`CharFieldArtPtrs` order is the id).
pub(super) fn char_id_by_symbol(data: &GameData, symbol: &str) -> Option<u8> {
    (0..11)
        .find(|&slot| {
            data.party_sheet(slot)
                .is_some_and(|sheet| sheet.id == symbol)
        })
        .map(|slot| slot as u8)
}

#[cfg(test)]
mod tests {
    use super::*;
    use psiv_core::{WanderState, Wanderer};

    #[test]
    fn bespoke_leashes_preserve_disassembly_word_byte_order() {
        let cases = [
            (
                "NPCType5",
                Leash {
                    x_max: 2,
                    y_max: 2,
                    x: 0,
                    y: 2,
                },
            ),
            (
                "loc_48F36",
                Leash {
                    x_max: 4,
                    y_max: 0,
                    x: 1,
                    y: 0,
                },
            ),
        ];

        for (symbol, expected) in cases {
            assert_eq!(bespoke_kind(Some(symbol)).unwrap().leash(), expected);
        }
    }

    /// Mile (`$01D`) from the local pack: the ranch owner (object 0,
    /// `NPCType7`, `$50`) and the townsfolk walkers (`NPCType2`, `$3C`).
    fn mile() -> Option<MapRecord> {
        let pack = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../runtime-pack"));
        if !pack.join("manifest.json").is_file() {
            eprintln!("pack absent; skipping");
            return None;
        }
        let data = GameData::load(pack).expect("pack loads");
        Some(data.map(psiv_data::MapId(0x01D)).expect("Mile").clone())
    }

    fn placed(record: &MapRecord, at: (Option<u16>, Option<u16>), objects: &[Npc]) -> Npc {
        let mut outcome = EffectOutcome::default();
        outcome.positions.insert(0, at);
        field_map_retaining_objects(record, Some(&outcome), objects)
            .expect("map builds")
            .npcs()[0]
    }

    /// A one-axis position write keeps the other axis: the record's word on a
    /// fresh load, the live cell and sub-cell offset on a refresh that keeps
    /// the objects. A two-axis write replaces both either way.
    #[test]
    fn a_position_write_keeps_the_axis_it_does_not_write() {
        let Some(record) = mile() else { return };
        let offset = psiv_core::SubCellOffset::new;
        // Fresh: the record's (`$130,$2C0`) on the unwritten axis.
        let fresh = placed(&record, (Some(0x110), None), &[]);
        assert_eq!(
            (fresh.cell, fresh.offset),
            (Cell::new(0x11, 45), offset(0, 0))
        );
        let fresh = placed(&record, (None, Some(0x2D8)), &[]);
        assert_eq!(
            (fresh.cell, fresh.offset),
            (Cell::new(19, 46), offset(0, 8))
        );

        // Retained: the object has moved to (21, 40) and sits on half cells.
        let mut live = field_map(&record).expect("map builds").npcs().to_vec();
        live[0].cell = Cell::new(21, 40);
        live[0].offset = offset(8, 8);
        let x_only = placed(&record, (Some(0x110), None), &live);
        assert_eq!(
            (x_only.cell, x_only.offset),
            (Cell::new(0x11, 40), offset(0, 8))
        );
        let y_only = placed(&record, (None, Some(0x2D0)), &live);
        assert_eq!(
            (y_only.cell, y_only.offset),
            (Cell::new(21, 46), offset(8, 0))
        );
        let both = placed(&record, (Some(0x110), Some(0x2D0)), &live);
        assert_eq!(
            (both.cell, both.offset),
            (Cell::new(0x11, 46), offset(0, 0))
        );
        // Negative control: no write, the live object is untouched.
        let none = field_map_retaining_objects(&record, Some(&EffectOutcome::default()), &live)
            .expect("map builds")
            .npcs()[0];
        assert_eq!((none.cell, none.offset), (Cell::new(21, 40), offset(8, 8)));
    }

    /// `MapDataMan_RanchOwner` gives the owner `$38` (`NPCType1`, which stands):
    /// the controllers follow the live routine word, not the record's symbol.
    #[test]
    fn a_fresh_load_runs_the_rewritten_routine() {
        let Some(record) = mile() else { return };
        let plain = field_map(&record).expect("map builds");
        assert!(
            build_bespoke(&plain, &record).unwrap().get(0).is_some(),
            "NPCType7 follows"
        );
        assert!(
            build_wander(&plain, &record).unwrap().get(1).is_some(),
            "NPCType2 walks"
        );

        let outcome = EffectOutcome {
            rewrites: vec![(0, 0x38), (1, 0x50), (6, 0x3C)],
            ..EffectOutcome::default()
        };
        let map = field_map_retaining_objects(&record, Some(&outcome), &[]).expect("map builds");
        let bespoke = build_bespoke(&map, &record).unwrap();
        let wander = build_wander(&map, &record).unwrap();
        assert!(
            bespoke.get(0).is_none() && wander.get(0).is_none(),
            "NPCType1 stands"
        );
        assert!(
            bespoke.get(1).is_some() && wander.get(1).is_none(),
            "NPCType2 -> NPCType7"
        );
        assert!(wander.get(6).is_some(), "NPCType14 -> NPCType2");
    }

    /// A refresh that keeps the objects reinstalls the controllers of the
    /// objects whose routine word it rewrote, and only theirs: an unchanged
    /// walker keeps its clock and its step in progress.
    #[test]
    fn a_refresh_reconciles_only_the_rewritten_objects() {
        let Some(record) = mile() else { return };
        let before = field_map(&record).expect("map builds");
        let mut wander = build_wander(&before, &record).unwrap();
        let mut bespoke = build_bespoke(&before, &record).unwrap();
        let origin = before.npcs()[2].cell;
        for index in [1, 2] {
            wander
                .restore(
                    index,
                    WanderState {
                        timer: 7,
                        leash: leash(16, 16, 3, 9),
                        step: Some((Direction::Left, 5, origin)),
                    },
                )
                .unwrap();
        }
        let kept = wander.get(2).cloned();
        let kept_one = wander.get(1).cloned();
        assert_ne!(kept, Some(Wanderer::new(2, WanderKind::Type2)));

        let outcome = EffectOutcome {
            rewrites: vec![(0, 0x38), (1, 0x3C), (5, 0x50)],
            despawns: vec![7],
            ..EffectOutcome::default()
        };
        let after = field_map_retaining_objects(&record, Some(&outcome), before.npcs())
            .expect("map builds");
        reconcile_controllers(before.npcs(), &after, &record, &mut wander, &mut bespoke);
        assert!(bespoke.get(0).is_none(), "the owner stops following");
        assert_eq!(
            wander.get(1),
            kept_one.as_ref(),
            "the same id written back, the same walker"
        );
        assert_eq!(
            wander.get(2),
            kept.as_ref(),
            "untouched walker keeps its clock and step"
        );
        assert!(
            wander.get(5).is_none(),
            "the walker made a follower stops walking"
        );
        assert!(bespoke.get(5).is_some(), "and follows");
        assert!(wander.get(7).is_none(), "a despawned walker stops");
    }

    /// `MapDataMan_RockyHouse` (`ps4.asm:110475`) rewrites object 2 to `$330`
    /// (`FieldObj_Tinkerbell`, `ps4.asm:96627`) once `EventFlag_RockyHome` is
    /// set: `build_bespoke` installs the `ObjectCell(3)` follow controller and
    /// Tinkerbell walks after Rocky instead of standing still.
    #[test]
    fn rocky_house_installs_tinkerbell_controller_and_follows_rocky() {
        let pack = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../runtime-pack"));
        if !pack.join("manifest.json").is_file() {
            eprintln!("pack absent; skipping");
            return;
        }
        let data = GameData::load(pack).expect("pack loads");
        let record = data
            .map(psiv_data::MapId(0x065))
            .expect("RockyHouse")
            .clone();
        let outcome = EffectOutcome {
            rewrites: vec![(2, 0x330)],
            ..EffectOutcome::default()
        };
        let mut map =
            field_map_retaining_objects(&record, Some(&outcome), &[]).expect("map builds");
        let mut bespoke = build_bespoke(&map, &record).unwrap();
        let actor = bespoke
            .get(2)
            .expect("object 2 rewritten to $330 gets Tinkerbell controller");
        assert_eq!(
            actor.kind(),
            BespokeKind::Follow {
                target: FollowTarget::ObjectCell(3),
                speed: WanderSpeed::Selector0,
                leash: leash(32, 32, 16, 16),
            }
        );

        let start = map.npcs()[2].cell;
        let mut rolls = psiv_core::battle::SliceRolls::new(&[]);
        for frame in 0..=160u16 {
            let ctx = psiv_core::BespokeContext {
                party: &[],
                driver_pixels: (0, 0),
                flags: psiv_core::BespokeFlags::default(),
                frame,
            };
            for i in 0..map.npcs().len() {
                bespoke.tick_one_for_npc(i, &mut map, &mut rolls, ctx);
            }
        }
        assert_ne!(
            map.npcs()[2].cell,
            start,
            "Tinkerbell must walk after Rocky once $330 is active"
        );
    }
}
