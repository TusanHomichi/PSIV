//! Pure checks of the battle presentation's retail tables.

use std::collections::BTreeSet;

use super::chrome::{damage_cells, damage_words_drawn};
use super::vehicle_ui::{SKILL_NAMES, skill_name};

/// Every word a damage number draws is one the chrome builds: a digit whose
/// patterns were missing fell back to plain text for the whole number
/// (3, 4, 7 and 8 draw `$5EB`-`$5ED` and `$5F0`-`$5F2`, `loc_25EC`).
#[test]
fn every_damage_number_draws_from_a_built_word() {
    let built = damage_words_drawn();
    for amount in 0..=1000 {
        for word in damage_cells(amount) {
            assert!(
                built.contains(&word),
                "{amount} draws {word:x?}, which the chrome never builds"
            );
        }
    }
    // The build reads, and checks the inks of, every pattern of the damage
    // half, `$5E4`-`$5F2`; the healing half (ink index 11) is not the damage
    // window's.
    let patterns: BTreeSet<u16> = built.iter().map(|&(pattern, _, _)| pattern).collect();
    assert_eq!(patterns, (0x5e4..=0x5f2).collect::<BTreeSet<u16>>());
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
