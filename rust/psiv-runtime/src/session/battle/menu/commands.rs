//! The per-character command window: rows, pages, targets and reservations.
//!
//! Split out of `menu.rs` with the S3 node so each file stays reviewable.

use std::sync::Arc;

use psiv_core::battle::{
    BattleData, BattleItem, Command, FighterId, ItemSource, Roster, RoundOrders, Side, Skill,
    Stats, Technique, is_battle_usable, item_targets, skill_targets, technique_targets,
};

use crate::Runtime;
use crate::pad::{Button, Pad};
use crate::session::cursor::wrap_index;

use super::super::view::{
    CommandMenuView, GrowingWindow, ListEntry, ListView, MenuPage, MenuRow, PartyStatus,
    SkillEntry, StripView, TargetKind, TechniqueEntry,
};
use super::window_phase::{Phase, Step};
use super::{accept_pressed, list_step};

/// Rows per list-window page: four entries at `$100`-byte spacing
/// (`Battle_OpenTechs`'s `loc_18F2`, `ps4.asm:2499-2511`).
const PAGE_ROWS: usize = 4;

/// Where each member's strip and list cursors stand, which the cartridge keeps
/// per party slot (`Battle_Total_Comd_Input`) and reopens at.
///
/// `Battle_CharCommand` reads and writes `Battle_Char_Comd_Index`
/// (`$FFFF41A2`, `ps4.asm:2195-2203`), and `Battle_TechWindow` and
/// `Battle_SkillWindow` hand `Battle_UpdateRedCursor2` the member's
/// `Battle_Tech_Index` and `Battle_Skill_Index` words (`$FFFF41AE`,
/// `$FFFF41BA`, `ps4.asm:2598-2601`, `2938-2941`): nothing clears them during
/// a battle, so a member's next strip and lists open where they left them.
/// `Battle_Item_Index` (`$FFFF41C4`) is per member too, but `loc_5BAE` clears
/// its five words at each round's end (`ps4.asm:8422-8425`,
/// [`CursorMemory::end_round`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CursorMemory {
    strip: [usize; 5],
    techniques: [usize; 5],
    skills: [usize; 5],
    items: [usize; 5],
}

impl CursorMemory {
    /// `loc_5BAE`: the round is over, and the item cursors start again.
    pub fn end_round(&mut self) {
        self.items = [0; 5];
    }

    /// Where party slot `slot`'s (0-4) `page` reopens: the strip's icon or
    /// the list's row across its pages. A target picker keeps no word, and
    /// opens at 0.
    #[must_use]
    pub fn cursor(&self, slot: usize, page: MenuPage) -> usize {
        let list = match page {
            MenuPage::Actions => &self.strip,
            MenuPage::Techniques => &self.techniques,
            MenuPage::Skills => &self.skills,
            MenuPage::Items => &self.items,
            MenuPage::Targets(_) => return 0,
        };
        list.get(slot).copied().unwrap_or(0)
    }

    /// The window wrote `cursor` to party slot `slot`'s word for `page`, as
    /// the cartridge's cursor routines do on every move.
    pub fn remember(&mut self, slot: usize, page: MenuPage, cursor: usize) {
        if let Some(word) = self.list(page).and_then(|list| list.get_mut(slot)) {
            *word = cursor;
        }
    }

    /// The row the mounted skill window reopens on: `Battle_VehSkills`
    /// (`ps4.asm:7461`) hands `Battle_UpdateRedCursor` the first word of
    /// `Battle_Char_Comd_Index`, party slot 0's strip word, which only the
    /// vehicle's window uses in a mounted battle. Nothing clears it until the
    /// next battle's `GameMode_LoadBattle` clears `$FFFF4000-$FFFF47FF`
    /// (`ps4.asm:9989-9991`).
    #[must_use]
    pub fn vehicle_skill_row(&self) -> usize {
        self.strip[0]
    }

    /// The mounted skill window wrote `row` to that word.
    pub fn remember_vehicle_skill_row(&mut self, row: usize) {
        self.strip[0] = row;
    }

    fn list(&mut self, page: MenuPage) -> Option<&mut [usize; 5]> {
        match page {
            MenuPage::Actions => Some(&mut self.strip),
            MenuPage::Techniques => Some(&mut self.techniques),
            MenuPage::Skills => Some(&mut self.skills),
            MenuPage::Items => Some(&mut self.items),
            MenuPage::Targets(_) => None,
        }
    }
}

/// The per-character command window: rows, pages, targets and reservations.
#[derive(Debug)]
pub(crate) struct CommandsMenu {
    roster: Roster,
    /// The pack's technique, skill and item records, shared with the runtime
    /// rather than copied for every round's window.
    catalog: Arc<BattleData>,
    armed_fighters: Vec<FighterId>,
    inventory: psiv_core::Inventory,
    actors: Vec<FighterId>,
    actor: usize,
    page: MenuPage,
    cursor: usize,
    orders: Vec<Command>,
    /// Frames the window has been open (the command cursor object's clock).
    age: u32,
    /// `Battle_Command_Data`'s command byte per party slot, which the pane
    /// icons show (`ps4.asm:11056`). The window writes the byte the cartridge
    /// writes at each step and the battle mode carries it between rounds.
    bytes: [u8; 5],
    /// Each member's remembered cursors, which the battle mode carries
    /// between rounds.
    memory: CursorMemory,
    /// The window opening or closing (`$FFFF418C`), while one is; no button
    /// is read then.
    phase: Option<Phase<After>>,
    /// The chosen command, while the windows close before it is recorded.
    pending: Option<Command>,
    /// The frame a window became whole: `Battle_CreateWindow` drew it, but
    /// the window's own routine, which writes the red or blue cursor tile,
    /// has not run yet. A list draws its selected row blue then.
    whole_unread: bool,
    /// Whether the window is still open. `false` hands the orders back.
    pub(crate) open: bool,
    /// The `Sound_Index` write this frame's input made.
    sound: Option<u8>,
}

/// The width in cells `Battle_CreateWindow` grows a page's window to: its
/// `d1`. The strip `$10` (`ps4.asm:2170`); the technique window `$C`
/// (`2489`), the skill window `$F` (`2830`) and the item window `$E`
/// (`3186`). The target pickers are the port's own and do not grow.
const fn window_width(page: MenuPage) -> Option<u8> {
    match page {
        MenuPage::Actions => Some(16),
        MenuPage::Techniques => Some(12),
        MenuPage::Skills => Some(15),
        MenuPage::Items => Some(14),
        MenuPage::Targets(_) => None,
    }
}

/// The actor's TECH, SKILL and ITEM lists, in window order.
struct Known {
    techniques: Vec<u8>,
    skills: Vec<(usize, u8)>,
    items: Vec<(ItemSource, u8)>,
}

/// What happens on the frame a closing window is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum After {
    /// `Battle_BackFromTechs` and twins (`ps4.asm:2792`): the strip again,
    /// its cursor recreated on the icon that opened the list.
    Strip,
    /// `Battle_TechSelected` and twins (`ps4.asm:2771`): the strip closes
    /// next, then the order is recorded.
    CloseStrip,
    /// `Battle_CharComdSelected` (`ps4.asm:2404`): the order is recorded and
    /// the next member's strip opens, or the round's orders go.
    Record,
    /// `Battle_PreviousChar` (`ps4.asm:2415`): the previous member's strip
    /// opens, or, from the first member's, the main options.
    Previous,
    /// `Battle_TechPrevWin` and twins (`ps4.asm:2760`): the previous page.
    PreviousPage,
}

impl CommandsMenu {
    /// Opens the window over the battle's live data.
    ///
    /// A roster the runtime does not have (battles never enabled) opens an
    /// empty window rather than refusing: with no actor to answer it submits
    /// the Defend default, which is what the shell's own menu did with an
    /// empty roster.
    #[cfg(test)]
    pub(crate) fn new(runtime: &Runtime) -> CommandsMenu {
        CommandsMenu::with_command_bytes(runtime, [0; 5], CursorMemory::default())
    }

    /// [`CommandsMenu::new`] over the command bytes and cursor memory the
    /// battle already holds.
    pub(crate) fn with_command_bytes(
        runtime: &Runtime,
        bytes: [u8; 5],
        memory: CursorMemory,
    ) -> CommandsMenu {
        let roster = runtime.battle_roster().cloned().unwrap_or_else(Roster::new);
        let actors = roster
            .side(Side::Party)
            .filter(|f| f.is_alive() && f.stats.can_act())
            .map(|f| f.id)
            .collect();
        let mut menu = CommandsMenu {
            roster,
            catalog: runtime.battle_catalog().unwrap_or_default(),
            armed_fighters: runtime.battle_armed_fighters(),
            inventory: runtime.game().inventory().clone(),
            actors,
            actor: 0,
            page: MenuPage::Actions,
            cursor: 0,
            orders: vec![Command::Defend; 5],
            age: 0,
            bytes,
            memory,
            phase: None,
            pending: None,
            whole_unread: false,
            open: true,
            sound: None,
        };
        menu.open_actor();
        menu
    }

    /// The sound this frame's input wrote, once.
    pub(crate) fn take_sound(&mut self) -> Option<u8> {
        self.sound.take()
    }

    /// The fighter whose window this is.
    pub(crate) fn actor(&self) -> Option<FighterId> {
        self.actor_id()
    }

    /// Whether the open page's cursor is a red-cursor routine (the lists) as
    /// opposed to the strip's sprite and the target pickers.
    pub(crate) fn red_cursor_window(&self) -> bool {
        // The window routine that runs the red cursor's timers is not
        // running while `Battle_CreateWindow` grows the window.
        !self.growing()
            && matches!(
                self.page,
                MenuPage::Techniques | MenuPage::Skills | MenuPage::Items
            )
    }

    /// Whether a list's selected row may show the red cursor this frame.
    ///
    /// The cursor tile is written by the list routine
    /// (`Battle_UpdateRedCursor2`, `ps4.asm:1572`), which first runs the
    /// frame after `Battle_CreateWindow` draws the window whole. Until then
    /// the row is blue whatever the blink timers last decided; they stay
    /// paused through that frame too ([`CommandsMenu::red_cursor_window`]).
    pub(crate) fn list_cursor_shown(&self) -> bool {
        !matches!(self.phase, Some(Phase::Grow { .. }))
            && self.box_width().is_none()
            && !self.whole_unread
    }

    /// Fixture entry: the window as the cartridge leaves it once `page` is
    /// open with the cursor on `cursor`, command byte included.
    pub(crate) fn debug_open(&mut self, page: MenuPage, cursor: usize, age: u32) {
        self.page = page;
        self.cursor = cursor;
        self.age = age;
        self.phase = None;
        self.whole_unread = false;
        self.set_command_byte(match page {
            MenuPage::Techniques => 2,
            MenuPage::Skills => 3,
            MenuPage::Items => 4,
            _ => 0,
        });
    }

    /// The command bytes, for the pane icons and the next round.
    pub(crate) fn command_bytes(&self) -> [u8; 5] {
        self.bytes
    }

    /// The members' remembered cursors, for the next window.
    pub(crate) fn cursor_memory(&self) -> CursorMemory {
        self.memory
    }

    /// Opens `page` for the actor at the cursor it left there. That can be an
    /// empty row: Up and Down wrap inside a page whether or not a row holds an
    /// entry (`Battle_UpdateRedCursor2`, `ps4.asm:1572`), and the word keeps
    /// what they wrote. A battle's technique and skill lists do not change,
    /// and the item words are cleared before the pack can.
    ///
    /// The window then grows into place (`Battle_OpenCharComd`,
    /// `Battle_OpenTechs` and twins, through `Battle_CreateWindow`).
    fn open_page(&mut self, page: MenuPage) {
        self.page = page;
        self.cursor = self
            .command_slot()
            .map_or(0, |slot| self.memory.cursor(slot, page));
        self.start_growth();
    }

    /// `clr.w ($FFFF418C)` before a window's first `Battle_CreateWindow`.
    fn start_growth(&mut self) {
        self.phase = window_width(self.page).map(|_| Phase::grow());
        self.whole_unread = false;
    }

    /// The strip COMD opens takes one more frame before it draws anything:
    /// `Battle_OpenCharComd`'s setup frame runs long there (tape 32: COMD at
    /// f25001, the main options gone at f25005, the strip's first two cells
    /// at f25007, where a member's later strips draw theirs the frame after
    /// the last one closes).
    pub(crate) fn delay_first_growth(&mut self) {
        if let Some(Phase::Grow { setup, .. }) = self.phase.as_mut() {
            *setup = 1;
        }
    }

    /// Starts closing the open page's window; `then` happens when it is gone.
    fn start_shrink(&mut self, then: After) {
        self.phase = window_width(self.page).map(|full| Phase::shrink(full, then));
    }

    /// Whether a window is opening or closing, and reads no input.
    pub(crate) fn growing(&self) -> bool {
        self.phase.is_some()
    }

    /// The open page's window as this frame draws it, while it is opening
    /// or closing: its width, or `None` while it still shows whole.
    pub(super) fn box_width(&self) -> Option<(u8, u8)> {
        let full = window_width(self.page)?;
        Some((self.phase.as_ref()?.box_width(full)?, full))
    }

    /// One frame of `Battle_CreateWindow` or `Battle_DestroyWindow`.
    fn step_phase(&mut self) -> Option<RoundOrders> {
        let (Some(mut phase), Some(full)) = (self.phase, window_width(self.page)) else {
            self.phase = None;
            return None;
        };
        let step = phase.step(full);
        self.phase = Some(phase);
        match step {
            Step::Running => None,
            Step::Whole => {
                self.phase = None;
                // The strip's cursor object is created now (`move.w #4,
                // (Command_Cursor).w`, `ps4.asm:2175`) and shows from the
                // next frame. A list's red cursor routine likewise first
                // runs then.
                self.age = 0;
                self.whole_unread = true;
                None
            }
            Step::Gone(after) => {
                self.phase = None;
                self.closed(after)
            }
        }
    }

    /// The frame a closing window is gone.
    fn closed(&mut self, after: After) -> Option<RoundOrders> {
        match after {
            After::Strip => {
                self.cursor = match self.page {
                    MenuPage::Techniques => 1,
                    MenuPage::Skills => 2,
                    _ => 3,
                };
                self.page = MenuPage::Actions;
                self.set_command_byte(0);
                self.age = 0;
                None
            }
            After::CloseStrip => {
                self.cursor = self
                    .command_slot()
                    .map_or(0, |slot| self.memory.cursor(slot, MenuPage::Actions));
                self.page = MenuPage::Actions;
                self.age = 0;
                self.phase = Some(Phase::shrink(16, After::Record));
                None
            }
            After::Record => {
                let command = self.pending.take()?;
                self.record(command)
            }
            After::Previous => {
                if self.actor == 0 {
                    self.open = false;
                } else {
                    self.actor -= 1;
                    self.open_actor();
                }
                None
            }
            After::PreviousPage => {
                let base = self.cursor / PAGE_ROWS * PAGE_ROWS;
                self.cursor = base.saturating_sub(PAGE_ROWS);
                self.whole_unread = true;
                None
            }
        }
    }

    /// Writes the cursor back to the actor's word for the open page.
    fn remember(&mut self) {
        if let Some(slot) = self.command_slot() {
            self.memory.remember(slot, self.page, self.cursor);
        }
    }

    /// The acting fighter's record index in `Battle_Command_Data`.
    fn command_slot(&self) -> Option<usize> {
        self.actor_id().map(|id| id.slot())
    }

    fn set_command_byte(&mut self, value: u8) {
        if let Some(slot) = self.command_slot() {
            self.bytes[slot] = value;
        }
    }

    /// `Battle_OpenCharComd` (`ps4.asm:2085`) clears the *next* record's
    /// command byte as the strip opens.
    fn open_actor(&mut self) {
        if let Some(slot) = self.command_slot()
            && let Some(next) = self.bytes.get_mut(slot + 1)
        {
            *next = 0;
        }
        self.open_page(MenuPage::Actions);
    }

    fn actor_id(&self) -> Option<FighterId> {
        self.actors.get(self.actor).copied()
    }

    /// `Battle_ProcessCOMD` skips every party slot with a `$6E` status and
    /// enters `Battle_OrderTurns` as soon as the scan is exhausted
    /// (`ps4.asm:7636-7660`). The main COMD choice already supplied the
    /// player's press; an empty actor list needs no second one.
    pub(crate) fn no_actor_orders(&self) -> Option<RoundOrders> {
        self.actors
            .is_empty()
            .then(|| RoundOrders::Commands(self.orders.clone()))
    }

    fn actor_fighter(&self) -> Option<&psiv_core::battle::Fighter> {
        self.actor_id().and_then(|id| self.roster.get(id))
    }

    fn technique(&self, id: u8) -> &Technique {
        self.catalog.technique(id).expect("a listed technique")
    }

    fn skill(&self, id: u8) -> &Skill {
        self.catalog.skill(id).expect("a listed skill")
    }

    fn item(&self, id: u8) -> &BattleItem {
        self.catalog.battle_item(id).expect("a listed item")
    }

    /// The actor's three lists, read once by a frame's view.
    fn known_lists(&self) -> Known {
        Known {
            techniques: self.known(),
            skills: self.known_skills(),
            items: self.known_items(),
        }
    }

    fn actor_techniques(&self) -> impl Iterator<Item = &Technique> {
        self.actor_fighter().into_iter().flat_map(move |f| {
            CommandsMenu::technique_list(&f.stats, move |id| self.catalog.technique(id))
        })
    }

    fn actor_skills(&self) -> impl Iterator<Item = (usize, &Skill)> {
        self.actor_fighter()
            .into_iter()
            .flat_map(move |f| CommandsMenu::skill_list(&f.stats, move |id| self.catalog.skill(id)))
    }

    fn actor_items(&self) -> impl Iterator<Item = (ItemSource, &BattleItem)> {
        let equipment: &[u8] = self.actor_fighter().map_or(&[], |f| &f.stats.equipment);
        CommandsMenu::item_list(equipment, self.inventory.slots(), move |id| {
            self.catalog.battle_item(id)
        })
    }

    /// The techniques the actor knows, newest learned first — the order
    /// `Battle_FillTechList` walks the learned slots in.
    fn known(&self) -> Vec<u8> {
        self.actor_techniques().map(|t| t.id).collect()
    }

    /// The character skills the actor knows, newest learned first.
    fn known_skills(&self) -> Vec<(usize, u8)> {
        self.actor_skills().map(|(slot, s)| (slot, s.id)).collect()
    }

    fn known_items(&self) -> Vec<(ItemSource, u8)> {
        self.actor_items()
            .map(|(source, item)| (source, item.id))
            .collect()
    }

    /// How many rows the page lists, without building their labels: the list
    /// windows' page flips read it every frame.
    fn row_count(&self) -> usize {
        match self.page {
            MenuPage::Actions => 5,
            MenuPage::Techniques => self.actor_techniques().count(),
            MenuPage::Skills => self.actor_skills().count(),
            MenuPage::Items => self.actor_items().count(),
            MenuPage::Targets(action) => self.targets(action).len(),
        }
    }

    /// The techniques a member's TECH window lists, newest learned first (the
    /// order `Battle_FillTechList` walks the learned slots in): every learned
    /// technique whose record is a battle technique (`targeting & $10`).
    pub(crate) fn listed_techniques<'a>(
        stats: &Stats,
        record: impl Fn(u8) -> Option<&'a Technique>,
    ) -> Vec<&'a Technique> {
        CommandsMenu::technique_list(stats, record).collect()
    }

    fn technique_list<'a>(
        stats: &Stats,
        record: impl Fn(u8) -> Option<&'a Technique>,
    ) -> impl Iterator<Item = &'a Technique> {
        stats
            .techniques
            .iter()
            .rev()
            .copied()
            .filter(|id| *id != 0)
            .filter_map(record)
            .filter(|t| is_battle_usable(t.targeting))
    }

    /// Whether the TECH window enables `tech` for a member with `stats`.
    ///
    /// The window refuses an entry on TP alone: `Battle_FillTechList` sets the
    /// sign bit when the cost exceeds the member's TP (`ps4.asm:1721`) and
    /// `Battle_TechWindow` ignores a negative id (`ps4.asm:2628`). A sealed
    /// member may still choose; the cast is paid and wasted (`CharTech_Cast`,
    /// `ps4.asm:14256`).
    pub(crate) fn technique_enabled(stats: &Stats, tech: &Technique) -> bool {
        tech.supported() && stats.curr_tp >= u16::from(tech.cost)
    }

    /// The character skills a member's SKILL window lists, newest learned
    /// first, with their slot: every learned skill whose record is a battle
    /// skill (`targeting & $10`).
    pub(crate) fn listed_skills<'a>(
        stats: &Stats,
        record: impl Fn(u8) -> Option<&'a Skill>,
    ) -> Vec<(usize, &'a Skill)> {
        CommandsMenu::skill_list(stats, record).collect()
    }

    fn skill_list<'a>(
        stats: &Stats,
        record: impl Fn(u8) -> Option<&'a Skill>,
    ) -> impl Iterator<Item = (usize, &'a Skill)> {
        stats
            .skills
            .iter()
            .copied()
            .enumerate()
            .rev()
            .filter(|(_, id)| *id != 0)
            .filter_map(move |(slot, id)| record(id).map(|s| (slot, s)))
            .filter(|(_, s)| is_battle_usable(s.targeting))
    }

    /// Whether the SKILL window enables the skill in `slot` for a member with
    /// `stats`: a supported record with a use left, and a weapon in hand when
    /// the record wants one (`armed`).
    pub(crate) fn skill_enabled(stats: &Stats, slot: usize, skill: &Skill, armed: bool) -> bool {
        skill.supported() && stats.curr_skill_uses[slot] > 0 && (!skill.requires_weapon || armed)
    }

    /// The items a member's ITEM window lists: their equipment, then the
    /// pack's slots, each a record the battle knows.
    pub(crate) fn listed_items<'a>(
        equipment: &[u8],
        inventory: &[u8],
        record: impl Fn(u8) -> Option<&'a BattleItem>,
    ) -> Vec<(ItemSource, &'a BattleItem)> {
        CommandsMenu::item_list(equipment, inventory, record).collect()
    }

    fn item_list<'a>(
        equipment: &[u8],
        inventory: &[u8],
        record: impl Fn(u8) -> Option<&'a BattleItem>,
    ) -> impl Iterator<Item = (ItemSource, &'a BattleItem)> {
        equipment
            .iter()
            .copied()
            .enumerate()
            .map(|(slot, id)| (ItemSource::Equipment(slot as u8), id))
            .chain(
                inventory
                    .iter()
                    .copied()
                    .enumerate()
                    .map(|(slot, id)| (ItemSource::Inventory(slot as u8), id)),
            )
            .filter(|(_, id)| *id != 0)
            .filter_map(move |(source, id)| record(id).map(|item| (source, item)))
    }

    /// Whether the ITEM window enables `item` before any reservation: a
    /// supported record. The open window also refuses a pack copy an earlier
    /// actor's order reserved ([`CommandsMenu::reserved`]).
    pub(crate) fn item_enabled(item: &BattleItem) -> bool {
        item.supported()
    }

    fn targets(&self, action: TargetKind) -> Vec<FighterId> {
        let Some(actor) = self.actor_id() else {
            return Vec::new();
        };
        match action {
            TargetKind::Technique(id) => technique_targets(&self.roster, actor, self.technique(id)),
            TargetKind::Skill(id) => skill_targets(&self.roster, actor, self.skill(id)),
            TargetKind::Item { item, .. } => item_targets(&self.roster, actor, self.item(item)),
            TargetKind::Attack => self
                .roster
                .side(Side::Enemy)
                .filter(|f| f.is_alive())
                .map(|f| f.id)
                .collect(),
        }
    }

    fn move_cursor(&mut self, delta: isize) {
        self.cursor = self
            .cursor
            .saturating_add_signed(delta)
            .min(self.row_count().saturating_sub(1));
    }

    fn cancel(&mut self) {
        match self.page {
            // The first actor's first page closes the window itself; that is
            // the one path that hands the main options the frame back.
            // The strip closes first (`Battle_PreviousChar`).
            MenuPage::Actions => self.start_shrink(After::Previous),
            // `Battle_BackFromTechs` (`ps4.asm:2792`) and its twins close the
            // list, then reopen the strip with `Battle_Char_Comd_Index`
            // untouched, so the cursor is still on the icon that opened it.
            MenuPage::Techniques | MenuPage::Skills | MenuPage::Items => {
                self.start_shrink(After::Strip);
            }
            MenuPage::Targets(TargetKind::Attack) => {
                self.page = MenuPage::Actions;
                self.cursor = 0;
                self.set_command_byte(0);
            }
            MenuPage::Targets(TargetKind::Technique(id)) => {
                self.page = MenuPage::Techniques;
                self.cursor = self.known().iter().position(|t| *t == id).unwrap_or(0);
            }
            MenuPage::Targets(TargetKind::Skill(id)) => {
                self.page = MenuPage::Skills;
                self.cursor = self
                    .known_skills()
                    .iter()
                    .position(|(_, s)| *s == id)
                    .unwrap_or(0);
            }
            MenuPage::Targets(TargetKind::Item { item, source }) => {
                self.page = MenuPage::Items;
                self.cursor = self
                    .known_items()
                    .iter()
                    .position(|entry| *entry == (source, item))
                    .unwrap_or(0);
            }
        }
    }

    fn accept(&mut self) -> Option<RoundOrders> {
        if let Some(orders) = self.no_actor_orders() {
            self.open = false;
            return Some(orders);
        }
        if !self
            .rows()
            .get(self.cursor)
            .is_some_and(|(_, enabled)| *enabled)
        {
            return None;
        }
        // The pick's `$F3` follows the row's own test (`loc_1A36`,
        // `ps4.asm:2617-2629`).
        self.sound = super::window_sound(false, true);
        let command = match self.page {
            MenuPage::Actions => match self.cursor {
                0 => {
                    self.set_command_byte(1);
                    self.page = MenuPage::Targets(TargetKind::Attack);
                    self.cursor = 0;
                    return None;
                }
                1 => {
                    self.set_command_byte(2);
                    self.open_page(MenuPage::Techniques);
                    return None;
                }
                2 => {
                    self.set_command_byte(3);
                    self.open_page(MenuPage::Skills);
                    return None;
                }
                3 => {
                    self.set_command_byte(4);
                    self.open_page(MenuPage::Items);
                    return None;
                }
                _ => {
                    self.set_command_byte(5);
                    self.pending = Some(Command::Defend);
                    self.start_shrink(After::Record);
                    return None;
                }
            },
            MenuPage::Techniques => {
                let id = *self.known().get(self.cursor)?;
                if self.technique(id).single_target() {
                    self.page = MenuPage::Targets(TargetKind::Technique(id));
                    self.cursor = 0;
                    return None;
                }
                self.pending = Some(Command::Technique {
                    technique: id,
                    target: None,
                });
                // The list closes, then the strip (`Battle_TechSelected`).
                self.start_shrink(After::CloseStrip);
                return None;
            }
            MenuPage::Skills => {
                let (_, id) = *self.known_skills().get(self.cursor)?;
                if self.skill(id).single_target() {
                    self.page = MenuPage::Targets(TargetKind::Skill(id));
                    self.cursor = 0;
                    return None;
                }
                self.pending = Some(Command::Skill {
                    skill: id,
                    target: None,
                });
                // The list closes, then the strip (`Battle_TechSelected`).
                self.start_shrink(After::CloseStrip);
                return None;
            }
            MenuPage::Items => {
                let (source, item) = *self.known_items().get(self.cursor)?;
                if self.item(item).single_target() {
                    self.page = MenuPage::Targets(TargetKind::Item { item, source });
                    self.cursor = 0;
                    return None;
                }
                self.pending = Some(Command::Item {
                    item,
                    source,
                    target: None,
                });
                // The list closes, then the strip (`Battle_TechSelected`).
                self.start_shrink(After::CloseStrip);
                return None;
            }
            MenuPage::Targets(action) => {
                let target = *self.targets(action).get(self.cursor)?;
                match action {
                    TargetKind::Attack => Command::AttackTarget(target),
                    TargetKind::Technique(technique) => Command::Technique {
                        technique,
                        target: Some(target),
                    },
                    TargetKind::Skill(skill) => Command::Skill {
                        skill,
                        target: Some(target),
                    },
                    TargetKind::Item { item, source } => Command::Item {
                        item,
                        source,
                        target: Some(target),
                    },
                }
            }
        };
        self.record(command)
    }

    /// Records the actor's order and opens the next member's strip, or hands
    /// the round's orders back after the last.
    fn record(&mut self, command: Command) -> Option<RoundOrders> {
        let slot = self.actor_id()?.slot();
        self.orders[slot] = command;
        self.actor += 1;
        self.page = MenuPage::Actions;
        self.cursor = 0;
        if self.actor == self.actors.len() {
            self.open = false;
            Some(RoundOrders::Commands(self.orders.clone()))
        } else {
            self.open_actor();
            None
        }
    }

    /// Reads one frame of the window's own input, in the order the
    /// cartridge's routine tests its buttons.
    ///
    /// The strip (`Battle_CharCommand`, `ps4.asm:2192`) moves its cursor with
    /// `Battle_UpdateCursor` (`ps4.asm:70646`): Left or Right, wrapping over
    /// five icons, then Cancel, then accept. The list windows
    /// (`Battle_TechWindow` `ps4.asm:2593`, `Battle_SkillWindow` `ps4.asm:2933`,
    /// `Battle_ItemWindow` `ps4.asm:3325`) run `Battle_UpdateRedCursor2`
    /// (`ps4.asm:1572`): Up or Down inside the page's four rows, then a Right
    /// that flips to the next page only when one exists, a Left likewise, then
    /// Cancel, then accept. The target lists keep this port's own one-list
    /// mapping (the cartridge picks targets with a cursor over the enemies).
    ///
    /// While a window grows, the frame is `Battle_CreateWindow`'s and no
    /// button is read; the cursor object is created on the frame the window
    /// is whole, so its clock starts after.
    pub(crate) fn input(&mut self, previous: Pad, pad: Pad) -> Option<RoundOrders> {
        self.sound = None;
        if self.growing() {
            return self.step_phase();
        }
        self.whole_unread = false;
        self.age = self.age.saturating_add(1);
        match self.page {
            MenuPage::Actions => {
                let stepped = [Button::Left, Button::Right]
                    .into_iter()
                    .any(|button| pad.is_pressed(previous, button));
                self.sound = super::window_sound(stepped, false);
                self.strip_step(previous, pad);
                self.remember();
            }
            MenuPage::Techniques | MenuPage::Skills | MenuPage::Items => {
                let flipped = self.page_step(previous, pad);
                self.remember();
                if flipped {
                    return None;
                }
            }
            MenuPage::Targets(_) => {
                let delta = list_step(previous, pad);
                if delta != 0 {
                    self.sound = super::window_sound(true, false);
                    self.move_cursor(delta);
                }
            }
        }
        if pad.is_pressed(previous, Button::Cancel) {
            self.cancel();
            return None;
        }
        if accept_pressed(previous, pad) {
            self.accept()
        } else {
            None
        }
    }

    /// `Battle_UpdateCursor` with `d1 = 4`: Left or Right, wrapping.
    fn strip_step(&mut self, previous: Pad, pad: Pad) {
        const ICONS: usize = 5;
        if pad.is_pressed(previous, Button::Left) {
            self.cursor = (self.cursor + ICONS - 1) % ICONS;
        } else if pad.is_pressed(previous, Button::Right) {
            self.cursor = (self.cursor + 1) % ICONS;
        }
    }

    /// The list windows' cursor and page flips; `true` when a page flip
    /// consumed the frame (the cartridge branches away from its Cancel and
    /// accept tests there).
    fn page_step(&mut self, previous: Pad, pad: Pad) -> bool {
        let base = self.cursor / PAGE_ROWS * PAGE_ROWS;
        let mut row = self.cursor % PAGE_ROWS;
        let stepped = [Button::Up, Button::Down]
            .into_iter()
            .any(|button| pad.is_pressed(previous, button));
        self.sound = super::window_sound(stepped, false);
        if pad.is_pressed(previous, Button::Up) {
            row = wrap_index(row, PAGE_ROWS, false);
        } else if pad.is_pressed(previous, Button::Down) {
            row = wrap_index(row, PAGE_ROWS, true);
        }
        self.cursor = base + row;
        let entries = self.row_count();
        if pad.is_pressed(previous, Button::Right) && entries > base + PAGE_ROWS {
            // `loc_1B0C` and twins write `$F2` for the flip (`ps4.asm:2736`).
            self.sound = super::window_sound(true, false);
            self.cursor = base + PAGE_ROWS;
            // `Battle_TechNextWin` and twins (`ps4.asm:2739`, `3078`,
            // `3503`) grow the next page's window from nothing.
            self.start_growth();
            return true;
        }
        if pad.is_pressed(previous, Button::Left) && base > 0 {
            // `Battle_TechPrevWin` and twins close the window first, after
            // `loc_1B58`'s `$F2` (`ps4.asm:2757`).
            self.sound = super::window_sound(true, false);
            self.start_shrink(After::PreviousPage);
            return true;
        }
        false
    }

    /// Whether an earlier actor's order already reserved this inventory copy.
    fn reserved(&self, source: ItemSource) -> bool {
        let ItemSource::Inventory(slot) = source else {
            return false;
        };
        let previous = self.actor_id().map_or(0, |actor| actor.slot());
        self.orders.iter().take(previous).any(|order| matches!(order, Command::Item { source: ItemSource::Inventory(s), .. } if *s == slot))
    }
}

#[path = "commands_view.rs"]
mod view;

#[cfg(test)]
#[path = "commands_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "closing_tests.rs"]
mod closing_tests;
