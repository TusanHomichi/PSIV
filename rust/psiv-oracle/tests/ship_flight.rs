//! Ported from the retired Python ship-flight test suite.

use std::collections::HashMap;

use psiv_oracle::checks::Row;
use psiv_oracle::ship_flight::measure;

fn row(frame: i64, map_id: u16, mode: u16, routine: u16) -> Row {
    let mut r = HashMap::new();
    r.insert("frame".to_owned(), frame.to_string());
    r.insert("map_index".to_owned(), format!("{map_id:04X}"));
    r.insert("game_mode".to_owned(), format!("{mode:04X}"));
    r.insert("game_mode_routine".to_owned(), format!("{routine:04X}"));
    r
}

#[test]
fn landing_write_reload_and_place_name_do_not_count_as_control() {
    let rows = vec![
        row(7401, 0xBF, 12, 12),
        row(9053, 0x18D, 12, 12),
        row(9086, 0x18D, 8, 0),
        row(9138, 0x18D, 12, 28),
        row(9262, 0x18D, 12, 0),
    ];
    let result = measure(&rows, 0x18D).unwrap();
    assert_eq!(result["frames_to_control"].as_i64(), Some(1861));
    // Negative control: the tape must actually reach field control.
    let err = measure(&rows[..rows.len() - 1], 0x18D).unwrap_err();
    assert!(err.contains("without field control"), "{err}");
}
