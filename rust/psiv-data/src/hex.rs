//! `0x`-prefixed hexadecimal: the notation the pack writes ROM addresses, code
//! bytes, flag ids and CRAM words in, the way the disassembly spells them.
//!
//! One parser for every reader, so a value is read the same way wherever it
//! appears. The prefix may be `0x` or `0X`; the digits must all be hex digits,
//! with no sign and at least one digit.

use serde::de::Error as _;
use serde::{Deserialize, Deserializer};

/// The digits after the prefix, when `text` is prefixed hex.
fn digits(text: &str) -> Option<&str> {
    let digits = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))?;
    (!digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_hexdigit())).then_some(digits)
}

/// `"0xFA"` -> `0xFA`; `None` for anything else, a value past a byte included.
pub(crate) fn parse_prefixed_u8(text: &str) -> Option<u8> {
    u8::from_str_radix(digits(text)?, 16).ok()
}

/// `"0x0EEE"` -> `0x0EEE`; `None` for anything else, a value past a word included.
pub(crate) fn parse_prefixed_u16(text: &str) -> Option<u16> {
    u16::from_str_radix(digits(text)?, 16).ok()
}

/// `"0x1DF600"` -> `0x1D_F600`; `None` for anything else.
pub(crate) fn parse_prefixed_u32(text: &str) -> Option<u32> {
    u32::from_str_radix(digits(text)?, 16).ok()
}

/// Serde `deserialize_with` for a byte the pack writes as prefixed hex, such
/// as a control code's `"0xFA"`.
pub(crate) fn deserialize_prefixed_u8<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<u8, D::Error> {
    let raw = String::deserialize(deserializer)?;
    if digits(&raw).is_none() {
        return Err(D::Error::custom(format!(
            "hex byte {raw:?} is not 0x-prefixed hex digits"
        )));
    }
    parse_prefixed_u8(&raw)
        .ok_or_else(|| D::Error::custom(format!("hex byte {raw:?} is not a byte")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefixed_hex_reads_both_prefixes_and_nothing_else() {
        assert_eq!(parse_prefixed_u8("0xFA"), Some(0xFA));
        assert_eq!(parse_prefixed_u8("0Xfa"), Some(0xFA));
        assert_eq!(parse_prefixed_u16("0x0EEE"), Some(0x0EEE));
        assert_eq!(parse_prefixed_u32("0x1DF600"), Some(0x1D_F600));
        for bad in ["FA", "0x", "0x+FA", "0x-1", "0xFG", " 0xFA", "0x FA", ""] {
            assert_eq!(parse_prefixed_u32(bad), None, "{bad:?}");
        }
        assert_eq!(parse_prefixed_u8("0x100"), None, "past a byte");
        assert_eq!(parse_prefixed_u16("0x10000"), None, "past a word");
    }

    #[test]
    fn the_serde_helper_names_the_value_it_refuses() {
        let read = |text: &str| {
            deserialize_prefixed_u8(serde_json::Value::String(text.into()))
                .map_err(|e| e.to_string())
        };
        assert_eq!(read("0xF4"), Ok(0xF4));
        assert!(read("F4").unwrap_err().contains("not 0x-prefixed"));
        assert!(read("0x1F4").unwrap_err().contains("not a byte"));
    }
}
