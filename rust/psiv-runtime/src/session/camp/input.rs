//! The camp's page dispatch: one frame of menu input and the commands it fires.

use crate::item_action::ItemUseOutcome;
use crate::{CampAbilityKind, CampUseResult, Runtime};

use super::{CampPage, CampView, MenuInput, ROOT_OPTIONS, SYSTEM_OPTIONS, wrap_index};
use crate::session::cursor::{SFX_MOVING_CURSOR, SFX_SELECTION};

/// The cursor routine a page's window runs, which decides the `$F2` a step
/// and the `$F3` a pick write (`session/cursor.rs`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum PageCursor {
    /// `Win_UpdateCursorUpDown`: the root (`Win_MenuOptionsMain`,
    /// `ps4.asm:117257`, pick `:117272`), the item list and its target
    /// (`:122385`/`:122442`, `:122747`/`:122758`), the technique and skill
    /// casters, lists and targets (`:128510`/`:128521`, `:128747`/`:128801`,
    /// `:129114`/`:129125`, `:130327`/`:130338`, `:130571`/`:130582`,
    /// `:130753`/`:130764`), EQUIP's windows (`:126662`/`:126676`,
    /// `:127299`/`:127314`, `:127463`/`:127525`, `:128059`/`:128109`), STATE
    /// (`:124349`/`:124360`), SAVE (`:119550`/`:119554`), the system menu
    /// (`:119452`/`:119456`) and MACRO's windows (`:131445`-`:133159`).
    Rows,
    /// STATUS's member list (`Win_StatusCharList`, `:124476`), where the
    /// port's page reads no pick.
    RowsOnly,
    /// `Win_UpdateCursorLeftRight`: the two speed bars (`:119905`/`:119909`,
    /// `:119972`/`:119976`).
    Columns,
    /// A result line's wait, or a page whose own frame writes its sounds
    /// (ORDER, the town list, a chest's pages).
    Silent,
}

impl CampPage {
    fn cursor(self) -> PageCursor {
        match self {
            CampPage::Root
            | CampPage::ItemList
            | CampPage::ItemTarget
            | CampPage::AbilityCharacters
            | CampPage::AbilityList
            | CampPage::AbilityTarget
            | CampPage::EquipCharacters
            | CampPage::EquipStats
            | CampPage::EquipItems
            | CampPage::EquipHands
            | CampPage::State
            | CampPage::SaveSlots
            | CampPage::SystemRoot
            | CampPage::MacroList
            | CampPage::MacroEraseConfirm
            | CampPage::MacroPickMember
            | CampPage::MacroPickAction
            | CampPage::MacroPickAbility => PageCursor::Rows,
            CampPage::Status => PageCursor::RowsOnly,
            CampPage::SystemMessageSpeed | CampPage::SystemBattleSpeed => PageCursor::Columns,
            CampPage::LootMessage
            | CampPage::LootItems
            | CampPage::LootDiscardConfirm
            | CampPage::LootReturnConfirm
            | CampPage::LootBlocked
            | CampPage::ItemEmpty
            | CampPage::ItemResult
            | CampPage::AbilityResult
            | CampPage::TravelTowns
            | CampPage::TravelReady
            | CampPage::EquipResult
            | CampPage::Order
            | CampPage::OrderDone
            | CampPage::OrderAlone
            | CampPage::SaveResult
            | CampPage::MacroNotice
            | CampPage::Unsupported => PageCursor::Silent,
        }
    }
}

impl CampView {
    /// Handles one frame of camp input and the runtime commands it fires.
    ///
    /// The page's cursor sound is written first, so a command's own sound
    /// (a cast, a teleport, a chest) replaces it as a later `Sound_Index`
    /// write does.
    pub(crate) fn frame(&mut self, runtime: &mut Runtime, input: MenuInput) {
        let page = self.page;
        if let Some(sound) = self.cursor_sound(input) {
            self.sound_request = Some(sound);
        }
        self.dispatch(runtime, input);
        if input.any() || self.page != page || self.teardown.is_some() {
            self.dirty = true;
        }
    }

    /// The sound this frame's step or pick writes on the page as it stands.
    /// Cancel and Start write none: the port takes either before a step or a
    /// pick. An empty list/party page writes none (`ability_frame` and the
    /// list pages return early without moving or picking). A chest's pages and
    /// the teleport's closing windows are [`PageCursor::Silent`].
    fn cursor_sound(&self, input: MenuInput) -> Option<u8> {
        if input.cancel || input.start || self.cursor_rows_empty() {
            return None;
        }
        let (step, pick) = match self.page.cursor() {
            PageCursor::Rows => (input.up || input.down, input.accept),
            PageCursor::RowsOnly => (input.up || input.down, false),
            PageCursor::Columns => (input.left || input.right, input.accept),
            PageCursor::Silent => return None,
        };
        if step {
            Some(SFX_MOVING_CURSOR)
        } else if pick {
            Some(SFX_SELECTION)
        } else {
            None
        }
    }

    fn cursor_rows_empty(&self) -> bool {
        match self.page {
            CampPage::AbilityList => self.ability_options.is_empty(),
            CampPage::ItemList => self.snapshot.inventory.is_empty(),
            CampPage::EquipItems => self.equipment_options.is_empty(),
            CampPage::ItemTarget
            | CampPage::AbilityCharacters
            | CampPage::AbilityTarget
            | CampPage::EquipCharacters
            | CampPage::EquipStats
            | CampPage::Status => self.snapshot.party.is_empty(),
            _ => false,
        }
    }

    fn dispatch(&mut self, runtime: &mut Runtime, input: MenuInput) {
        if self.is_loot() {
            self.loot_frame(runtime, input);
            return;
        }
        if self.teardown.is_some() {
            self.teardown_frame(runtime);
            return;
        }
        if self.page == CampPage::TravelReady {
            if input.cancel || input.accept || input.start {
                self.acknowledge_travel(runtime);
            }
            return;
        }
        // Start dismisses a result line like any button; on a cursor page it
        // closes the whole menu.
        let input = if input.start && self.is_result_page() {
            MenuInput {
                accept: true,
                ..input
            }
        } else {
            input
        };
        if input.start && !self.is_result_page() {
            self.close();
            return;
        }
        if input.cancel {
            if self.go_back() {
                self.close();
            }
            return;
        }
        let MenuInput {
            up,
            down,
            left,
            right,
            accept,
            ..
        } = input;
        match self.page {
            CampPage::AbilityCharacters
            | CampPage::AbilityList
            | CampPage::AbilityTarget
            | CampPage::AbilityResult => {
                self.ability_frame(runtime, up, down, accept);
            }
            CampPage::TravelTowns => self.travel_towns_frame(runtime, input),
            CampPage::Root => {
                if up {
                    self.root_selection =
                        wrap_index(self.root_selection, ROOT_OPTIONS.len(), false);
                } else if down {
                    self.root_selection = wrap_index(self.root_selection, ROOT_OPTIONS.len(), true);
                } else if accept {
                    self.confirm_root(runtime);
                }
            }
            CampPage::ItemEmpty => {
                if accept {
                    self.page = CampPage::Root;
                }
            }
            CampPage::ItemList => {
                if self.snapshot.inventory.is_empty() {
                    self.page = CampPage::ItemEmpty;
                } else if up {
                    self.item_selection =
                        wrap_index(self.item_selection, self.snapshot.inventory.len(), false);
                } else if down {
                    self.item_selection =
                        wrap_index(self.item_selection, self.snapshot.inventory.len(), true);
                } else if accept {
                    self.confirm_item(runtime);
                }
            }
            CampPage::ItemTarget => {
                if self.snapshot.party.is_empty() {
                    self.page = CampPage::ItemResult;
                    self.message = "NO PARTY MEMBER".to_owned();
                } else if up {
                    self.target_selection =
                        wrap_index(self.target_selection, self.snapshot.party.len(), false);
                } else if down {
                    self.target_selection =
                        wrap_index(self.target_selection, self.snapshot.party.len(), true);
                } else if accept {
                    self.use_selected_item(runtime);
                }
            }
            CampPage::ItemResult => {
                if accept {
                    self.page = if self.snapshot.inventory.is_empty() {
                        CampPage::Root
                    } else {
                        CampPage::ItemList
                    };
                }
            }
            CampPage::EquipCharacters
            | CampPage::EquipStats
            | CampPage::EquipItems
            | CampPage::EquipResult
            | CampPage::EquipHands => self.equipment_frame(runtime, up, down, accept),
            CampPage::State => {
                if up {
                    self.state_selection = wrap_index(self.state_selection, 3, false);
                } else if down {
                    self.state_selection = wrap_index(self.state_selection, 3, true);
                } else if accept {
                    if self.state_selection == 0 {
                        self.status_selection = 0;
                        self.status_from_state = true;
                        self.page = CampPage::Status;
                    } else if self.state_selection == 1 {
                        self.begin_order();
                    } else {
                        self.save_selection = 0;
                        self.save_from_system = false;
                        self.page = CampPage::SaveSlots;
                    }
                }
            }
            CampPage::SystemRoot => {
                if up {
                    self.system_selection =
                        wrap_index(self.system_selection, SYSTEM_OPTIONS.len(), false);
                } else if down {
                    self.system_selection =
                        wrap_index(self.system_selection, SYSTEM_OPTIONS.len(), true);
                } else if accept {
                    match self.system_selection {
                        0 => {
                            self.save_selection = 0;
                            self.save_from_system = true;
                            self.page = CampPage::SaveSlots;
                        }
                        1 => {
                            self.message_speed = runtime.game().message_speed().min(4);
                            self.page = CampPage::SystemMessageSpeed;
                        }
                        _ => {
                            self.battle_speed = runtime.game().battle_speed().min(4);
                            self.page = CampPage::SystemBattleSpeed;
                        }
                    }
                }
            }
            CampPage::SystemMessageSpeed => {
                let speed = runtime.game().message_speed().min(4);
                if left {
                    let next = speed.saturating_sub(1);
                    runtime.game.set_message_speed(next);
                    self.message_speed = next;
                } else if right {
                    let next = (speed + 1).min(4);
                    runtime.game.set_message_speed(next);
                    self.message_speed = next;
                } else if accept {
                    self.close();
                }
            }
            CampPage::SystemBattleSpeed => {
                let speed = runtime.game().battle_speed().min(4);
                if left {
                    let next = speed.saturating_sub(1);
                    runtime.game.set_battle_speed(next);
                    self.battle_speed = next;
                } else if right {
                    let next = (speed + 1).min(4);
                    runtime.game.set_battle_speed(next);
                    self.battle_speed = next;
                } else if accept {
                    self.close();
                }
            }
            CampPage::Order | CampPage::OrderDone | CampPage::OrderAlone => {
                self.order_frame(runtime, up, down, accept);
            }
            CampPage::Status => {
                if self.snapshot.party.is_empty() {
                    self.page = CampPage::State;
                } else if up {
                    self.status_selection =
                        wrap_index(self.status_selection, self.snapshot.party.len(), false);
                } else if down {
                    self.status_selection =
                        wrap_index(self.status_selection, self.snapshot.party.len(), true);
                }
            }
            CampPage::MacroNotice
            | CampPage::MacroList
            | CampPage::MacroEraseConfirm
            | CampPage::MacroPickMember
            | CampPage::MacroPickAction
            | CampPage::MacroPickAbility => {
                self.macro_frame(runtime, up, down, accept);
            }
            CampPage::Unsupported => {
                if accept {
                    self.page = CampPage::Root;
                }
            }
            CampPage::SaveSlots => {
                if up {
                    self.save_selection = wrap_index(self.save_selection, 3, false);
                } else if down {
                    self.save_selection = wrap_index(self.save_selection, 3, true);
                } else if accept {
                    // The write is the session's: it owns the save directory.
                    // The result line arrives with `finish_save`.
                    self.save_slot_request = Some(self.save_selection);
                    self.message.clear();
                    self.page = CampPage::SaveResult;
                }
            }
            CampPage::SaveResult => {
                if accept {
                    self.page = if self.save_from_system {
                        CampPage::SystemRoot
                    } else {
                        CampPage::State
                    };
                }
            }
            CampPage::TravelReady
            | CampPage::LootMessage
            | CampPage::LootItems
            | CampPage::LootDiscardConfirm
            | CampPage::LootReturnConfirm
            | CampPage::LootBlocked => {}
        }
    }

    /// A page that only shows a result line, which any button dismisses.
    fn is_result_page(&self) -> bool {
        matches!(
            self.page,
            CampPage::ItemEmpty
                | CampPage::ItemResult
                | CampPage::AbilityResult
                | CampPage::EquipResult
                | CampPage::SaveResult
                | CampPage::OrderDone
                | CampPage::OrderAlone
                | CampPage::Unsupported
        )
    }

    /// Backs one page out; `true` when the camp closes.
    fn go_back(&mut self) -> bool {
        match self.page {
            CampPage::Order => {
                if !self.order_draft.undo() {
                    self.page = CampPage::State;
                }
                false
            }
            CampPage::OrderDone => {
                self.page = CampPage::Root;
                self.state_selection = 0;
                false
            }
            CampPage::OrderAlone => {
                self.page = CampPage::State;
                false
            }
            CampPage::AbilityCharacters => {
                self.page = CampPage::Root;
                false
            }
            CampPage::AbilityList => {
                self.page = CampPage::AbilityCharacters;
                false
            }
            CampPage::AbilityTarget | CampPage::AbilityResult => {
                self.page = CampPage::AbilityList;
                false
            }
            CampPage::TravelTowns => {
                self.page = if self.travel_item_slot.is_some() {
                    CampPage::ItemList
                } else {
                    CampPage::AbilityList
                };
                false
            }
            CampPage::TravelReady
            | CampPage::LootMessage
            | CampPage::LootItems
            | CampPage::LootDiscardConfirm
            | CampPage::LootReturnConfirm
            | CampPage::LootBlocked => false,
            CampPage::Root => true,
            CampPage::ItemEmpty
            | CampPage::ItemList
            | CampPage::ItemResult
            | CampPage::Unsupported => {
                self.page = CampPage::Root;
                false
            }
            CampPage::ItemTarget => {
                self.page = CampPage::ItemList;
                false
            }
            CampPage::EquipCharacters => {
                self.page = CampPage::Root;
                false
            }
            CampPage::EquipStats => {
                self.page = CampPage::EquipCharacters;
                false
            }
            CampPage::EquipItems => {
                self.page = CampPage::EquipStats;
                false
            }
            CampPage::EquipHands => {
                self.page = CampPage::EquipItems;
                false
            }
            CampPage::EquipResult => {
                self.page = CampPage::EquipStats;
                false
            }
            CampPage::State => {
                self.page = CampPage::Root;
                false
            }
            CampPage::Status => {
                self.page = if self.status_from_state {
                    CampPage::State
                } else {
                    CampPage::Root
                };
                false
            }
            CampPage::MacroNotice
            | CampPage::MacroList
            | CampPage::MacroEraseConfirm
            | CampPage::MacroPickMember
            | CampPage::MacroPickAction
            | CampPage::MacroPickAbility => self.macro_go_back(),
            CampPage::SaveSlots | CampPage::SaveResult => {
                self.page = if self.save_from_system {
                    CampPage::SystemRoot
                } else {
                    CampPage::State
                };
                false
            }
            CampPage::SystemRoot => true,
            CampPage::SystemMessageSpeed | CampPage::SystemBattleSpeed => {
                self.page = CampPage::SystemRoot;
                false
            }
        }
    }

    fn confirm_root(&mut self, runtime: &Runtime) {
        match self.root_selection {
            1 | 2 => {
                self.ability_kind = if self.root_selection == 1 {
                    CampAbilityKind::Technique
                } else {
                    CampAbilityKind::Skill
                };
                self.ability_character_selection = 0;
                self.ability_selection = 0;
                self.page = CampPage::AbilityCharacters;
            }
            0 => {
                self.page = if self.snapshot.inventory.is_empty() {
                    CampPage::ItemEmpty
                } else {
                    CampPage::ItemList
                };
            }
            3 => {
                self.equipment_character_selection = 0;
                self.equipment_slot_selection = 0;
                self.equipment_item_selection = 0;
                self.equipment_options = self.selected_equipment(runtime);
                self.page = CampPage::EquipCharacters;
            }
            4 => self.page = CampPage::State,
            5 => {
                self.talk_requested = true;
                self.close();
            }
            6 => self.begin_macro_menu(runtime),
            // A cursor past the seven rows (the shell owns the field) names
            // no option.
            _ => {
                self.page = CampPage::Unsupported;
                self.message = "NOT READY".to_owned();
            }
        }
    }

    fn confirm_item(&mut self, runtime: &mut Runtime) {
        let Some(item) = self.snapshot.inventory.get(self.item_selection) else {
            self.page = CampPage::ItemEmpty;
            return;
        };
        if matches!(item.id, crate::TELEPIPE | crate::ESCAPIPE) {
            self.begin_selected_item_travel(runtime);
            return;
        }
        if item.usable {
            // One member, or an item for the whole ally side (ranges 5, 7
            // and 9): no one to pick.
            if self.snapshot.party.len() == 1
                || psiv_core::battle::is_ally_group_target(item.targeting)
            {
                self.target_selection = 0;
                self.use_selected_item(runtime);
            } else {
                self.target_selection = 0;
                self.page = CampPage::ItemTarget;
            }
            return;
        }
        // Every other item takes the cartridge's action table
        // (`ItemActionPtrs`, `ps4.asm:123337-123397`): three of its entries
        // destroy the menu and run an event, the rest answer with the item's
        // own refusal line, and an item the table does not name is "consumed"
        // by the caller's test and closes the menu with nothing shown
        // (`loc_5B7E4`, `ps4.asm:122596-122600`).
        match runtime.field_item_use(item.id) {
            ItemUseOutcome::Scene { event } => {
                self.scene_event = Some(event);
                self.close();
            }
            ItemUseOutcome::MapScreen => {
                // `ItemAction_Map` accepted (`Routine_Exit_Flags` bit 2): close
                // the camp menu and hand control to `FieldRoutine_WorldMap` (#122).
                self.world_map_requested = true;
                self.close();
            }
            ItemUseOutcome::Refused { message } => {
                self.message = message;
                self.page = CampPage::ItemResult;
            }
            ItemUseOutcome::MenuClosed => self.close(),
        }
        self.dirty = true;
    }

    fn use_selected_item(&mut self, runtime: &mut Runtime) {
        let Some(item) = self.snapshot.inventory.get(self.item_selection) else {
            self.page = CampPage::ItemEmpty;
            return;
        };
        let Some(character) = self.snapshot.party.get(self.target_selection) else {
            self.page = CampPage::ItemResult;
            self.message = "NO PARTY MEMBER".to_owned();
            return;
        };
        let result = runtime.use_camp_item(item.slot, character.party_slot);
        self.message = use_result_message(result);
        self.page = CampPage::ItemResult;
        self.dirty = true;
    }
}

fn use_result_message(result: CampUseResult) -> String {
    match result {
        CampUseResult::Used {
            item_name,
            character_name,
            amount,
        } if amount > 0 => format!("{item_name}: {character_name} {amount} HP"),
        CampUseResult::Used {
            item_name,
            character_name,
            ..
        } => format!("USED {item_name} {character_name}"),
        CampUseResult::NoEffect { reason, .. } | CampUseResult::Unavailable { reason } => reason,
    }
}
