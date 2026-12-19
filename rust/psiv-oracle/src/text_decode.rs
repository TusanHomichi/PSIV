//! Window-font charset table (`general/tables/wincharset.asm`) and name decoder.
//!
//! Direct port of `oracle/text_decode.py`.

use std::fmt;

/// Error returned when decoded menu/name bytes contain an invalid window glyph.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextDecodeError(pub String);

impl fmt::Display for TextDecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for TextDecodeError {}

/// Window-font charset table (`general/tables/wincharset.asm`, directive for directive).
///
/// `$56` is the middle dot (`0xB7` in the iso-8859-1 source file, U+00B7 `·`).
pub const WINDOW_CHARSET: &[(u8, char)] = &[
    // _span('A', 'Z', 1)
    (0x01, 'A'),
    (0x02, 'B'),
    (0x03, 'C'),
    (0x04, 'D'),
    (0x05, 'E'),
    (0x06, 'F'),
    (0x07, 'G'),
    (0x08, 'H'),
    (0x09, 'I'),
    (0x0A, 'J'),
    (0x0B, 'K'),
    (0x0C, 'L'),
    (0x0D, 'M'),
    (0x0E, 'N'),
    (0x0F, 'O'),
    (0x10, 'P'),
    (0x11, 'Q'),
    (0x12, 'R'),
    (0x13, 'S'),
    (0x14, 'T'),
    (0x15, 'U'),
    (0x16, 'V'),
    (0x17, 'W'),
    (0x18, 'X'),
    (0x19, 'Y'),
    (0x1A, 'Z'),
    // _span('a', 'z', 57)
    (0x39, 'a'),
    (0x3A, 'b'),
    (0x3B, 'c'),
    (0x3C, 'd'),
    (0x3D, 'e'),
    (0x3E, 'f'),
    (0x3F, 'g'),
    (0x40, 'h'),
    (0x41, 'i'),
    (0x42, 'j'),
    (0x43, 'k'),
    (0x44, 'l'),
    (0x45, 'm'),
    (0x46, 'n'),
    (0x47, 'o'),
    (0x48, 'p'),
    (0x49, 'q'),
    (0x4A, 'r'),
    (0x4B, 's'),
    (0x4C, 't'),
    (0x4D, 'u'),
    (0x4E, 'v'),
    (0x4F, 'w'),
    (0x50, 'x'),
    (0x51, 'y'),
    (0x52, 'z'),
    // _span('0', '9', 27)
    (0x1B, '0'),
    (0x1C, '1'),
    (0x1D, '2'),
    (0x1E, '3'),
    (0x1F, '4'),
    (0x20, '5'),
    (0x21, '6'),
    (0x22, '7'),
    (0x23, '8'),
    (0x24, '9'),
    // Punctuation and space
    (0x00, ' '),
    (0x31, '-'),
    (0x32, '!'),
    (0x33, '?'),
    (0x34, ':'),
    (0x53, '.'),
    (0x54, '\''),
    (0x55, ','),
    (0x56, '·'),
];

/// Look up a single byte in [`WINDOW_CHARSET`].
#[must_use]
pub const fn window_char(byte: u8) -> Option<char> {
    match byte {
        0x00 => Some(' '),
        0x01..=0x1A => Some((b'A' + (byte - 0x01)) as char),
        0x1B..=0x24 => Some((b'0' + (byte - 0x1B)) as char),
        0x31 => Some('-'),
        0x32 => Some('!'),
        0x33 => Some('?'),
        0x34 => Some(':'),
        0x39..=0x52 => Some((b'a' + (byte - 0x39)) as char),
        0x53 => Some('.'),
        0x54 => Some('\''),
        0x55 => Some(','),
        0x56 => Some('·'),
        _ => None,
    }
}

/// Decode a menu/character name-table byte sequence under [`WINDOW_CHARSET`].
pub fn decode_name(data: &[u8]) -> Result<String, TextDecodeError> {
    let mut out = String::with_capacity(data.len());
    for (index, &byte) in data.iter().enumerate() {
        let Some(ch) = window_char(byte) else {
            return Err(TextDecodeError(format!(
                "name byte 0x{byte:02X} at offset {index} is not in the window charset"
            )));
        };
        out.push(ch);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_char_matches_table_with_no_duplicates() {
        let mut seen = [false; 256];
        for &(byte, ch) in WINDOW_CHARSET {
            assert!(!seen[byte as usize], "duplicate byte 0x{byte:02X}");
            seen[byte as usize] = true;
            assert_eq!(window_char(byte), Some(ch));
        }
        for byte in 0u8..=255 {
            if !seen[byte as usize] {
                assert_eq!(window_char(byte), None, "unexpected byte 0x{byte:02X}");
            }
        }
    }

    #[test]
    fn decode_name_decodes_valid_bytes_and_rejects_invalid() {
        assert_eq!(
            decode_name(&[0x03, 0x40, 0x39, 0x52, 0x00, 0x56]).unwrap(),
            "Chaz ·"
        );
        let err = decode_name(&[0x01, 0x25]).unwrap_err();
        assert_eq!(
            err.to_string(),
            "name byte 0x25 at offset 1 is not in the window charset"
        );
    }
}
