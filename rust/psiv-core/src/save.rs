//! Retail SRAM serialization for the persistent game state.
//!
//! The cartridge does not write a compact save format. `TransferToSRAM`
//! copies the logical range `$F100..$FB00` (2560 bytes) into one of three
//! interleaved SRAM blocks, and stores a wrapping byte sum in the common
//! header. This module keeps that layout on disk so the runtime can use the
//! same bytes for a save slot without teaching the game core about files.
//!
//! A disk slot is a self-contained retail-shaped slice: the 0x100-byte
//! logical header interleaved into 0x200 physical bytes, followed by one
//! 0xA00-byte logical payload interleaved into its 0x1400-byte retail block.
//! The common physical SRAM device is therefore represented by three files,
//! rather than by one shared 0x4000-byte device. The remaining file-level
//! divergence is recorded in `docs/camp/SAVE_FORMAT.md`.

use core::fmt;

use crate::battle::{StatPair, StatTriple, Stats};
use crate::{
    CharId, INVENTORY_SLOTS, MacroCommand, MacroRecord, PARTY_SLOTS, StateSnapshot,
    VEHICLE_RECORD_BYTES, VehicleRecord,
};

mod native;

/// The number of save files exposed by the retail title and save menu.
pub const RETAIL_SLOT_COUNT: usize = 3;
/// Logical bytes in the SRAM header at `$F000..$F100`.
pub const RETAIL_HEADER_LOGICAL_BYTES: usize = 0x100;
/// Physical bytes occupied by the interleaved SRAM header.
pub const RETAIL_HEADER_PHYSICAL_BYTES: usize = 0x200;
/// Logical payload bytes copied from `$F100` through `$FB00`.
pub const RETAIL_PAYLOAD_BYTES: usize = 0xA00;
/// Physical stride reserved for one interleaved retail payload block.
pub const RETAIL_SLOT_STRIDE_BYTES: usize = 0x1400;
/// Physical bytes in one self-contained disk slot.
pub const RETAIL_SLOT_FILE_BYTES: usize = RETAIL_HEADER_PHYSICAL_BYTES + RETAIL_SLOT_STRIDE_BYTES;

const SIGNATURE_OFFSET: usize = 0x02;
const SAVE_SLOT_OFFSET: usize = 0x12;
const CHECKSUM_OFFSET: usize = 0x14;
/// `Game_Cleared_Flag` in the common header, logical `$F01A` (physical
/// `$200035`): `Cutscene_Ending` sets it after its final Start gate
/// (`ps4.asm:159093-159099`). The checksum covers the payload only, so this
/// byte is outside it, as retail's own `HW_Write_Mode` write is.
const GAME_CLEARED_OFFSET: usize = 0x1A;
// This is outside every retail header field currently addressed by the ROM.
// It carries occupancy for the Rust snapshot's Option<Stats> seats.
const RUST_ROSTER_MASK_OFFSET: usize = 0x20;
// A native-only marker and complemented byte in unused common-header space.
// The cartridge never saves ED51; native restart preserves inherited exits.
const RUST_DUNGEON_EXIT_OFFSET: usize = 0x22;
// The transient `Saved_Char_ID_Mem_1..5` bridge (`$FFFFED54..58`) a sleep
// scene parks the party in. Retail keeps it in work RAM, which the boot code
// clears (`ClrRAMLoop`, ps4.asm:240-242), so a SAVE taken between the Elsydeon
// cave (or Anger Tower top) scenes and a power-cycle CONTINUE restore a
// corrupt party. This native header field carries the five slots with the
// save; `None` writes nothing, so every other save keeps the retail zeroes.
// The field starts after the dungeon exit's `$F022..$F025`.
const RUST_SAVED_PARTY_OFFSET: usize = 0x26;
// `SY`: this slot's `$F408` word is retail's object Y, one row above the
// standing cell. Native slots written before the marker (#129) stored the
// standing row times 16; each carries some native metadata in `$F020..$F02D`
// (the roster mask, the `TR` exit or the `PS` bridge), which a cartridge
// image never does (`InitSRAM` zeroes the header, ps4.asm:134737).
// The field starts after the saved-party bridge's `$F026..$F02D`.
const RUST_STANDING_Y_OFFSET: usize = 0x2E;
const STANDING_Y_MARKER: &[u8; 2] = b"SY";
/// The pixels between the standing row and the leader object's `curr_y_pos`:
/// an object stands on the cell one row below its own Y (`start_cell`).
const STANDING_ROW_PIXELS: u16 = 16;
const LOCATION_WORLD_OFFSET: usize = 0x300;
const LOCATION_MAP_2_OFFSET: usize = 0x302;
const LOCATION_MAP_OFFSET: usize = 0x304;
const LOCATION_X_OFFSET: usize = 0x306;
const LOCATION_Y_OFFSET: usize = 0x308;
const PARTY_OFFSET: usize = 0x30A;
const INVENTORY_OFFSET: usize = 0x310;
const MONEY_OFFSET: usize = 0x338;
const VEHICLE_INDEX_OFFSET: usize = 0x33C;
const BUTTON_MAPPINGS_INDEX_OFFSET: usize = 0x33E;
const MESSAGE_SPEED_OFFSET: usize = 0x340;
const BATTLE_SPEED_OFFSET: usize = 0x342;
const MACRO_OFFSET: usize = 0x344;
const MACRO_RECORD_BYTES: usize = 0x14;
const CHARACTER_OFFSET: usize = 0x400;
const CHARACTER_STRIDE: usize = 0x80;
const CHARACTER_RECORD_BYTES: usize = 0x80;
const VEHICLE_OFFSET: usize = 0x980;
const SIGNATURE: &[u8; 15] = b"PHANTASY STAR 4";

/// The location fields the retail load path restores before entering the
/// field. X is the pixel word at `$F406`.
///
/// Y is the leader's *standing* row times 16, the runtime's convention. The
/// cartridge stores the object's `curr_y_pos` at `$F408` (`SaveGame`,
/// ps4.asm:119576-119577), which is one row less, and its loader turns that
/// word back into a start row (`loc_53546`, ps4.asm:110808-110814). The codec
/// is the one place the two meet: it writes `char_y - 16` and reads `+ 16`,
/// so a native slot's payload and a cartridge image agree byte for byte.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RetailLocation {
    /// `$F400`, the world/planet index.
    pub world_index: u16,
    /// `$F402`, the secondary field-map index.
    pub map_index_2: u16,
    /// `$F404`, the primary field-map index.
    pub map_index: u16,
    /// `$F406`, the saved leader x position in pixels.
    pub char_x: u16,
    /// The leader's standing row times 16: `$F408` plus 16 (see above).
    pub char_y: u16,
}

/// A snapshot plus the retail location needed to boot it into the field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetailSave {
    /// Persistent flags, inventory, roster, party and money.
    pub snapshot: StateSnapshot,
    /// Map and leader position restored by the title continue path.
    pub location: RetailLocation,
}

/// A malformed or corrupt retail-shaped save slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveError {
    /// A slot index is outside the three visible retail slots.
    InvalidSlot {
        /// The requested zero-based slot.
        slot: usize,
        /// The number of supported slots.
        slots: usize,
    },
    /// A byte slice is not the expected retail-shaped length.
    InvalidLength {
        /// The required byte count.
        expected: usize,
        /// The received byte count.
        actual: usize,
    },
    /// The common SRAM signature is not `PHANTASY STAR 4`.
    InvalidSignature,
    /// The payload sum does not match the header's stored word.
    ChecksumMismatch {
        /// The slot whose checksum failed.
        slot: usize,
        /// The checksum stored in the interleaved header.
        expected: u16,
        /// The checksum calculated from `$F100..$FB00`.
        actual: u16,
    },
}

impl fmt::Display for SaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SaveError::InvalidSlot { slot, slots } => {
                write!(f, "save slot {slot} is outside 0..{slots}")
            }
            SaveError::InvalidLength { expected, actual } => {
                write!(f, "save slot has {actual} bytes; expected {expected}")
            }
            SaveError::InvalidSignature => write!(f, "save slot signature is not PHANTASY STAR 4"),
            SaveError::ChecksumMismatch {
                slot,
                expected,
                actual,
            } => write!(
                f,
                "save slot {slot} checksum is {actual:#06x}; header says {expected:#06x}"
            ),
        }
    }
}

impl std::error::Error for SaveError {}

/// A validated, retail-interleaved slot file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetailSlot {
    bytes: [u8; RETAIL_SLOT_FILE_BYTES],
}

impl RetailSlot {
    /// Encodes a save into the selected retail slot shape.
    pub fn encode(save: &RetailSave, slot: usize) -> Result<RetailSlot, SaveError> {
        validate_slot(slot)?;
        let mut payload = save.snapshot.to_retail_payload();
        write_u16(
            &mut payload,
            LOCATION_WORLD_OFFSET,
            save.location.world_index,
        );
        write_u16(
            &mut payload,
            LOCATION_MAP_2_OFFSET,
            save.location.map_index_2,
        );
        write_u16(&mut payload, LOCATION_MAP_OFFSET, save.location.map_index);
        write_u16(&mut payload, LOCATION_X_OFFSET, save.location.char_x);
        write_u16(
            &mut payload,
            LOCATION_Y_OFFSET,
            save.location.char_y.wrapping_sub(STANDING_ROW_PIXELS),
        );

        let mut header = [0; RETAIL_HEADER_LOGICAL_BYTES];
        header[SIGNATURE_OFFSET..SIGNATURE_OFFSET + SIGNATURE.len()].copy_from_slice(SIGNATURE);
        write_u16(&mut header, SAVE_SLOT_OFFSET, slot as u16);
        write_u16(
            &mut header,
            CHECKSUM_OFFSET + slot * 2,
            payload_checksum(&payload),
        );
        write_u16(
            &mut header,
            RUST_ROSTER_MASK_OFFSET,
            save.snapshot.occupancy_mask(),
        );
        header[RUST_STANDING_Y_OFFSET..RUST_STANDING_Y_OFFSET + 2]
            .copy_from_slice(STANDING_Y_MARKER);

        let mut bytes = [0; RETAIL_SLOT_FILE_BYTES];
        interleave(&header, &mut bytes[..RETAIL_HEADER_PHYSICAL_BYTES]);
        interleave(
            &payload,
            &mut bytes[RETAIL_HEADER_PHYSICAL_BYTES..RETAIL_SLOT_FILE_BYTES],
        );
        Ok(RetailSlot { bytes })
    }

    /// Validates a disk slot's length, signature and retail checksum.
    pub fn from_bytes(bytes: &[u8], slot: usize) -> Result<RetailSlot, SaveError> {
        validate_slot(slot)?;
        if bytes.len() != RETAIL_SLOT_FILE_BYTES {
            return Err(SaveError::InvalidLength {
                expected: RETAIL_SLOT_FILE_BYTES,
                actual: bytes.len(),
            });
        }
        let mut owned = [0; RETAIL_SLOT_FILE_BYTES];
        owned.copy_from_slice(bytes);
        let header =
            deinterleave::<RETAIL_HEADER_LOGICAL_BYTES>(&owned[..RETAIL_HEADER_PHYSICAL_BYTES]);
        if &header[SIGNATURE_OFFSET..SIGNATURE_OFFSET + SIGNATURE.len()] != SIGNATURE {
            return Err(SaveError::InvalidSignature);
        }
        let payload = deinterleave::<RETAIL_PAYLOAD_BYTES>(
            &owned[RETAIL_HEADER_PHYSICAL_BYTES..RETAIL_SLOT_FILE_BYTES],
        );
        let expected = read_u16(&header, CHECKSUM_OFFSET + slot * 2);
        let actual = payload_checksum(&payload);
        if expected != actual {
            return Err(SaveError::ChecksumMismatch {
                slot,
                expected,
                actual,
            });
        }
        Ok(RetailSlot { bytes: owned })
    }

    /// Validates a staged slot image before promoting it during recovery:
    /// accepts either a valid active slot ([`Self::from_bytes`]) or a
    /// legitimately erased slot (exact length, valid retail signature header,
    /// all-zero physical payload).
    pub fn validate_staged_image(bytes: &[u8], slot: usize) -> Result<(), SaveError> {
        match Self::from_bytes(bytes, slot) {
            Ok(_) => Ok(()),
            Err(SaveError::ChecksumMismatch { .. })
                if bytes[RETAIL_HEADER_PHYSICAL_BYTES..]
                    .iter()
                    .all(|&b| b == 0) =>
            {
                Ok(())
            }
            Err(err) => Err(err),
        }
    }

    /// Applies the retail title's per-slot erase operation to a raw slot file.
    ///
    /// `Title_EraseOption` calls `loc_64DC0`, which zeros the selected
    /// `$200200 + slot * $1400` physical payload block. It does not rewrite
    /// the common header, signature, or checksum table; validation notices the
    /// stale checksum on the next title pass.
    pub fn erase_physical_payload(bytes: &[u8], slot: usize) -> Result<RetailSlot, SaveError> {
        validate_slot(slot)?;
        if bytes.len() != RETAIL_SLOT_FILE_BYTES {
            return Err(SaveError::InvalidLength {
                expected: RETAIL_SLOT_FILE_BYTES,
                actual: bytes.len(),
            });
        }
        let mut owned = [0; RETAIL_SLOT_FILE_BYTES];
        owned.copy_from_slice(bytes);
        owned[RETAIL_HEADER_PHYSICAL_BYTES..].fill(0);
        Ok(RetailSlot { bytes: owned })
    }

    /// Returns the exact physical bytes represented by this slot file.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; RETAIL_SLOT_FILE_BYTES] {
        &self.bytes
    }

    /// Returns the checksum recorded in this slot's header.
    pub fn checksum(&self, slot: usize) -> Result<u16, SaveError> {
        validate_slot(slot)?;
        let header = deinterleave::<RETAIL_HEADER_LOGICAL_BYTES>(
            &self.bytes[..RETAIL_HEADER_PHYSICAL_BYTES],
        );
        Ok(read_u16(&header, CHECKSUM_OFFSET + slot * 2))
    }

    /// The logical common header, `$F000..$F100`.
    #[must_use]
    pub fn logical_header(&self) -> [u8; RETAIL_HEADER_LOGICAL_BYTES] {
        deinterleave(&self.bytes[..RETAIL_HEADER_PHYSICAL_BYTES])
    }

    /// The logical payload, `$F100..$FB00`.
    #[must_use]
    pub fn logical_payload(&self) -> [u8; RETAIL_PAYLOAD_BYTES] {
        deinterleave(&self.bytes[RETAIL_HEADER_PHYSICAL_BYTES..RETAIL_SLOT_FILE_BYTES])
    }

    /// The native roster mask at `$F020` as stored: zero on a cartridge
    /// image, whose header has no such field.
    #[must_use]
    pub fn roster_mask(&self) -> u16 {
        read_u16(&self.logical_header(), RUST_ROSTER_MASK_OFFSET)
    }

    /// Whether the header carries the `SY` marker: the `$F408` word is
    /// retail's object Y.
    #[must_use]
    pub fn has_standing_y_marker(&self) -> bool {
        has_standing_y_marker(&self.logical_header())
    }

    /// Whether any native header metadata a slot writer adds before the `SY`
    /// field is present (`$F020..$F02D`: the roster mask, the `TR` exit, the
    /// `PS` bridge). A cartridge image has none: `InitSRAM` zeroes the
    /// header (ps4.asm:134737).
    #[must_use]
    pub fn has_native_metadata(&self) -> bool {
        has_native_metadata(&self.logical_header())
    }

    /// Decodes the validated slot into game state and a boot location.
    pub fn decode(&self) -> Result<RetailSave, SaveError> {
        let header = self.logical_header();
        let payload = self.logical_payload();
        // A cartridge image has no roster mask (its header is zero there):
        // it seats every character record that is not all zero, as
        // `from_retail_payload` does. Every native slot seats its leader.
        let roster_mask = read_u16(&header, RUST_ROSTER_MASK_OFFSET);
        let snapshot = snapshot_from_payload(&payload, (roster_mask != 0).then_some(roster_mask));
        let saved_y = read_u16(&payload, LOCATION_Y_OFFSET);
        let char_y = if legacy_standing_y(&header) {
            saved_y
        } else {
            saved_y.wrapping_add(STANDING_ROW_PIXELS)
        };
        Ok(RetailSave {
            snapshot,
            location: RetailLocation {
                world_index: read_u16(&payload, LOCATION_WORLD_OFFSET),
                map_index_2: read_u16(&payload, LOCATION_MAP_2_OFFSET),
                map_index: read_u16(&payload, LOCATION_MAP_OFFSET),
                char_x: read_u16(&payload, LOCATION_X_OFFSET),
                char_y,
            },
        })
    }
}

impl StateSnapshot {
    /// The native roster mask the slot writer stores at `$F020`: bit `n` set
    /// for each seated character record `n`.
    #[must_use]
    pub fn occupancy_mask(&self) -> u16 {
        self.characters
            .iter()
            .enumerate()
            .fold(0_u16, |mask, (index, character)| {
                mask | u16::from(character.is_some()) << index
            })
    }

    /// Serializes the state into the exact logical `$F100..$FB00` payload.
    ///
    /// All modeled retail state is written at its retail offset. The remaining
    /// bytes in a character record are the four-byte tail the disassembly never
    /// addresses and stay zero, as retail's character initializer leaves them.
    #[must_use]
    pub fn to_retail_payload(&self) -> [u8; RETAIL_PAYLOAD_BYTES] {
        encode_snapshot(self)
    }

    /// Parses a logical retail payload, treating an all-zero character record
    /// as an unseated roster slot. `RetailSlot::decode` uses its Rust-only
    /// occupancy mask so even an intentionally all-zero `Stats` survives.
    pub fn from_retail_payload(payload: &[u8]) -> Result<StateSnapshot, SaveError> {
        if payload.len() != RETAIL_PAYLOAD_BYTES {
            return Err(SaveError::InvalidLength {
                expected: RETAIL_PAYLOAD_BYTES,
                actual: payload.len(),
            });
        }
        let mut owned = [0; RETAIL_PAYLOAD_BYTES];
        owned.copy_from_slice(payload);
        Ok(snapshot_from_payload(&owned, None))
    }
}

fn encode_snapshot(snapshot: &StateSnapshot) -> [u8; RETAIL_PAYLOAD_BYTES] {
    let mut payload = [0; RETAIL_PAYLOAD_BYTES];
    payload[..snapshot.event_flags.len()].copy_from_slice(&snapshot.event_flags);
    let temp_end = 0x40 + snapshot.temp_flags.len();
    payload[0x40..temp_end].copy_from_slice(&snapshot.temp_flags);
    let town_end = 0x60 + snapshot.town_flags.len();
    payload[0x60..town_end].copy_from_slice(&snapshot.town_flags);
    payload[PARTY_OFFSET..PARTY_OFFSET + PARTY_SLOTS].copy_from_slice(&snapshot.party);
    payload[INVENTORY_OFFSET..INVENTORY_OFFSET + INVENTORY_SLOTS]
        .copy_from_slice(&snapshot.inventory);
    write_u32(&mut payload, MONEY_OFFSET, snapshot.money);
    write_u16(&mut payload, VEHICLE_INDEX_OFFSET, snapshot.vehicle_index);
    write_u16(
        &mut payload,
        BUTTON_MAPPINGS_INDEX_OFFSET,
        snapshot.button_mappings_index,
    );
    write_u16(&mut payload, MESSAGE_SPEED_OFFSET, snapshot.message_speed);
    write_u16(&mut payload, BATTLE_SPEED_OFFSET, snapshot.battle_speed);
    for (index, record) in snapshot.macros.iter().enumerate() {
        encode_macro(
            record,
            &mut payload[MACRO_OFFSET + index * MACRO_RECORD_BYTES
                ..MACRO_OFFSET + (index + 1) * MACRO_RECORD_BYTES],
        );
    }
    for (index, character) in snapshot.characters.iter().enumerate() {
        if let Some(character) = character {
            encode_stats(
                character,
                &mut payload[CHARACTER_OFFSET + index * CHARACTER_STRIDE
                    ..CHARACTER_OFFSET + index * CHARACTER_STRIDE + CHARACTER_RECORD_BYTES],
            );
        }
    }
    for (index, vehicle) in snapshot.vehicles.iter().enumerate() {
        encode_vehicle(
            vehicle,
            &mut payload[VEHICLE_OFFSET + index * VEHICLE_RECORD_BYTES
                ..VEHICLE_OFFSET + (index + 1) * VEHICLE_RECORD_BYTES],
        );
    }
    payload
}

fn snapshot_from_payload(
    payload: &[u8; RETAIL_PAYLOAD_BYTES],
    roster_mask: Option<u16>,
) -> StateSnapshot {
    let mut event_flags = [0; 64];
    event_flags.copy_from_slice(&payload[..64]);
    let mut temp_flags = [0; 32];
    temp_flags.copy_from_slice(&payload[0x40..0x60]);
    let mut town_flags = [0; 16];
    town_flags.copy_from_slice(&payload[0x60..0x70]);
    let mut party = [0; PARTY_SLOTS];
    party.copy_from_slice(&payload[PARTY_OFFSET..PARTY_OFFSET + PARTY_SLOTS]);
    let mut inventory = [0; INVENTORY_SLOTS];
    inventory.copy_from_slice(&payload[INVENTORY_OFFSET..INVENTORY_OFFSET + INVENTORY_SLOTS]);
    let macros = core::array::from_fn(|index| {
        let start = MACRO_OFFSET + index * MACRO_RECORD_BYTES;
        decode_macro(&payload[start..start + MACRO_RECORD_BYTES])
    });
    let vehicles = core::array::from_fn(|index| {
        let start = VEHICLE_OFFSET + index * VEHICLE_RECORD_BYTES;
        decode_vehicle(&payload[start..start + VEHICLE_RECORD_BYTES])
    });
    let characters = core::array::from_fn(|index| {
        let start = CHARACTER_OFFSET + index * CHARACTER_STRIDE;
        let bytes = &payload[start..start + CHARACTER_RECORD_BYTES];
        let occupied = roster_mask.map_or_else(
            || bytes.iter().any(|byte| *byte != 0),
            |mask| mask & (1 << index) != 0,
        );
        occupied.then(|| decode_stats(bytes))
    });
    StateSnapshot {
        event_flags,
        temp_flags,
        characters,
        inventory,
        town_flags,
        party,
        money: read_u32(payload, MONEY_OFFSET),
        vehicle_index: read_u16(payload, VEHICLE_INDEX_OFFSET),
        button_mappings_index: read_u16(payload, BUTTON_MAPPINGS_INDEX_OFFSET),
        message_speed: read_u16(payload, MESSAGE_SPEED_OFFSET),
        battle_speed: read_u16(payload, BATTLE_SPEED_OFFSET),
        macros,
        vehicles,
    }
}

fn read_array<const N: usize>(slice: &[u8]) -> [u8; N] {
    slice.try_into().expect("fixed SRAM field slice")
}

/// Generates paired big-endian SRAM encoders and decoders from a single literal
/// offset table so field byte positions stay in lockstep.
macro_rules! codec {
    ($encode:ident, $decode:ident, $ty:ident { $($body:tt)* }) => {
        fn $encode(value: &$ty, bytes: &mut [u8]) {
            codec!(@enc value, bytes; $($body)*);
        }
        fn $decode(bytes: &[u8]) -> $ty {
            codec!(@dec bytes, $ty, []; $($body)*)
        }
    };
    (@enc $value:expr, $bytes:expr;) => {};
    (@enc $value:expr, $bytes:expr; bytes $start:literal..$end:literal => $field:ident, $($rest:tt)*) => {
        $bytes[$start..$end].copy_from_slice(&$value.$field);
        codec!(@enc $value, $bytes; $($rest)*);
    };
    (@enc $value:expr, $bytes:expr; u8 $off:literal => $field:ident, $($rest:tt)*) => {
        $bytes[$off] = $value.$field;
        codec!(@enc $value, $bytes; $($rest)*);
    };
    (@enc $value:expr, $bytes:expr; bool $off:literal => $field:ident, $($rest:tt)*) => {
        $bytes[$off] = u8::from($value.$field);
        codec!(@enc $value, $bytes; $($rest)*);
    };
    (@enc $value:expr, $bytes:expr; u16 $off:literal => $field:ident, $($rest:tt)*) => {
        write_u16($bytes, $off, $value.$field);
        codec!(@enc $value, $bytes; $($rest)*);
    };
    (@enc $value:expr, $bytes:expr; u32 $off:literal => $field:ident, $($rest:tt)*) => {
        write_u32($bytes, $off, $value.$field);
        codec!(@enc $value, $bytes; $($rest)*);
    };
    (@enc $value:expr, $bytes:expr; triple $off:literal => $field:ident, $($rest:tt)*) => {
        encode_triple($bytes, $off, $value.$field);
        codec!(@enc $value, $bytes; $($rest)*);
    };
    (@enc $value:expr, $bytes:expr; pair $off:literal => $field:ident, $($rest:tt)*) => {
        encode_pair($bytes, $off, $value.$field);
        codec!(@enc $value, $bytes; $($rest)*);
    };
    (@enc $value:expr, $bytes:expr; interleaved_u8 $off:literal => ($even:ident, $odd:ident), $($rest:tt)*) => {
        for (index, (&e, &o)) in $value.$even.iter().zip($value.$odd.iter()).enumerate() {
            $bytes[$off + index * 2] = e;
            $bytes[$off + 1 + index * 2] = o;
        }
        codec!(@enc $value, $bytes; $($rest)*);
    };
    (@enc $value:expr, $bytes:expr; default $field:ident = $expr:expr, $($rest:tt)*) => {
        codec!(@enc $value, $bytes; $($rest)*);
    };
    (@dec $bytes:expr, $ty:ident, [$($inits:tt)*];) => {
        $ty { $($inits)* }
    };
    (@dec $bytes:expr, $ty:ident, [$($inits:tt)*]; bytes $start:literal..$end:literal => $field:ident, $($rest:tt)*) => {
        codec!(@dec $bytes, $ty, [$($inits)* $field: read_array(&$bytes[$start..$end]),]; $($rest)*)
    };
    (@dec $bytes:expr, $ty:ident, [$($inits:tt)*]; u8 $off:literal => $field:ident, $($rest:tt)*) => {
        codec!(@dec $bytes, $ty, [$($inits)* $field: $bytes[$off],]; $($rest)*)
    };
    (@dec $bytes:expr, $ty:ident, [$($inits:tt)*]; bool $off:literal => $field:ident, $($rest:tt)*) => {
        codec!(@dec $bytes, $ty, [$($inits)* $field: $bytes[$off] != 0,]; $($rest)*)
    };
    (@dec $bytes:expr, $ty:ident, [$($inits:tt)*]; u16 $off:literal => $field:ident, $($rest:tt)*) => {
        codec!(@dec $bytes, $ty, [$($inits)* $field: read_u16($bytes, $off),]; $($rest)*)
    };
    (@dec $bytes:expr, $ty:ident, [$($inits:tt)*]; u32 $off:literal => $field:ident, $($rest:tt)*) => {
        codec!(@dec $bytes, $ty, [$($inits)* $field: read_u32($bytes, $off),]; $($rest)*)
    };
    (@dec $bytes:expr, $ty:ident, [$($inits:tt)*]; triple $off:literal => $field:ident, $($rest:tt)*) => {
        codec!(@dec $bytes, $ty, [$($inits)* $field: decode_triple($bytes, $off),]; $($rest)*)
    };
    (@dec $bytes:expr, $ty:ident, [$($inits:tt)*]; pair $off:literal => $field:ident, $($rest:tt)*) => {
        codec!(@dec $bytes, $ty, [$($inits)* $field: decode_pair($bytes, $off),]; $($rest)*)
    };
    (@dec $bytes:expr, $ty:ident, [$($inits:tt)*]; interleaved_u8 $off:literal => ($even:ident, $odd:ident), $($rest:tt)*) => {
        codec!(@dec $bytes, $ty, [$($inits)*
            $even: core::array::from_fn(|index| $bytes[$off + index * 2]),
            $odd: core::array::from_fn(|index| $bytes[$off + 1 + index * 2]),
        ]; $($rest)*)
    };
    (@dec $bytes:expr, $ty:ident, [$($inits:tt)*]; default $field:ident = $expr:expr, $($rest:tt)*) => {
        codec!(@dec $bytes, $ty, [$($inits)* $field: $expr,]; $($rest)*)
    };
}

codec!(encode_stats, decode_stats, Stats {
    bytes 0x00..0x06 => name_bytes,
    u16 0x06 => profession,
    u16 0x08 => level,
    u32 0x0A => experience,
    u16 0x0E => curr_hp,
    u16 0x10 => max_hp,
    u16 0x12 => curr_tp,
    u16 0x14 => max_tp,
    u8 0x16 => status,
    triple 0x18 => strength,
    triple 0x1B => mental,
    triple 0x1E => agility,
    triple 0x21 => dexterity,
    pair 0x24 => attack,
    pair 0x28 => defence,
    pair 0x2C => mental_defence,
    interleaved_u8 0x30 => (element_props, element_shadow),
    bytes 0x4C..0x50 => equipment,
    bytes 0x50..0x52 => weapon_elements,
    bytes 0x52..0x62 => techniques,
    bytes 0x62..0x6A => skills,
    interleaved_u8 0x6A => (curr_skill_uses, max_skill_uses),
    bool 0x7A => gain_exp_flag,
    u8 0x7B => physical_prop_save,
    default enemy_id = 0,
});

fn encode_macro(record: &MacroRecord, bytes: &mut [u8]) {
    for (index, command) in record.commands.iter().enumerate() {
        let offset = index * 4;
        bytes[offset] = command.character_id;
        bytes[offset + 1] = command.command_index;
        bytes[offset + 2] = command.ability_id;
        bytes[offset + 3] = command.reserved;
    }
}

fn decode_macro(bytes: &[u8]) -> MacroRecord {
    MacroRecord {
        commands: core::array::from_fn(|index| {
            let offset = index * 4;
            MacroCommand {
                character_id: bytes[offset],
                command_index: bytes[offset + 1],
                ability_id: bytes[offset + 2],
                reserved: bytes[offset + 3],
            }
        }),
    }
}

codec!(encode_vehicle, decode_vehicle, VehicleRecord {
    u16 0x00 => current_hp,
    u16 0x02 => max_hp,
    u8 0x04 => skill_mask,
    u8 0x05 => reserved_05,
    interleaved_u8 0x06 => (current_skill_uses, max_skill_uses),
    bytes 0x16..0x20 => reserved_tail,
});

fn encode_triple(bytes: &mut [u8], offset: usize, value: StatTriple) {
    bytes[offset] = value.base;
    bytes[offset + 1] = value.modified;
    bytes[offset + 2] = value.battle;
}

fn decode_triple(bytes: &[u8], offset: usize) -> StatTriple {
    StatTriple {
        base: bytes[offset],
        modified: bytes[offset + 1],
        battle: bytes[offset + 2],
    }
}

fn encode_pair(bytes: &mut [u8], offset: usize, value: StatPair) {
    write_u16(bytes, offset, value.derived);
    write_u16(bytes, offset + 2, value.battle);
}

fn decode_pair(bytes: &[u8], offset: usize) -> StatPair {
    StatPair {
        derived: read_u16(bytes, offset),
        battle: read_u16(bytes, offset + 2),
    }
}

/// A native slot written before the `SY` marker: its `$F408` word is the
/// standing row times 16. Every native slot writes some native metadata
/// before the marker's field: the roster mask, and since the dungeon-exit
/// extension always `TR` (a session without battle files seats no roster, so
/// its mask is zero). A cartridge image's header is zero there.
fn legacy_standing_y(header: &[u8; RETAIL_HEADER_LOGICAL_BYTES]) -> bool {
    !has_standing_y_marker(header) && has_native_metadata(header)
}

fn has_standing_y_marker(header: &[u8; RETAIL_HEADER_LOGICAL_BYTES]) -> bool {
    &header[RUST_STANDING_Y_OFFSET..RUST_STANDING_Y_OFFSET + 2] == STANDING_Y_MARKER
}

fn has_valid_dungeon_exit(header: &[u8; RETAIL_HEADER_LOGICAL_BYTES]) -> bool {
    let index = header[RUST_DUNGEON_EXIT_OFFSET + 2];
    header[RUST_DUNGEON_EXIT_OFFSET] == b'T'
        && header[RUST_DUNGEON_EXIT_OFFSET + 1] == b'R'
        && header[RUST_DUNGEON_EXIT_OFFSET + 3] == !index
        && index < 0x80
}

fn has_valid_saved_party(header: &[u8; RETAIL_HEADER_LOGICAL_BYTES]) -> bool {
    if header[RUST_SAVED_PARTY_OFFSET] != b'P' || header[RUST_SAVED_PARTY_OFFSET + 1] != b'S' {
        return false;
    }
    let slots = &header[RUST_SAVED_PARTY_OFFSET + 2..RUST_SAVED_PARTY_OFFSET + 2 + PARTY_SLOTS];
    let sum = slots.iter().fold(0_u8, |acc, &byte| acc.wrapping_add(byte));
    header[RUST_SAVED_PARTY_OFFSET + 2 + PARTY_SLOTS] == !sum
        && slots.iter().any(|&byte| byte != CharId::EMPTY)
}

fn has_native_metadata(header: &[u8; RETAIL_HEADER_LOGICAL_BYTES]) -> bool {
    if has_valid_dungeon_exit(header) || has_valid_saved_party(header) {
        return true;
    }
    let mask = read_u16(header, RUST_ROSTER_MASK_OFFSET);
    let valid_roster_bits = (1_u16 << crate::CHARACTER_COUNT) - 1;
    mask != 0
        && (mask & !valid_roster_bits) == 0
        && header[RUST_DUNGEON_EXIT_OFFSET..RUST_STANDING_Y_OFFSET]
            .iter()
            .all(|&byte| byte == 0)
}

fn validate_slot(slot: usize) -> Result<(), SaveError> {
    if slot < RETAIL_SLOT_COUNT {
        Ok(())
    } else {
        Err(SaveError::InvalidSlot {
            slot,
            slots: RETAIL_SLOT_COUNT,
        })
    }
}

fn payload_checksum(payload: &[u8; RETAIL_PAYLOAD_BYTES]) -> u16 {
    payload
        .iter()
        .fold(0_u16, |sum, byte| sum.wrapping_add(u16::from(*byte)))
}

fn write_u16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_be_bytes());
}

fn write_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
}

fn read_u16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_be_bytes([bytes[offset], bytes[offset + 1]])
}

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

fn interleave<const N: usize>(logical: &[u8; N], physical: &mut [u8]) {
    debug_assert_eq!(physical.len(), N * 2);
    for (index, byte) in logical.iter().enumerate() {
        physical[1 + index * 2] = *byte;
    }
}

fn deinterleave<const N: usize>(physical: &[u8]) -> [u8; N] {
    debug_assert_eq!(physical.len(), N * 2);
    let mut logical = [0; N];
    for (index, byte) in logical.iter_mut().enumerate() {
        *byte = physical[1 + index * 2];
    }
    logical
}

#[cfg(test)]
mod tests;
