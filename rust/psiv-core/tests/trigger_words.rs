//! The trigger table's position tests are `cmpi.w` against `curr_x_pos` /
//! `curr_y_pos` words with unsigned branches (`bcs`/`bhi`/`bls`), so object
//! row zero, pixel Y `-16`, reads as `$FFF0`: above every bound, never below.

use psiv_core::{AxisPredicate, Cell, PixelPos, PositionPredicate};

/// Row zero's `curr_y_pos` is `-16` (`PixelPos::from_cell`).
fn row_zero() -> PixelPos {
    PixelPos::from_cell(Cell::new(4, 0))
}

#[test]
fn row_zero_reads_as_the_word_fff0() {
    let at = row_zero();
    assert_eq!(at.y, -16);
    // `cmpi.w #$100, curr_y_pos / bhi`: $FFF0 is above, so no match.
    assert!(!AxisPredicate::AtMost(0x100).matches(at.y));
    assert!(AxisPredicate::AtLeast(0x100).matches(at.y));
    assert!(!AxisPredicate::Between(0, 0x100).matches(at.y));
    assert!(AxisPredicate::Exact(0xFFF0).matches(at.y));
    let predicate = PositionPredicate::new(AxisPredicate::Any, AxisPredicate::AtMost(0xC0));
    assert!(!predicate.matches(at));
}

#[test]
fn in_range_positions_compare_as_before() {
    assert!(AxisPredicate::AtMost(0x100).matches(0x100));
    assert!(!AxisPredicate::AtMost(0x100).matches(0x110));
    assert!(AxisPredicate::Between(0x40, 0x80).matches(0x40));
    assert!(!AxisPredicate::AtLeast(0x40).matches(0x30));
}
