//! The codec against its own bytes: round trips, the checksum and the native
//! header extensions. The standing-Y conventions (#129) are in
//! `tests/save_standing_y.rs`.

use super::*;
use crate::battle::{StatPair, StatTriple};
use crate::{CHARACTER_COUNT, CharId, Flag, GameState, MacroCommand, VehicleRecord};

fn stats(index: u8) -> Stats {
    Stats {
        name_bytes: [index, index + 1, index + 2, index + 3, 0xFE, 0],
        profession: u16::from(index),
        level: u16::from(index) + 1,
        experience: 1000 + u32::from(index),
        curr_hp: 30 - u16::from(index),
        max_hp: 40 + u16::from(index),
        curr_tp: 12 + u16::from(index),
        max_tp: 20 + u16::from(index),
        status: index & 3,
        strength: StatTriple {
            base: index,
            modified: index + 1,
            battle: index + 2,
        },
        mental: StatTriple::uniform(index + 3),
        agility: StatTriple::uniform(index + 4),
        dexterity: StatTriple::uniform(index + 5),
        attack: StatPair::uniform(100 + u16::from(index)),
        defence: StatPair {
            derived: 200 + u16::from(index),
            battle: 190 + u16::from(index),
        },
        mental_defence: StatPair::uniform(300 + u16::from(index)),
        element_props: [index; 14],
        element_shadow: [index + 1; 14],
        weapon_elements: [index, index + 1],
        equipment: [index, index + 1, index + 2, index + 3],
        techniques: [index + 10; 16],
        skills: [index + 20; 8],
        curr_skill_uses: [index + 30; 8],
        max_skill_uses: [index + 40; 8],
        physical_prop_save: index + 4,
        enemy_id: 0,
        gain_exp_flag: index.is_multiple_of(2),
    }
}

fn mid_progress_state() -> GameState {
    let mut state = GameState::new();
    state.set(Flag::event(0x12)).unwrap();
    state.set(Flag::event(0x118)).unwrap();
    state.set(Flag::temp(0x24)).unwrap();
    state.set(Flag::town(0x2A)).unwrap();
    state.inventory_mut().add(0x7D).unwrap();
    state.inventory_mut().add(0x22).unwrap();
    state.add_money(4321);
    state.set_party([Some(CharId(0)), Some(CharId(1)), None, None, None]);
    for index in 0..CHARACTER_COUNT {
        state
            .roster_mut()
            .seat(CharId(index as u8), stats(index as u8))
            .unwrap();
    }
    state.roster_mut().get_mut(CharId(0)).unwrap().curr_hp = 3;
    state.roster_mut().get_mut(CharId(0)).unwrap().status = 1;
    state.roster_mut().get_mut(CharId(0)).unwrap().equipment = [0x21, 0x22, 0x23, 0x24];
    state.set_vehicle_index(2);
    state.set_button_mappings_index(4);
    state.set_message_speed(3);
    state.set_battle_speed(1);
    state.macros_mut()[3].commands[2] = MacroCommand {
        character_id: 4,
        command_index: 2,
        ability_id: 31,
        reserved: 0xA5,
    };
    state.vehicles_mut()[1] = VehicleRecord {
        current_hp: 0x0123,
        max_hp: 0x0456,
        skill_mask: 0xA5,
        reserved_05: 0x5A,
        current_skill_uses: [1, 2, 3, 4, 5, 6, 7, 8],
        max_skill_uses: [8, 7, 6, 5, 4, 3, 2, 1],
        reserved_tail: [0xCC; 10],
    };
    state
}

#[test]
fn logical_payload_round_trips_byte_for_byte() {
    let payload = mid_progress_state().snapshot().to_retail_payload();
    let decoded = StateSnapshot::from_retail_payload(&payload).unwrap();
    assert_eq!(decoded.to_retail_payload(), payload);
}

#[test]
fn retail_slot_round_trips_the_whole_snapshot_and_location() {
    let original = mid_progress_state();
    let save = RetailSave {
        snapshot: original.snapshot(),
        location: RetailLocation {
            world_index: 1,
            map_index_2: 0xFFFF,
            map_index: 0x13,
            char_x: 48 * 16,
            char_y: 18 * 16,
        },
    };
    let slot = RetailSlot::encode(&save, 1).unwrap();
    assert_eq!(slot.as_bytes().len(), RETAIL_SLOT_FILE_BYTES);
    assert_eq!(slot.as_bytes()[0], 0, "MOVEP even byte is a hole");
    assert_eq!(slot.as_bytes()[RETAIL_HEADER_PHYSICAL_BYTES], 0);
    // The Y word is row 17 (`$0110`), the object Y of standing row 18.
    assert_eq!(slot.checksum(1).unwrap(), 0x8B54);

    let loaded = RetailSlot::from_bytes(slot.as_bytes(), 1)
        .unwrap()
        .decode()
        .unwrap();
    assert_eq!(loaded, save);
    assert_eq!(GameState::from_snapshot(&loaded.snapshot), original);
}

#[test]
fn checksum_rejects_a_corrupted_payload_byte() {
    let save = RetailSave {
        snapshot: mid_progress_state().snapshot(),
        location: RetailLocation::default(),
    };
    let slot = RetailSlot::encode(&save, 0).unwrap();
    let mut bytes = *slot.as_bytes();
    bytes[RETAIL_HEADER_PHYSICAL_BYTES + 1 + 2 * INVENTORY_OFFSET] ^= 1;
    assert!(matches!(
        RetailSlot::from_bytes(&bytes, 0),
        Err(SaveError::ChecksumMismatch { slot: 0, .. })
    ));
}

#[test]
fn the_saved_party_bridge_round_trips_in_the_native_header() {
    let save = RetailSave {
        snapshot: mid_progress_state().snapshot(),
        location: RetailLocation::default(),
    };
    let bridge = [
        Some(CharId(0)),
        Some(CharId(1)),
        Some(CharId(2)),
        None,
        None,
    ];
    let encoded = RetailSlot::encode(&save, 0)
        .unwrap()
        .with_saved_party_slots(Some(bridge));
    assert_eq!(encoded.saved_party_slots(), Some(bridge));
    // The payload and its checksum are untouched.
    assert_eq!(
        RetailSlot::from_bytes(encoded.as_bytes(), 0)
            .unwrap()
            .decode()
            .unwrap(),
        save
    );
    // The exact layout: `P`, `S`, the five slots at the interleaved stride,
    // and the complement of their sum.
    let offset = RUST_SAVED_PARTY_OFFSET * 2 + 1;
    assert_eq!(&encoded.as_bytes()[offset..offset + 2], b"P\0");
    assert_eq!(encoded.as_bytes()[offset + 2], b'S');
    let slots: Vec<u8> = (0..5)
        .map(|index| encoded.as_bytes()[offset + 4 + index * 2])
        .collect();
    assert_eq!(slots, vec![0, 1, 2, 0xFF, 0xFF]);
    let sum = slots.iter().fold(0_u8, |sum, byte| sum.wrapping_add(*byte));
    assert_eq!(encoded.as_bytes()[offset + 14], !sum);
    // It coexists with the dungeon exit just before it.
    let both = RetailSlot::encode(&save, 0)
        .unwrap()
        .with_dungeon_exit(7)
        .with_saved_party_slots(Some(bridge));
    assert_eq!(both.dungeon_exit(), Some(7));
    assert_eq!(both.saved_party_slots(), Some(bridge));
    // No bridge pending: nothing is written.
    let plain = RetailSlot::encode(&save, 0)
        .unwrap()
        .with_saved_party_slots(None);
    assert_eq!(plain.saved_party_slots(), None);
    assert_eq!(plain.as_bytes()[offset], 0);
    // An all-empty bridge writes nothing and reads None, so the writer
    // never produces a field the reader refuses.
    let empty = RetailSlot::encode(&save, 0)
        .unwrap()
        .with_saved_party_slots(Some([None; 5]));
    assert_eq!(empty.as_bytes()[offset], 0);
    assert_eq!(empty.saved_party_slots(), None);
    // A retail save's zeroed header has no marker: None.
    let mut retail = encoded.as_bytes().to_vec();
    retail[offset..=offset + 14].fill(0);
    assert_eq!(
        RetailSlot::from_bytes(&retail, 0)
            .unwrap()
            .saved_party_slots(),
        None
    );
    // A damaged bridge is refused rather than guessed.
    let mut damaged = encoded.as_bytes().to_vec();
    damaged[offset + 4] ^= 0xFF;
    let damaged = RetailSlot::from_bytes(&damaged, 0).unwrap();
    assert_eq!(damaged.saved_party_slots(), None);
}

#[test]
fn the_cleared_game_flag_round_trips_at_sram_200035() {
    let save = RetailSave {
        snapshot: mid_progress_state().snapshot(),
        location: RetailLocation::default(),
    };
    let clear = RetailSlot::encode(&save, 0).unwrap().mark_game_cleared();
    assert_eq!(clear.as_bytes()[2 * GAME_CLEARED_OFFSET + 1], 1);
    assert!(clear.game_cleared());
    // The payload and its checksum are untouched: a retail reader still
    // validates the slot, and the flag rides in the common header.
    let decoded = RetailSlot::from_bytes(clear.as_bytes(), 0).unwrap();
    assert!(decoded.game_cleared());
    assert_eq!(decoded.decode().unwrap(), save);
    let uncleared = RetailSlot::encode(&save, 0).unwrap();
    assert!(!uncleared.game_cleared());
    assert_eq!(uncleared.as_bytes()[2 * GAME_CLEARED_OFFSET + 1], 0);
    // Sticky: marking never clears an already-set byte.
    assert!(
        uncleared
            .mark_game_cleared()
            .mark_game_cleared()
            .game_cleared()
    );
    assert!(RetailSlot::cleared_in_bytes(clear.as_bytes()));
}

#[test]
fn a_zero_stats_seat_survives_through_the_rust_occupancy_extension() {
    let mut state = GameState::new();
    state
        .roster_mut()
        .seat(
            CharId(4),
            Stats {
                name_bytes: [0; 6],
                profession: 0,
                level: 0,
                experience: 0,
                curr_hp: 0,
                max_hp: 0,
                curr_tp: 0,
                max_tp: 0,
                status: 0,
                strength: StatTriple::default(),
                mental: StatTriple::default(),
                agility: StatTriple::default(),
                dexterity: StatTriple::default(),
                attack: StatPair::default(),
                defence: StatPair::default(),
                mental_defence: StatPair::default(),
                element_props: [0; 14],
                element_shadow: [0; 14],
                weapon_elements: [0; 2],
                equipment: [0; 4],
                techniques: [0; 16],
                skills: [0; 8],
                curr_skill_uses: [0; 8],
                max_skill_uses: [0; 8],
                physical_prop_save: 0,
                enemy_id: 0,
                gain_exp_flag: false,
            },
        )
        .unwrap();
    let save = RetailSave {
        snapshot: state.snapshot(),
        location: RetailLocation::default(),
    };
    let slot = RetailSlot::encode(&save, 0).unwrap();
    let loaded = RetailSlot::from_bytes(slot.as_bytes(), 0)
        .unwrap()
        .decode()
        .unwrap();
    assert_eq!(
        loaded.snapshot.characters[4],
        Some(Stats {
            name_bytes: [0; 6],
            profession: 0,
            level: 0,
            experience: 0,
            curr_hp: 0,
            max_hp: 0,
            curr_tp: 0,
            max_tp: 0,
            status: 0,
            strength: StatTriple::default(),
            mental: StatTriple::default(),
            agility: StatTriple::default(),
            dexterity: StatTriple::default(),
            attack: StatPair::default(),
            defence: StatPair::default(),
            mental_defence: StatPair::default(),
            element_props: [0; 14],
            element_shadow: [0; 14],
            weapon_elements: [0; 2],
            equipment: [0; 4],
            techniques: [0; 16],
            skills: [0; 8],
            curr_skill_uses: [0; 8],
            max_skill_uses: [0; 8],
            physical_prop_save: 0,
            enemy_id: 0,
            gain_exp_flag: false,
        })
    );
}

/// Post-1.0 save compatibility guard: pins the v1.0.0/v1.0.1 slot header and
/// payload layout so future work can never break reading a player's 1.0 save.
/// Any future native extension must live in `$F030..$F0FF` and default cleanly
/// when zero.
#[test]
fn v1_0_save_header_and_payload_remain_loadable_with_zeroed_future_header() {
    let save = RetailSave {
        snapshot: mid_progress_state().snapshot(),
        location: RetailLocation {
            world_index: 0,
            map_index_2: 0x010,
            map_index: 0x013,
            char_x: 38 * 16,
            char_y: 17 * 16,
        },
    };
    let encoded = RetailSlot::encode(&save, 0)
        .unwrap()
        .with_dungeon_exit(3)
        .with_saved_party_slots(Some([Some(CharId(0)), Some(CharId(1)), None, None, None]))
        .mark_game_cleared();
    let mut bytes = encoded.as_bytes().to_vec();
    assert_eq!(bytes.len(), RETAIL_SLOT_FILE_BYTES);

    // Every unused header byte past the v1.0 markers (`$F030..$F0FF`) is zero
    // in a v1.0.0/v1.0.1 save; explicitly zeroing them must still decode cleanly.
    bytes[2 * 0x30..0x200].fill(0);

    let reloaded = RetailSlot::from_bytes(&bytes, 0).expect("v1.0 save must remain valid");
    assert!(reloaded.game_cleared());
    assert_eq!(reloaded.dungeon_exit(), Some(3));
    assert_eq!(
        reloaded.saved_party_slots(),
        Some([Some(CharId(0)), Some(CharId(1)), None, None, None])
    );
    assert_eq!(reloaded.decode().unwrap(), save);
}

#[test]
fn random_cartridge_header_garbage_does_not_falsely_trigger_legacy_standing_y() {
    let mut header = [0_u8; RETAIL_HEADER_LOGICAL_BYTES];

    // All-zero header (clean retail InitSRAM): not native metadata.
    assert!(!legacy_standing_y(&header));

    // Random garbage across $F020..$F02D must NOT trigger legacy_standing_y.
    header[RUST_ROSTER_MASK_OFFSET..RUST_STANDING_Y_OFFSET].copy_from_slice(&[
        0xFF, 0xFF, 0xAA, 0x55, 0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC, 0xDE, 0xF0, 0x01, 0x02,
    ]);
    assert!(!legacy_standing_y(&header));

    // Valid-looking 11-bit mask paired with stray garbage in $F022..$F02D must NOT trigger.
    header = [0_u8; RETAIL_HEADER_LOGICAL_BYTES];
    write_u16(&mut header, RUST_ROSTER_MASK_OFFSET, 0b0000_0000_0011);
    header[RUST_DUNGEON_EXIT_OFFSET + 3] = 0x42;
    assert!(!legacy_standing_y(&header));

    // Out-of-range roster mask bits (bit 11..15 set) must NOT trigger.
    header = [0_u8; RETAIL_HEADER_LOGICAL_BYTES];
    write_u16(&mut header, RUST_ROSTER_MASK_OFFSET, 1 << 11);
    assert!(!legacy_standing_y(&header));

    // Damaged TR marker (wrong complement) must NOT trigger.
    header = [0_u8; RETAIL_HEADER_LOGICAL_BYTES];
    header[RUST_DUNGEON_EXIT_OFFSET..RUST_DUNGEON_EXIT_OFFSET + 4]
        .copy_from_slice(&[b'T', b'R', 3, 3]);
    assert!(!legacy_standing_y(&header));

    // Damaged PS marker (bad checksum) must NOT trigger.
    header = [0_u8; RETAIL_HEADER_LOGICAL_BYTES];
    header[RUST_SAVED_PARTY_OFFSET..RUST_SAVED_PARTY_OFFSET + 8]
        .copy_from_slice(&[b'P', b'S', 0, 1, 0xFF, 0xFF, 0xFF, 0x00]);
    assert!(!legacy_standing_y(&header));

    // Genuine pre-SY native save with only an 11-bit roster mask DOES trigger.
    header = [0_u8; RETAIL_HEADER_LOGICAL_BYTES];
    write_u16(
        &mut header,
        RUST_ROSTER_MASK_OFFSET,
        0b000_0111_1111_1111 & 0x0013,
    );
    assert!(legacy_standing_y(&header));

    // Genuine pre-SY native save with valid TR exit DOES trigger (even with 0 mask).
    header = [0_u8; RETAIL_HEADER_LOGICAL_BYTES];
    header[RUST_DUNGEON_EXIT_OFFSET..RUST_DUNGEON_EXIT_OFFSET + 4]
        .copy_from_slice(&[b'T', b'R', 5, !5_u8]);
    assert!(legacy_standing_y(&header));

    // Genuine pre-SY native save with valid PS bridge DOES trigger (even with 0 mask).
    header = [0_u8; RETAIL_HEADER_LOGICAL_BYTES];
    let slots = [0_u8, 1, 0xFF, 0xFF, 0xFF];
    let sum = slots.iter().fold(0_u8, |acc, &b| acc.wrapping_add(b));
    header[RUST_SAVED_PARTY_OFFSET] = b'P';
    header[RUST_SAVED_PARTY_OFFSET + 1] = b'S';
    header[RUST_SAVED_PARTY_OFFSET + 2..RUST_SAVED_PARTY_OFFSET + 7].copy_from_slice(&slots);
    header[RUST_SAVED_PARTY_OFFSET + 7] = !sum;
    assert!(legacy_standing_y(&header));

    // With SY marker present, never legacy.
    header[RUST_STANDING_Y_OFFSET..RUST_STANDING_Y_OFFSET + 2].copy_from_slice(STANDING_Y_MARKER);
    assert!(!legacy_standing_y(&header));
}
