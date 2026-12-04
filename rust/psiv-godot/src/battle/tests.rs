//! Pure checks of the battle presentation's retail tables.

use super::chrome::{DAMAGE_PATTERNS, damage_digit};
use super::vehicle_ui::{SKILL_NAMES, skill_name};

/// Every word a damage number draws is one the chrome builds: a digit whose
/// patterns were missing fell back to plain text for the whole number
/// (3, 4, 7 and 8 draw `$5EB`-`$5ED` and `$5F0`-`$5F2`, `loc_25EC`).
#[test]
fn every_damage_digit_draws_from_a_built_pattern() {
    for digit in 0..10 {
        let (top, bottom) = damage_digit(digit);
        for (pattern, _, _) in [top, bottom] {
            assert!(
                DAMAGE_PATTERNS.contains(&pattern),
                "digit {digit} draws {pattern:#05x}, which the chrome never builds"
            );
        }
    }
    // The leading blank and the frame.
    for pattern in [0x5e4, 0x5e5] {
        assert!(DAMAGE_PATTERNS.contains(&pattern));
    }
    // The healing half (ink index 11) is not the damage window's.
    assert!(DAMAGE_PATTERNS.iter().all(|&pattern| pattern < 0x5f3));
}

/// A skill id past `VehicleAttackNames` names nothing instead of panicking
/// the frame; the table's own ids keep their names.
#[test]
fn a_vehicle_skill_id_past_the_table_names_nothing() {
    for (index, name) in SKILL_NAMES.iter().enumerate() {
        let id = u8::try_from(index + 1).unwrap();
        assert_eq!(skill_name(id), Some(*name));
    }
    assert_eq!(skill_name(0), Some(SKILL_NAMES[0]));
    let past = u8::try_from(SKILL_NAMES.len() + 1).unwrap();
    assert_eq!(skill_name(past), None);
    assert_eq!(skill_name(u8::MAX), None);
}
