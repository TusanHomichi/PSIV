//! The buy list's item descriptions: `InventoryDescriptions`
//! (`ps4.asm:344143`), one `$FF`-terminated `RunText` line per
//! `InventoryData` record in id order. `loc_65BCC` (`ps4.asm:135947-135957`)
//! skips the item id less one of them (`GetOffsetByID_FF_Delim`) and runs the
//! next under the stock list.

use super::{ITEM_COUNT, window_line};
use crate::PackError;

/// `InventoryDescriptions` in the US ROM; the table that follows it,
/// `loc_2AE1AE`, starts where its last line ends.
const TABLE: usize = 0x2AC944;

/// Every item's line, item id 1 first.
pub(super) fn descriptions(data: &[u8]) -> Result<Vec<String>, PackError> {
    let mut lines = Vec::with_capacity(ITEM_COUNT);
    let mut at = TABLE;
    for _ in 0..ITEM_COUNT {
        lines.push(window_line(data, at)?);
        let end = data
            .get(at..)
            .and_then(|tail| tail.iter().position(|&byte| byte == 0xFF))
            .ok_or_else(|| PackError(format!("description at 0x{at:06X} has no terminator")))?;
        at += end + 1;
    }
    Ok(lines)
}
