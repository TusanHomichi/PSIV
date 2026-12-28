//! FieldRoutine_PlaceName and the field HINAS/RYUKA menu handoff.

use psiv_core::{Cell, CharId, Direction, Flag, MapId, WarpTrigger};
use psiv_data::TownDestination;

use crate::geometry::direction_from_facing_byte;
use crate::{BridgeError, CampAbilityKind, Runtime, RuntimeEvent};

/// Retail technique IDs, distinct from SHIFT/SANER at 30/31.
pub const RYUKA: u8 = 39;
/// Retail HINAS technique ID.
pub const HINAS: u8 = 40;
/// Retail field item that selects a visited town.
pub const TELEPIPE: u8 = 132;
/// Retail field item that leaves the current dungeon.
pub const ESCAPIPE: u8 = 133;

/// `Pal_FadeIn`'s rows, the floor of any field load.
const TELEPORT_FADE_IN_FRAMES: u16 = 16;
/// `PalFadeOut_ClrSpriteTbl`'s frames in `MenuExit_Teleport`
/// (`ps4.asm:117166-117169`): one unchanged, then thirteen stepped to black.
/// On tape 36 the menu exits on 8390, black on 8403, the load from 8404.
pub(crate) const TELEPORT_FADE_OUT_FRAMES: u16 = 14;

/// A teleport between the menu's exit and field control: the fade-out over
/// the field being left, then the destination's load. The field does not run.
#[derive(Debug, Clone, Copy)]
pub(crate) struct TeleportTail {
    elapsed: u16,
    /// Fade-out and load together, once the load has run.
    total: Option<u16>,
}

/// The refusal when the place forbids a teleport; the camp shows the
/// cartridge's line for it.
pub(crate) const CANNOT_TELEPORT_HERE: &str = "CANNOT TELEPORT HERE";
/// The refusal when the caster lacks the technique's TP.
pub(crate) const NOT_ENOUGH_TP: &str = "NOT ENOUGH TP";

/// Typed refusal returned by the camp travel gates before payment or state
/// mutation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TravelRefusal {
    CannotTeleportHere,
    NotEnoughTp,
    Unavailable,
    AbilityNotLearned,
    Caster(&'static str),
    NoPartyMember,
    DestinationNotPacked,
    DestinationOutsideMap,
    TownNotAvailable,
    ItemSlotEmpty,
    NotATravelItem,
    NotATelepipe,
    ItemDataUnavailable,
}

impl TravelRefusal {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::CannotTeleportHere => CANNOT_TELEPORT_HERE,
            Self::NotEnoughTp => NOT_ENOUGH_TP,
            Self::Unavailable => "TRAVEL UNAVAILABLE",
            Self::AbilityNotLearned => "ABILITY NOT LEARNED",
            Self::Caster(reason) => reason,
            Self::NoPartyMember => "NO PARTY MEMBER",
            Self::DestinationNotPacked => "DESTINATION NOT PACKED",
            Self::DestinationOutsideMap => "DESTINATION OUTSIDE MAP",
            Self::TownNotAvailable => "TOWN NOT AVAILABLE",
            Self::ItemSlotEmpty => "ITEM SLOT EMPTY",
            Self::NotATravelItem => "NOT A TRAVEL ITEM",
            Self::NotATelepipe => "NOT A TELEPIPE",
            Self::ItemDataUnavailable => "ITEM DATA UNAVAILABLE",
        }
    }
}

/// The standing cell a load's start words name: `Map_Start_X`/`_Y` are
/// eight-pixel units, and the party stands one row below the start's cell, as
/// on every load that places the party (a RYUKA town, a HINAS exit, a scene's
/// `LoadMap`, the flight's landing, `GameMode_LoadFieldMap`'s redirects). The
/// one conversion the runtime and the campaign validator share.
#[must_use]
pub const fn start_cell(x: u16, y: u16) -> Cell {
    Cell::new(x / 2, y / 2 + 1)
}

#[derive(Clone, Copy)]
enum TravelPayment {
    Technique(CharId, u16),
    Item(usize),
}

/// The next field-teleport window. Browsing never spends TP or an item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CampTravelMenu {
    /// Town destinations in original table order, filtered by visited bits.
    Towns(Vec<TownDestination>),
    /// Payment is complete. Any ordinary acknowledgement starts the teleport.
    Ready {
        /// Technique or item display name.
        name: String,
    },
}

#[derive(Debug, Clone, Copy)]
enum TravelRefund {
    Technique(CharId, u16),
    Item([u8; psiv_core::INVENTORY_SLOTS]),
}

#[derive(Debug, Clone, Copy)]
pub(super) struct PendingTravel {
    map: u16,
    previous_map: u16,
    cell: Cell,
    facing: Direction,
    refund: Option<TravelRefund>,
}

impl Runtime {
    /// The live dungeon exit index. Negative map bytes preserve this value.
    #[must_use]
    pub fn dungeon_exit_index(&self) -> u8 {
        self.dungeon_exit_index
    }

    /// World_Index is a BYTE at $F400, the high byte of the saved word.
    #[must_use]
    pub fn world_index(&self) -> u8 {
        (self.saved_world_index >> 8) as u8
    }

    /// Writes `World_Index`, the high byte of the saved word: the destination
    /// menu's `move.b (a0,d0.w), (World_Index).w` (`ps4.asm:133677`, and
    /// `:155599` in `Cutscene_SpaceshipSabotage`'s copy of the menu, both
    /// through [`Runtime::answer_destination`]) and the scenes' own
    /// `move.b #n, (World_Index).w` (`ps4.asm:155847`, `:156396`, `:156940`,
    /// `:157065`, `:157791`). The new game's `World_Index = 0`
    /// (`ps4.asm:88670`) is the pack's start field. These are every write the
    /// cartridge makes: `tests/world_index_writes.rs` holds this list to
    /// the disassembly. The RYUKA and TELEPIPE town lists read it back
    /// (`Runtime::town_destinations`, `ps4.asm:128945-128975`).
    pub(crate) fn set_world_index(&mut self, world: u8) {
        self.saved_world_index = (u16::from(world) << 8) | (self.saved_world_index & 0xFF);
    }

    /// The destination menu's answer reaching the scene it blocked: a chosen
    /// world is retained until `CommitDestination` after the fade and chunk
    /// reload (`ps4.asm:133677`); a Cancel writes nothing (`ps4.asm:133692`).
    pub(crate) fn answer_destination(&mut self, world: Option<u8>) {
        self.scene_scope.destination_world = world;
        self.scene_input = match world {
            Some(_) => psiv_core::SceneInput::DestinationChosen,
            None => psiv_core::SceneInput::DestinationCancelled,
        };
    }

    /// `loc_64144`'s last upload, frozen when the menu exits its input loop.
    pub(crate) fn destination_palette(&mut self, state: psiv_data::ShipPalette) {
        let Some(words) = self
            .data
            .ship_menu()
            .and_then(|menu| menu.palette_words(state))
        else {
            return;
        };
        let (cram, _) = self.effects.cram_and_cycle_index();
        for (slot, word) in words.into_iter().enumerate() {
            cram.write(slot, word);
        }
    }

    /// The Hunter's Guild board's answer to the scene.
    pub(crate) fn answer_job_board(&mut self, input: psiv_core::SceneInput) {
        self.scene_input = input;
    }

    /// `Main_Frame_Count`, the word the cartridge's blinks read.
    pub(crate) fn main_frame_count(&self) -> u16 {
        self.frames
    }

    /// Current Field_Map_Index_2, updated by warps and explicit scene loads.
    #[must_use]
    pub fn previous_map_id(&self) -> u16 {
        self.saved_map_index_2
    }

    pub(super) fn apply_travel_entry(&mut self) {
        let Some(record) = self.data.map(psiv_data::MapId(self.map.id().0)) else {
            return;
        };
        if let Some(index) = record.flags.dungeon_teleport_index {
            self.dungeon_exit_index = index;
        }
        let Some(entry) = self.data.travel().and_then(|travel| {
            travel.entries.iter().find(|entry| {
                entry.map == self.map.id().0 && entry.previous_map == self.saved_map_index_2
            })
        }) else {
            return;
        };
        self.dungeon_exit_index = 0;
        match entry.selector {
            0..=0x7F => {
                let _ = self.game.set(Flag::town(u16::from(entry.selector)));
            }
            0xFE => {}
            selector => {
                self.dungeon_exit_index = selector & 0x7F;
                if self.dungeon_exit_index == 7 && self.state().cell().x == 0x520 / 16 {
                    self.dungeon_exit_index = 8;
                }
            }
        }
    }

    /// Visited RYUKA destinations. Eligibility requires both retail map bytes
    /// to allow town travel and a planetary world (0..2).
    #[must_use]
    pub fn town_destinations(&self) -> Vec<TownDestination> {
        let Some(record) = self.data.map(psiv_data::MapId(self.map.id().0)) else {
            return Vec::new();
        };
        if self.dungeon_exit_index != 0
            || !record.flags.allows_town_teleport()
            || self.world_index() >= 3
        {
            return Vec::new();
        }
        self.data.travel().map_or_else(Vec::new, |travel| {
            travel
                .towns
                .iter()
                .filter(|town| {
                    town.world == self.world_index() && self.game.is_set(Flag::town(town.town_flag))
                })
                .cloned()
                .collect()
        })
    }

    fn travel_available(&self) -> Result<(), TravelRefusal> {
        if self.pending_travel.is_some()
            || self.game_over
            || self.scene_active()
            || self.battle.is_some()
            || self.loot.is_some()
        {
            return Err(TravelRefusal::Unavailable);
        }
        Ok(())
    }

    fn travel_caster(&self, slot: usize, id: u8) -> Result<(CharId, u16, String), TravelRefusal> {
        self.travel_available()?;
        let ability = self
            .camp_abilities(slot, CampAbilityKind::Technique)
            .into_iter()
            .find(|ability| ability.id == id && matches!(id, RYUKA | HINAS))
            .ok_or(TravelRefusal::AbilityNotLearned)?;
        if let Some(reason) = self.camp_caster_refusal(slot) {
            return Err(TravelRefusal::Caster(reason));
        }
        let who = self
            .game
            .party_slot(slot)
            .ok_or(TravelRefusal::NoPartyMember)?;
        let stats = self
            .game
            .roster()
            .get(who)
            .ok_or(TravelRefusal::NoPartyMember)?;
        if stats.curr_tp < u16::from(ability.cost) {
            return Err(TravelRefusal::NotEnoughTp);
        }
        Ok((who, u16::from(ability.cost), ability.name))
    }

    fn prepare_travel(
        &mut self,
        payment: TravelPayment,
        name: String,
        mut destination: PendingTravel,
    ) -> Result<CampTravelMenu, TravelRefusal> {
        let record = self
            .data
            .map(psiv_data::MapId(destination.map))
            .ok_or(TravelRefusal::DestinationNotPacked)?;
        if u32::from(destination.cell.x) >= record.collision.grid.width()
            || u32::from(destination.cell.y) >= record.collision.grid.height()
        {
            return Err(TravelRefusal::DestinationOutsideMap);
        }
        destination.refund = Some(match payment {
            TravelPayment::Technique(who, cost) => {
                let caster = self
                    .game
                    .roster_mut()
                    .get_mut(who)
                    .ok_or(TravelRefusal::NoPartyMember)?;
                caster.curr_tp = caster.curr_tp.saturating_sub(cost);
                TravelRefund::Technique(who, cost)
            }
            TravelPayment::Item(slot) => {
                let before = *self.game.inventory().slots();
                self.game
                    .inventory_mut()
                    .remove_in_field(slot)
                    .ok_or(TravelRefusal::ItemSlotEmpty)?;
                TravelRefund::Item(before)
            }
        });
        self.pending_travel = Some(destination);
        Ok(CampTravelMenu::Ready { name })
    }

    /// Select a learned travel technique. HINAS pays when its message opens;
    /// RYUKA first opens its free-to-cancel destination list.
    pub(crate) fn begin_camp_travel(
        &mut self,
        slot: usize,
        id: u8,
    ) -> Result<CampTravelMenu, TravelRefusal> {
        let (who, cost, name) = self.travel_caster(slot, id)?;
        if id == RYUKA {
            let towns = self.town_destinations();
            return if towns.is_empty() {
                Err(TravelRefusal::CannotTeleportHere)
            } else {
                Ok(CampTravelMenu::Towns(towns))
            };
        }
        let destination = self.dungeon_destination()?;
        self.prepare_travel(TravelPayment::Technique(who, cost), name, destination)
    }

    fn dungeon_destination(&self) -> Result<PendingTravel, TravelRefusal> {
        let exit = self
            .data
            .travel()
            .and_then(|travel| {
                travel
                    .dungeons
                    .iter()
                    .find(|exit| exit.index != 0 && exit.index == self.dungeon_exit_index)
            })
            .ok_or(TravelRefusal::CannotTeleportHere)?;
        let facing =
            direction_from_facing_byte(u16::from(exit.facing)).expect("validated travel facing");
        Ok(PendingTravel {
            map: exit.map,
            previous_map: self.map.id().0,
            cell: start_cell(exit.x, exit.y),
            facing,
            refund: None,
        })
    }

    /// Confirm one RYUKA table index, rechecking membership and caster state
    /// before spending TP. Passing an unvisited town cannot teleport there.
    pub(crate) fn select_camp_town(
        &mut self,
        slot: usize,
        index: u8,
    ) -> Result<CampTravelMenu, TravelRefusal> {
        let (who, cost, name) = self.travel_caster(slot, RYUKA)?;
        let destination = self.town_destination(index)?;
        self.prepare_travel(TravelPayment::Technique(who, cost), name, destination)
    }

    fn town_destination(&self, index: u8) -> Result<PendingTravel, TravelRefusal> {
        let town = self
            .town_destinations()
            .into_iter()
            .find(|town| town.index == index)
            .ok_or(TravelRefusal::TownNotAvailable)?;
        Ok(PendingTravel {
            map: u16::from(town.world),
            previous_map: town.previous_map,
            cell: start_cell(town.x, town.y),
            facing: Direction::Down,
            refund: None,
        })
    }

    fn travel_item(&self, slot: usize) -> Result<(u8, String), TravelRefusal> {
        self.travel_available()?;
        let id = self
            .game
            .inventory()
            .get(slot)
            .ok_or(TravelRefusal::ItemSlotEmpty)?;
        if !matches!(id, TELEPIPE | ESCAPIPE) {
            return Err(TravelRefusal::NotATravelItem);
        }
        if self.battles.is_none() {
            return Err(TravelRefusal::ItemDataUnavailable);
        }
        Ok((id, self.item_name(id)))
    }

    /// Field ITEM USE bypasses character selection for both pipes. ESCAPIPE
    /// removes the selected slot when the valid exit message opens. TELEPIPE
    /// only browses here; cancelling the town window keeps the entire inventory.
    pub(crate) fn begin_camp_item_travel(
        &mut self,
        slot: usize,
    ) -> Result<CampTravelMenu, TravelRefusal> {
        let (id, name) = self.travel_item(slot)?;
        if id == TELEPIPE {
            let towns = self.town_destinations();
            return if towns.is_empty() {
                Err(TravelRefusal::CannotTeleportHere)
            } else {
                Ok(CampTravelMenu::Towns(towns))
            };
        }
        let destination = self.dungeon_destination()?;
        self.prepare_travel(TravelPayment::Item(slot), name, destination)
    }

    /// Confirm a TELEPIPE destination. Recheck the exact selected inventory
    /// slot and town before removing that item and shifting the first hole.
    /// This is GetInventoryOffset, not the chest swap's first matching ID.
    pub(crate) fn select_camp_item_town(
        &mut self,
        slot: usize,
        index: u8,
    ) -> Result<CampTravelMenu, TravelRefusal> {
        let (id, name) = self.travel_item(slot)?;
        if id != TELEPIPE {
            return Err(TravelRefusal::NotATelepipe);
        }
        let destination = self.town_destination(index)?;
        self.prepare_travel(TravelPayment::Item(slot), name, destination)
    }

    /// `MenuExit_Teleport`: the windows are gone and the field starts to
    /// fade (`ps4.asm:117166-117169`). The field stays where it is until the
    /// fade is black; [`Runtime::tick_teleport`] then loads the destination
    /// and waits out its rows. Nothing happens without a paid teleport.
    pub(crate) fn begin_camp_teleport(&mut self) -> Result<Vec<RuntimeEvent>, BridgeError> {
        if self.pending_travel.is_none() {
            return Ok(Vec::new());
        }
        self.teleport_tail = Some(TeleportTail {
            elapsed: 0,
            total: None,
        });
        self.set_field_suspended(true);
        Ok(vec![RuntimeEvent::TeleportFadeOut])
    }

    /// Whether a teleport owns the frames: its fade-out or its load.
    #[must_use]
    pub fn teleporting(&self) -> bool {
        self.teleport_tail.is_some()
    }

    /// One frame of the teleport. The destination loads on the frame after
    /// the fade reaches black (the first of `GameMode_LoadFieldMap`'s rows),
    /// and control returns on the frame its rows run out, as a cutscene's
    /// return does (`scene_return.rs`).
    pub(crate) fn tick_teleport(&mut self) -> Vec<RuntimeEvent> {
        let Some(tail) = self.teleport_tail.as_mut() else {
            return Vec::new();
        };
        tail.elapsed += 1;
        let elapsed = tail.elapsed;
        let mut events = Vec::new();
        if elapsed == TELEPORT_FADE_OUT_FRAMES {
            match self.complete_camp_travel() {
                Ok(loaded) => events = loaded,
                Err(BridgeError::MapEntryCancelled(_)) => {
                    self.teleport_tail = None;
                    self.set_field_suspended(false);
                    let saved = *self.effects.cram.saved();
                    self.effects.cram.write_slice(0, &saved);
                    self.effects.cram.enable_display();
                    return Vec::new();
                }
                Err(error) => {
                    self.teleport_tail = None;
                    self.set_field_suspended(false);
                    return vec![RuntimeEvent::MapRefreshFailed {
                        error: error.to_string(),
                    }];
                }
            }
            let rows = events
                .iter()
                .find_map(|event| match event {
                    RuntimeEvent::Teleported { reload_frames } => Some(*reload_frames),
                    _ => None,
                })
                .unwrap_or(TELEPORT_FADE_IN_FRAMES);
            if let Some(tail) = self.teleport_tail.as_mut() {
                tail.total = Some(TELEPORT_FADE_OUT_FRAMES + rows);
            }
        }
        if self
            .teleport_tail
            .is_some_and(|tail| tail.total.is_some_and(|total| elapsed >= total))
        {
            self.teleport_tail = None;
            self.set_field_suspended(false);
        }
        events
    }

    /// The teleport's load: the paid destination, consumed once. Its events
    /// are the ordinary map change for art and music, then the load's rows.
    /// If `field.map_enter` cancels the destination, TP or the consumed item is
    /// refunded atomically before returning [`BridgeError::MapEntryCancelled`].
    pub(crate) fn complete_camp_travel(&mut self) -> Result<Vec<RuntimeEvent>, BridgeError> {
        let Some(destination) = self.pending_travel.take() else {
            return Ok(Vec::new());
        };
        let loaded = match self.change_map_from(
            MapId(destination.map),
            destination.cell,
            destination.facing,
            destination.previous_map,
        ) {
            Ok(loaded) => loaded,
            Err(err @ BridgeError::MapEntryCancelled(_)) => {
                if let Some(refund) = destination.refund {
                    match refund {
                        TravelRefund::Technique(who, cost) => {
                            if let Some(caster) = self.game.roster_mut().get_mut(who) {
                                caster.curr_tp =
                                    caster.curr_tp.saturating_add(cost).min(caster.max_tp);
                            }
                        }
                        TravelRefund::Item(slots) => {
                            *self.game.inventory_mut() = psiv_core::Inventory::from_slots(slots);
                        }
                    }
                }
                return Err(err);
            }
            Err(err) => return Err(err),
        };
        // The load's music branch costs a frame when it writes a new word.
        let music_written = loaded.music_change().is_some();
        let reload_frames = psiv_core::field_reload_rows(loaded.id().0, music_written)
            .unwrap_or(TELEPORT_FADE_IN_FRAMES);
        Ok(vec![
            loaded.event(WarpTrigger::MapChange),
            RuntimeEvent::Teleported { reload_frames },
        ])
    }
}

#[cfg(test)]
mod start_cell_tests {
    use super::start_cell;
    use psiv_core::Cell;

    /// Aiedo's RYUKA start `(76,116)` stands at (38,59); the Gumbious
    /// redirect's `($3C,$44)` at (30,35), the cell the route expects in B2.
    #[test]
    fn start_words_halve_and_stand_one_row_down() {
        assert_eq!(start_cell(76, 116), Cell::new(38, 59));
        assert_eq!(start_cell(0x3C, 0x44), Cell::new(30, 35));
        assert_eq!(start_cell(1, 1), Cell::new(0, 1));
    }
}

#[cfg(test)]
mod payment_tests {
    use super::*;
    use psiv_core::StepFrames;

    #[test]
    fn a_technique_payment_for_a_missing_caster_is_refused() {
        let Some(data) = crate::test_pack::try_game_data("manifest.json") else {
            return;
        };
        let at = Cell::new(48, 19);
        let mut runtime = Runtime::new(data, 0x13, at, Direction::Down, StepFrames::default())
            .expect("field runtime");
        let destination = PendingTravel {
            map: 0x13,
            previous_map: 0x13,
            cell: at,
            facing: Direction::Down,
            refund: None,
        };
        let payment = TravelPayment::Technique(CharId(0x30), 4);
        let result = runtime.prepare_travel(payment, "RYUKA".to_owned(), destination);
        assert!(result.is_err(), "no record to pay from");
        assert!(runtime.pending_travel.is_none());
    }
}

#[cfg(test)]
impl Runtime {
    pub(crate) fn test_prepare_travel_technique(
        &mut self,
        who: CharId,
        cost: u16,
        target_map: u16,
    ) -> Result<CampTravelMenu, TravelRefusal> {
        let dest = PendingTravel {
            map: target_map,
            previous_map: self.map.id().0,
            cell: Cell::new(1, 1),
            facing: Direction::Down,
            refund: None,
        };
        self.prepare_travel(
            TravelPayment::Technique(who, cost),
            "RYUKA".to_owned(),
            dest,
        )
    }

    pub(crate) fn test_prepare_travel_item(
        &mut self,
        slot: usize,
        target_map: u16,
    ) -> Result<CampTravelMenu, TravelRefusal> {
        let dest = PendingTravel {
            map: target_map,
            previous_map: self.map.id().0,
            cell: Cell::new(1, 1),
            facing: Direction::Down,
            refund: None,
        };
        self.prepare_travel(TravelPayment::Item(slot), "TELEPIPE".to_owned(), dest)
    }
}
