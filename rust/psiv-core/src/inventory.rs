//! The party's item list.
//!
//! One flat array of forty item ids at `Inventory` (`$FFFFF410`), running to
//! `Current_Money` (`$FFFFF438`) — forty bytes, one per slot, `0` for empty.
//! It is **party-wide**, not per character: the only per-character item bytes
//! are the four equipment slots at `$4C..$4F` of a character's stat record.
//!
//! Two loops in `FieldRoutine_ItemFound` (`ps4.asm:137246`) define everything
//! this type does.
//!
//! Counting, which is how "is it full" is decided:
//!
//! ```text
//!     lea     (Inventory).w, a0
//!     moveq   #0, d0
//!     moveq   #39, d1
//! -   tst.b   (a0)+
//!     beq.s   +
//!     addq.w  #1, d0          ; count the non-empty slots
//! +   dbf     d1, -
//!     cmpi.w  #40, d0
//!     bcs.w   loc_66D66       ; room: take the normal add path
//! ```
//!
//! And inserting, which is first-free rather than sorted or appended:
//!
//! ```text
//!     lea     (Inventory).w, a0
//!     moveq   #39, d0
//! -   tst.b   (a0)+
//!     beq.s   +
//!     dbf     d0, -
//! +   move.b  ($FFFFE3FF).w, -(a0)
//! ```
//!
//! Note what the second loop does when there is no free slot: it falls out of
//! the `dbf` with `a0` one past the end and writes to `-(a0)`, clobbering slot
//! 39. Retail never reaches that, because the count above it diverts a full
//! inventory to the swap path first. [`Inventory::add`] returns an error rather
//! than reproducing an overwrite the cartridge cannot actually perform.

use crate::error::MapError;

/// Slots in the party's item list. `Inventory` (`$F410`) to `Current_Money`
/// (`$F438`) is forty bytes.
pub const INVENTORY_SLOTS: usize = 40;

/// The id an empty slot holds.
pub const EMPTY: u8 = 0;

/// The party's forty item slots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inventory {
    slots: [u8; INVENTORY_SLOTS],
}

impl Default for Inventory {
    fn default() -> Inventory {
        Inventory::new()
    }
}

impl Inventory {
    /// An empty list, which is what a new game starts with — the initialiser
    /// writes zero to all forty slots.
    #[must_use]
    pub const fn new() -> Inventory {
        Inventory {
            slots: [EMPTY; INVENTORY_SLOTS],
        }
    }

    /// The raw slots, in cartridge order. `0` is empty.
    #[must_use]
    pub const fn slots(&self) -> &[u8; INVENTORY_SLOTS] {
        &self.slots
    }

    /// Rebuilds from raw slot bytes, for a save load.
    #[must_use]
    pub const fn from_slots(slots: [u8; INVENTORY_SLOTS]) -> Inventory {
        Inventory { slots }
    }

    /// The item in `slot`, or `None` for an empty or out-of-range slot.
    #[must_use]
    pub fn get(&self, slot: usize) -> Option<u8> {
        match self.slots.get(slot) {
            Some(&EMPTY) | None => None,
            Some(&id) => Some(id),
        }
    }

    /// How many slots hold something.
    ///
    /// Counts non-empty slots across the whole array rather than stopping at
    /// the first gap, so a list with holes in it counts correctly — which
    /// matters because [`Inventory::remove`] leaves holes.
    #[must_use]
    pub fn occupied(&self) -> usize {
        self.slots.iter().filter(|&&id| id != EMPTY).count()
    }

    /// Whether an `add` would have to go through the swap path.
    #[must_use]
    pub fn is_full(&self) -> bool {
        self.occupied() >= INVENTORY_SLOTS
    }

    /// Whether the list holds at least one of `item`.
    #[must_use]
    pub fn contains(&self, item: u8) -> bool {
        item != EMPTY && self.slots.contains(&item)
    }

    /// `GetItem` (`ps4.asm:121975`): whether the cartridge's own scan finds
    /// `item`.
    ///
    /// Not the same as [`Inventory::contains`]. The routine counts the
    /// non-empty slots, then compares only the **first that many bytes**. Battle
    /// removal leaves holes, so with a hole in the list the tail items sit past
    /// the scan window and the cartridge reports them missing. Callers that
    /// reproduce a cartridge test through `GetItem` (the Pengu Feed trigger) use
    /// this; ordinary "do we own it" questions keep using `contains`.
    #[must_use]
    pub fn get_item(&self, item: u8) -> bool {
        self.find_item(item).is_some()
    }

    /// The slot `GetItem` leaves in `a0`: the first `item` inside the same
    /// count-limited window as [`Inventory::get_item`], or `None`. A caller
    /// removing items through `GetItem` asks again after each removal, since
    /// the removal narrows the window.
    #[must_use]
    pub fn find_item(&self, item: u8) -> Option<usize> {
        let count = self.occupied();
        self.slots[..count].iter().position(|&id| id == item)
    }

    /// Puts `item` in the first free slot and returns which one.
    ///
    /// # Errors
    ///
    /// [`MapError::InventoryFull`] when every slot is taken. The caller's job
    /// is then the cartridge's: offer the swap, and call
    /// [`Inventory::swap`] with whatever the player gives up.
    pub fn add(&mut self, item: u8) -> Result<usize, MapError> {
        if item == EMPTY {
            return Err(MapError::InventoryFull);
        }
        let slot = self
            .slots
            .iter()
            .position(|&id| id == EMPTY)
            .ok_or(MapError::InventoryFull)?;
        self.slots[slot] = item;
        Ok(slot)
    }

    /// Empties `slot`, returning what was there.
    ///
    /// The hole is left in place — the cartridge does not compact the array,
    /// and [`Inventory::add`] fills the first hole it finds.
    pub fn remove(&mut self, slot: usize) -> Option<u8> {
        let held = self.get(slot)?;
        self.slots[slot] = EMPTY;
        Some(held)
    }

    /// Field item use removes a slot, then `ReorderInventory` closes the
    /// first empty slot. Battle removal keeps its holes.
    pub fn remove_in_field(&mut self, slot: usize) -> Option<u8> {
        let removed = self.remove(slot)?;
        self.reorder();
        Some(removed)
    }

    /// `GetItem`, `clr.b (a0)`, `ReorderInventory` with no test of the
    /// lookup between them: how the story scenes hand over a key item
    /// (`ps4.asm:147487-147490`, `150185-150188`, `153846-153849`,
    /// `156427-156430`, `157085-157088`). Returns the item cleared, if any.
    ///
    /// The slot cleared is the first `item` in [`Inventory::find_item`]'s
    /// window. When the window misses it, `a0` is left one past the window,
    /// at slot [`Inventory::occupied`]: empty in a list without holes, but
    /// with a battle hole that is the first item past the window, and the
    /// cartridge clears it. With forty items `a0` is `Current_Money`'s high
    /// byte, zero throughout the permitted money range, so nothing changes.
    /// With an empty list `GetItem` returns before loading `a0`, and the
    /// cartridge clears whatever byte the caller's stale `a0` names; this
    /// clears nothing (docs/source-notes/README.md).
    ///
    /// `ReorderInventory` then closes the first hole, which a battle hole
    /// ahead of the cleared slot takes instead of it.
    pub fn take_unchecked(&mut self, item: u8) -> Option<u8> {
        let count = self.occupied();
        let cleared = if count == 0 {
            None
        } else {
            let slot = self.find_item(item).unwrap_or(count);
            // Slot 40 is past the list: `remove` declines it.
            self.remove(slot)
        };
        self.reorder();
        cleared
    }

    /// `ReorderInventory` (`ps4.asm:124264`): shifts the suffix after the
    /// first empty slot left once. The final byte is zero, as the following
    /// Current_Money high byte is zero throughout the cartridge's permitted
    /// money range.
    fn reorder(&mut self) {
        if let Some(hole) = self.slots.iter().position(|id| *id == EMPTY) {
            self.slots.copy_within(hole + 1..INVENTORY_SLOTS, hole);
            self.slots[INVENTORY_SLOTS - 1] = EMPTY;
        }
    }

    /// Closes holes from left to right.
    ///
    /// This is not the normal inventory-removal operation. It is the private
    /// `ReorderInventory` tail used by the equipment window when the selected
    /// item is replaced by an empty displaced slot.
    pub(crate) fn compact(&mut self) {
        let mut write = 0;
        for read in 0..INVENTORY_SLOTS {
            if self.slots[read] == EMPTY {
                continue;
            }
            // Every hole the read cursor passed is swapped up behind it, so
            // the slots from `write` on are already empty when it finishes.
            self.slots.swap(write, read);
            write += 1;
        }
    }

    /// The full-inventory path: gives up whatever is in `slot` and puts `item`
    /// there, returning the item dropped.
    ///
    /// `FieldRoutine_ItemFound` reaches this when the count says forty. The
    /// player picks a slot, that item is discarded, and the found item takes
    /// its place.
    ///
    /// # Errors
    ///
    /// [`MapError::FlagOutOfRange`] is not used here; an out-of-range slot or
    /// an empty `item` yields [`MapError::InventoryFull`], the same error the
    /// caller was already handling.
    pub fn swap(&mut self, slot: usize, item: u8) -> Result<u8, MapError> {
        if item == EMPTY || slot >= INVENTORY_SLOTS {
            return Err(MapError::InventoryFull);
        }
        let dropped = self.slots[slot];
        self.slots[slot] = item;
        Ok(dropped)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_list_is_forty_empty_slots() {
        let inventory = Inventory::new();
        assert_eq!(inventory.slots().len(), 40, "$F410 to $F438");
        assert_eq!(inventory.occupied(), 0);
        assert!(!inventory.is_full());
        assert_eq!(inventory.get(0), None);
    }

    #[test]
    fn adding_takes_the_first_free_slot_not_the_end() {
        // The cartridge scans for the first zero, so a hole is refilled before
        // the tail is used.
        let mut inventory = Inventory::new();
        assert_eq!(inventory.add(0x7D).unwrap(), 0);
        assert_eq!(inventory.add(0x01).unwrap(), 1);
        assert_eq!(inventory.add(0x02).unwrap(), 2);

        assert_eq!(inventory.remove(1), Some(0x01));
        assert_eq!(inventory.add(0x03).unwrap(), 1, "the hole, not slot 3");
        assert_eq!(inventory.get(2), Some(0x02), "and nothing shuffled");
    }

    #[test]
    fn removing_leaves_a_hole_rather_than_compacting() {
        let mut inventory = Inventory::new();
        for id in 1..=5 {
            inventory.add(id).unwrap();
        }
        inventory.remove(0).unwrap();
        assert_eq!(inventory.get(0), None);
        assert_eq!(inventory.get(1), Some(2), "slot 1 did not slide down");
        assert_eq!(inventory.occupied(), 4);
    }

    #[test]
    fn a_full_list_refuses_the_add_instead_of_clobbering_slot_39() {
        // Retail's insert loop would write over the last slot if it ever ran
        // with no free space; the count check upstream is what stops it. This
        // returns the error that sends the caller to the swap path instead.
        let mut inventory = Inventory::new();
        for id in 1..=40 {
            inventory.add(id).unwrap();
        }
        assert!(inventory.is_full());
        assert_eq!(inventory.occupied(), 40);
        assert!(matches!(inventory.add(0x7D), Err(MapError::InventoryFull)));
        assert_eq!(inventory.get(39), Some(40), "slot 39 is untouched");
    }

    #[test]
    fn the_swap_path_drops_what_the_player_chose() {
        let mut inventory = Inventory::new();
        for id in 1..=40 {
            inventory.add(id).unwrap();
        }
        let dropped = inventory.swap(7, 0x7D).unwrap();
        assert_eq!(dropped, 8, "slot 7 held item 8");
        assert_eq!(inventory.get(7), Some(0x7D));
        assert!(inventory.is_full(), "still forty items");
    }

    #[test]
    fn find_item_scans_only_the_occupied_count() {
        let mut list = Inventory::new();
        assert_eq!(list.find_item(0x91), None, "an empty list has no window");
        list.add(0x91).unwrap();
        assert_eq!(list.find_item(0x91), Some(0));
        let mut slots = [EMPTY; INVENTORY_SLOTS];
        slots[1..3].copy_from_slice(&[0x01, 0x91]);
        let holed = Inventory::from_slots(slots);
        assert_eq!(holed.find_item(0x91), None, "past a two-byte window");
        assert!(holed.contains(0x91), "which `contains` does not limit");
        assert_eq!(holed.find_item(0x01), Some(1));
    }

    /// Builds a list from raw leading slots.
    fn list(leading: &[u8]) -> Inventory {
        let mut slots = [EMPTY; INVENTORY_SLOTS];
        slots[..leading.len()].copy_from_slice(leading);
        Inventory::from_slots(slots)
    }

    #[test]
    fn take_unchecked_clears_the_found_slot_and_closes_up() {
        let mut bag = list(&[0x01, 0x8D, 0x02, 0x8D]);
        assert_eq!(bag.take_unchecked(0x8D), Some(0x8D));
        assert_eq!(
            bag.slots()[..4],
            [0x01, 0x02, 0x8D, EMPTY],
            "first one only"
        );
    }

    #[test]
    fn take_unchecked_closes_a_battle_hole_ahead_of_the_cleared_slot() {
        // `ReorderInventory` closes the first hole, the battle one, and the
        // slot `GetItem` cleared stays empty.
        let mut bag = list(&[0x01, EMPTY, 0x8D, 0x02, 0x03]);
        assert_eq!(bag.take_unchecked(0x8D), Some(0x8D));
        assert_eq!(bag.slots()[..5], [0x01, EMPTY, 0x02, 0x03, EMPTY]);
    }

    #[test]
    fn take_unchecked_behind_a_hole_clears_the_first_item_past_the_window() {
        // Three items, so a three-byte window: `0x8D` in slot 3 is missed,
        // `a0` stops at slot 3, and that is the slot the cartridge clears.
        let mut bag = list(&[0x01, EMPTY, 0x02, 0x8D]);
        assert_eq!(bag.take_unchecked(0x8D), Some(0x8D));
        assert_eq!(bag.slots()[..4], [0x01, 0x02, EMPTY, EMPTY]);
        // Two holes put two items past the window, and the miss takes the
        // first of them, not the one asked for.
        let mut bag = list(&[0x01, EMPTY, EMPTY, 0x02, 0x03, 0x8D]);
        assert_eq!(bag.take_unchecked(0x8D), Some(0x03));
        assert_eq!(bag.slots()[..6], [0x01, EMPTY, 0x02, EMPTY, 0x8D, EMPTY]);
    }

    #[test]
    fn take_unchecked_of_a_missing_item_without_holes_changes_nothing() {
        let mut bag = list(&[0x01, 0x02]);
        assert_eq!(bag.take_unchecked(0x8D), None);
        assert_eq!(bag, list(&[0x01, 0x02]));
        let mut full = Inventory::from_slots([0x01; INVENTORY_SLOTS]);
        assert_eq!(full.take_unchecked(0x8D), None, "a0 is past the list");
        assert!(full.is_full());
        let mut empty = Inventory::new();
        assert_eq!(empty.take_unchecked(0x8D), None);
        assert_eq!(empty, Inventory::new());
    }

    #[test]
    fn slot_zero_is_empty_not_an_item() {
        // Item ids start at 1 (`ItemID_Dagger = 1`), so 0 is unambiguously the
        // empty marker and can never be a real item.
        let mut inventory = Inventory::new();
        assert!(matches!(inventory.add(EMPTY), Err(MapError::InventoryFull)));
        assert!(!inventory.contains(EMPTY));
        assert_eq!(inventory.occupied(), 0);
    }

    #[test]
    fn raw_slots_round_trip() {
        let mut slots = [0u8; INVENTORY_SLOTS];
        slots[0] = 0x7D;
        slots[39] = 0x01;
        let inventory = Inventory::from_slots(slots);
        assert_eq!(inventory.occupied(), 2);
        assert_eq!(*inventory.slots(), slots);
        assert!(inventory.contains(0x7D));
    }
}
