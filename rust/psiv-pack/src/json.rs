//! The pack's JSON text, matching Python's `json.dumps(payload, indent=2,
//! sort_keys=True) + "\n"` layout except that non-empty flat arrays of integers
//! (e.g., map collision and tile grid rows) are written on a single line as
//! `[a, b, c]`. One file, `presentation/panels.json`, keeps insertion order
//! instead (no `sort_keys`), so [`Json::Object`] holds its pairs in order and
//! the writer sorts them only when asked.
//!
//! What has to match Python's encoder:
//!
//! - Layout: two-space indent, `","` at line ends and `": "` after a key, `[]`
//!   and `{}` for empty containers, and single-line `", "`-separated `[a, b]`
//!   for non-empty arrays whose elements are all integers.
//! - Sorting: Python sorts `str` keys by code point, which is the byte order
//!   of their UTF-8, so `str::cmp` is the same order. A Python dict with `int`
//!   keys sorts numerically before its keys become strings; no pack file has
//!   one (every object in a full pack was checked, 2026-10-28), and a section
//!   that needs one sorts its pairs itself and writes it unsorted.
//! - Strings: `ensure_ascii`, so everything outside `' '..='~'` is escaped:
//!   `\"`, `\\`, `\n`, `\r`, `\t`, `\b`, `\f`, and `\u00XX` (lowercase hex)
//!   for the rest, with a surrogate pair above U+FFFF. DEL (0x7F) is escaped.
//! - Floats: `float.__repr__`, the shortest digits that round-trip, in fixed
//!   notation when the decimal exponent is in `-4 < decpt <= 16` and as
//!   `d.ddde±XX` otherwise; `NaN`, `Infinity` and `-Infinity` as Python writes
//!   them (`allow_nan` is on by default).
//!
//! `rust/psiv-pack/tests/fixtures/harness.json` holds cases Python wrote
//! frozen before retirement; `tests/harness.rs` holds this
//! writer to them.

use std::fmt::Write as _;

mod key_ser;
mod ser;
pub use ser::{dumps_serialize, pack_bytes_serialize, pack_bytes_unsorted};

/// A JSON value with Python's number kinds and an ordered object.
#[derive(Clone, Debug, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    /// Python `int`; every pack integer fits.
    Int(i128),
    /// Python `float`.
    Float(f64),
    Str(String),
    Array(Vec<Json>),
    /// Pairs in insertion order; [`dumps`] sorts them when `sort_keys` is set.
    Object(Vec<(String, Json)>),
}

impl Json {
    /// An empty object, for building one pair at a time with [`Json::with`].
    pub fn object() -> Self {
        Json::Object(Vec::new())
    }

    /// This object with `key` set to `value` (replacing an earlier value, as
    /// a Python dict assignment does, in the earlier key's position).
    pub fn with(mut self, key: impl Into<String>, value: impl Into<Json>) -> Self {
        self.insert(key, value);
        self
    }

    /// The value at `key`, on an object that has it.
    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Object(pairs) => pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// The value at a path of keys, or an error naming the path: for reading
    /// back a file this pack built, where a missing key is a bug.
    pub fn at(&self, path: &[&str]) -> Result<&Json, crate::PackError> {
        let mut value = self;
        for key in path {
            value = value
                .get(key)
                .ok_or_else(|| crate::PackError(format!("no {} in the value", path.join("."))))?;
        }
        Ok(value)
    }

    /// The items of a list, or an error.
    pub fn items(&self) -> Result<&[Json], crate::PackError> {
        match self {
            Json::Array(items) => Ok(items),
            _ => Err(crate::PackError("expected a list".into())),
        }
    }

    /// An integer, or an error.
    pub fn int(&self) -> Result<i128, crate::PackError> {
        match self {
            Json::Int(n) => Ok(*n),
            _ => Err(crate::PackError("expected an integer".into())),
        }
    }

    /// An integer that fits `T`, or an error naming it: never a truncation.
    pub fn int_as<T: TryFrom<i128>>(&self) -> Result<T, crate::PackError> {
        let n = self.int()?;
        T::try_from(n).map_err(|_| {
            crate::PackError(format!(
                "the integer {n} does not fit {}",
                std::any::type_name::<T>()
            ))
        })
    }

    /// Set `key` on an object. Panics on a non-object: that is a bug in the
    /// section building it, not a property of the ROM.
    pub fn insert(&mut self, key: impl Into<String>, value: impl Into<Json>) {
        let Json::Object(pairs) = self else {
            panic!("Json::insert on a non-object");
        };
        let key = key.into();
        let value = value.into();
        match pairs.iter_mut().find(|(k, _)| *k == key) {
            Some(slot) => slot.1 = value,
            None => pairs.push((key, value)),
        }
    }
}

macro_rules! from_int {
    ($($t:ty),*) => {$(
        impl From<$t> for Json {
            fn from(value: $t) -> Self {
                Json::Int(i128::from(value))
            }
        }
    )*};
}
from_int!(i8, i16, i32, i64, i128, u8, u16, u32, u64);

impl From<usize> for Json {
    fn from(value: usize) -> Self {
        Json::Int(value as i128)
    }
}

impl From<bool> for Json {
    fn from(value: bool) -> Self {
        Json::Bool(value)
    }
}

impl From<f64> for Json {
    fn from(value: f64) -> Self {
        Json::Float(value)
    }
}

impl From<&str> for Json {
    fn from(value: &str) -> Self {
        Json::Str(value.to_owned())
    }
}

impl From<String> for Json {
    fn from(value: String) -> Self {
        Json::Str(value)
    }
}

impl<T: Into<Json>> From<Vec<T>> for Json {
    fn from(values: Vec<T>) -> Self {
        Json::Array(values.into_iter().map(Into::into).collect())
    }
}

impl<T: Into<Json>> From<Option<T>> for Json {
    fn from(value: Option<T>) -> Self {
        value.map_or(Json::Null, Into::into)
    }
}

impl serde::Serialize for Json {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::{SerializeMap, SerializeSeq};
        match self {
            Json::Null => serializer.serialize_unit(),
            Json::Bool(b) => serializer.serialize_bool(*b),
            Json::Int(i) => serializer.serialize_i128(*i),
            Json::Float(f) => serializer.serialize_f64(*f),
            Json::Str(s) => serializer.serialize_str(s),
            Json::Array(items) => {
                let mut seq = serializer.serialize_seq(Some(items.len()))?;
                for item in items {
                    seq.serialize_element(item)?;
                }
                seq.end()
            }
            Json::Object(pairs) => {
                let mut map = serializer.serialize_map(Some(pairs.len()))?;
                for (k, v) in pairs {
                    map.serialize_entry(k, v)?;
                }
                map.end()
            }
        }
    }
}

/// A `serde_json` value converts as its text would parse in Python: an
/// integer stays an `int`, any other number is a `float`. Its objects are
/// already sorted (`serde_json::Map` is a `BTreeMap` here).
impl From<&serde_json::Value> for Json {
    fn from(value: &serde_json::Value) -> Self {
        use serde_json::Value;
        match value {
            Value::Null => Json::Null,
            Value::Bool(b) => Json::Bool(*b),
            Value::Number(n) => number(n),
            Value::String(s) => Json::Str(s.clone()),
            Value::Array(items) => Json::Array(items.iter().map(Json::from).collect()),
            Value::Object(map) => Json::Object(
                map.iter()
                    .map(|(k, v)| (k.clone(), Json::from(v)))
                    .collect(),
            ),
        }
    }
}

/// As [`From<&serde_json::Value>`], moving the strings and keys rather than
/// copying them.
impl From<serde_json::Value> for Json {
    fn from(value: serde_json::Value) -> Self {
        use serde_json::Value;
        match value {
            Value::Null => Json::Null,
            Value::Bool(b) => Json::Bool(b),
            Value::Number(n) => number(&n),
            Value::String(s) => Json::Str(s),
            Value::Array(items) => Json::Array(items.into_iter().map(Json::from).collect()),
            Value::Object(map) => {
                Json::Object(map.into_iter().map(|(k, v)| (k, Json::from(v))).collect())
            }
        }
    }
}

/// A `serde_json` number: an integer stays an `int`, anything else is a
/// `float`.
fn number(n: &serde_json::Number) -> Json {
    if let Some(i) = n.as_i64() {
        Json::Int(i128::from(i))
    } else if let Some(u) = n.as_u64() {
        Json::Int(i128::from(u))
    } else {
        Json::Float(n.as_f64().unwrap_or(f64::NAN))
    }
}

/// A `serde_json` value of this one. serde_json holds an integer only as
/// an `i64` or a `u64` and a float only when it is finite, so anything else
/// is refused, never written as `null`.
impl TryFrom<&Json> for serde_json::Value {
    type Error = crate::PackError;

    fn try_from(value: &Json) -> Result<Self, Self::Error> {
        use serde_json::Value;
        Ok(match value {
            Json::Null => Value::Null,
            Json::Bool(b) => Value::Bool(*b),
            Json::Int(i) => i64::try_from(*i)
                .map(Value::from)
                .or_else(|_| u64::try_from(*i).map(Value::from))
                .map_err(|_| {
                    crate::PackError(format!("the integer {i} is outside JSON's 64-bit range"))
                })?,
            Json::Float(f) => serde_json::Number::from_f64(*f)
                .map(Value::Number)
                .ok_or_else(|| crate::PackError(format!("the float {f} has no JSON number")))?,
            Json::Str(s) => Value::String(s.clone()),
            Json::Array(items) => Value::Array(
                items
                    .iter()
                    .map(Value::try_from)
                    .collect::<Result<_, _>>()?,
            ),
            Json::Object(pairs) => Value::Object(
                pairs
                    .iter()
                    .map(|(k, v)| Ok((k.clone(), Value::try_from(v)?)))
                    .collect::<Result<_, crate::PackError>>()?,
            ),
        })
    }
}

impl Json {
    /// This value as `serde_json` holds it ([`TryFrom`]).
    pub fn to_value(&self) -> Result<serde_json::Value, crate::PackError> {
        serde_json::Value::try_from(self)
    }

    /// Read this value as `T`, as a typed schema deserializes it.
    pub fn deserialize<T: serde::de::DeserializeOwned>(&self) -> Result<T, crate::PackError> {
        serde_json::from_value(self.to_value()?).map_err(|e| crate::PackError(e.to_string()))
    }

    /// A typed value as the pack writes it (`serde_json`'s data model);
    /// `what` names it if it cannot be.
    pub fn from_serialize<T: serde::Serialize>(
        value: &T,
        what: &str,
    ) -> Result<Json, crate::PackError> {
        serde_json::to_value(value)
            .map(Json::from)
            .map_err(|e| crate::PackError(format!("cannot serialize {what}: {e}")))
    }
}

/// Lay `over` on `base`: objects merge by key, arrays by position, and anything
/// else is replaced. What a schema type doesn't carry goes on this way.
pub fn overlay(base: &mut Json, over: &Json) {
    match (base, over) {
        (Json::Object(pairs), Json::Object(extra)) => {
            for (key, value) in extra {
                match pairs.iter_mut().find(|(k, _)| k == key) {
                    Some((_, slot)) => overlay(slot, value),
                    None => pairs.push((key.clone(), value.clone())),
                }
            }
        }
        (Json::Array(items), Json::Array(extra)) if items.len() == extra.len() => {
            for (item, value) in items.iter_mut().zip(extra) {
                overlay(item, value);
            }
        }
        (slot, value) => *slot = value.clone(),
    }
}

/// `json.dumps(value, indent=2, sort_keys=sort_keys)`.
pub fn dumps(value: &Json, sort_keys: bool) -> String {
    let mut out = String::with_capacity(written_len(value, 0) + 1);
    write_value(&mut out, value, sort_keys, 0);
    out
}

/// A pack file's bytes: [`dumps`] sorted, plus the final newline.
pub fn pack_bytes(value: &Json) -> Vec<u8> {
    let mut text = dumps(value, true);
    text.push('\n');
    text.into_bytes()
}

/// Whether `items` is a non-empty flat integer array formatted on a single line.
fn is_int_array(items: &[Json]) -> bool {
    !items.is_empty() && items.iter().all(|item| matches!(item, Json::Int(_)))
}

/// About how many bytes [`write_value`] writes for `value` at `level`, so
/// [`dumps`] grows its buffer once rather than doubling through it.
fn written_len(value: &Json, level: usize) -> usize {
    let line = 2 * (level + 1) + 2;
    match value {
        Json::Str(s) => s.len() + 2,
        Json::Array(items) => {
            if is_int_array(items) {
                2 + items.len() * 5
            } else {
                2 * level
                    + 3
                    + items
                        .iter()
                        .map(|item| line + written_len(item, level + 1))
                        .sum::<usize>()
            }
        }
        Json::Object(pairs) => {
            2 * level
                + 3
                + pairs
                    .iter()
                    .map(|(key, item)| line + key.len() + 4 + written_len(item, level + 1))
                    .sum::<usize>()
        }
        Json::Null | Json::Bool(_) | Json::Int(_) | Json::Float(_) => 8,
    }
}

fn indent(out: &mut String, level: usize) {
    out.push('\n');
    for _ in 0..level {
        out.push_str("  ");
    }
}

fn write_value(out: &mut String, value: &Json, sort_keys: bool, level: usize) {
    match value {
        Json::Null => out.push_str("null"),
        Json::Bool(true) => out.push_str("true"),
        Json::Bool(false) => out.push_str("false"),
        Json::Int(i) => {
            let _ = write!(out, "{i}");
        }
        Json::Float(f) => out.push_str(&float_repr(*f)),
        Json::Str(s) => write_str(out, s),
        Json::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            if is_int_array(items) {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    if let Json::Int(n) = item {
                        let _ = write!(out, "{n}");
                    }
                }
                out.push(']');
                return;
            }
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                indent(out, level + 1);
                write_value(out, item, sort_keys, level + 1);
            }
            indent(out, level);
            out.push(']');
        }
        Json::Object(pairs) => {
            if pairs.is_empty() {
                out.push_str("{}");
                return;
            }
            let mut order: Vec<&(String, Json)> = pairs.iter().collect();
            if sort_keys {
                order.sort_by(|a, b| a.0.cmp(&b.0));
            }
            out.push('{');
            for (i, (key, item)) in order.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                indent(out, level + 1);
                write_str(out, key);
                out.push_str(": ");
                write_value(out, item, sort_keys, level + 1);
            }
            indent(out, level);
            out.push('}');
        }
    }
}

/// A string as `json.dumps` writes it with `ensure_ascii` on.
fn write_str(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            ' '..='~' => out.push(c),
            _ => {
                let mut units = [0u16; 2];
                for unit in c.encode_utf16(&mut units) {
                    let _ = write!(out, "\\u{unit:04x}");
                }
            }
        }
    }
    out.push('"');
}

/// Python's `float.__repr__` (`float_repr_style == 'short'`).
pub fn float_repr(x: f64) -> String {
    if x.is_nan() {
        return "NaN".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "Infinity" } else { "-Infinity" }.into();
    }
    if x == 0.0 {
        return if x.is_sign_negative() { "-0.0" } else { "0.0" }.into();
    }
    // Rust's `{:e}` is the shortest round-trip digits, as Python's repr is:
    // "-1.5e-5", "1e16".
    let sci = format!("{x:e}");
    let (sign, sci) = match sci.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", sci.as_str()),
    };
    let (mantissa, exponent) = sci.split_once('e').expect("{:e} has an exponent");
    let exponent: i32 = exponent.parse().expect("{:e} exponent is an integer");
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let decpt = exponent + 1;
    let mut out = String::from(sign);
    if -4 < decpt && decpt <= 16 {
        let n = digits.len() as i32;
        if decpt <= 0 {
            out.push_str("0.");
            out.extend(std::iter::repeat_n('0', (-decpt) as usize));
            out.push_str(&digits);
        } else if decpt >= n {
            out.push_str(&digits);
            out.extend(std::iter::repeat_n('0', (decpt - n) as usize));
            out.push_str(".0");
        } else {
            out.push_str(&digits[..decpt as usize]);
            out.push('.');
            out.push_str(&digits[decpt as usize..]);
        }
    } else {
        out.push_str(&digits[..1]);
        if digits.len() > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        let _ = write!(
            out,
            "e{}{:02}",
            if exponent < 0 { '-' } else { '+' },
            exponent.abs()
        );
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_overlay_merges_objects_and_arrays_and_replaces_the_rest() {
        let mut base = Json::object()
            .with("a", 1)
            .with(
                "list",
                vec![Json::object().with("x", 1), Json::object().with("x", 2)],
            )
            .with("rows", vec![1, 2]);
        let over = Json::object()
            .with("b", 2)
            .with("list", vec![Json::object().with("y", 3), Json::object()])
            .with("rows", vec![9]);
        overlay(&mut base, &over);
        assert_eq!(
            base,
            Json::object()
                .with("a", 1)
                .with(
                    "list",
                    vec![
                        Json::object().with("x", 1).with("y", 3),
                        Json::object().with("x", 2)
                    ]
                )
                .with("rows", vec![9])
                .with("b", 2)
        );
    }

    #[test]
    fn json_round_trips_through_serde_json() {
        let value = Json::object()
            .with("n", -3)
            .with("big", 1u64 << 40)
            .with("s", "x")
            .with("none", Json::Null)
            .with("list", vec![true]);
        assert_eq!(Json::from(value.to_value().unwrap()), value_sorted(&value));
    }

    fn value_sorted(value: &Json) -> Json {
        Json::from(value.to_value().unwrap())
    }

    #[test]
    fn what_serde_json_cannot_hold_is_refused_not_nulled() {
        let max = Json::from(u64::MAX).to_value().unwrap();
        assert_eq!(max, serde_json::json!(u64::MAX));
        let min = Json::from(i64::MIN).to_value().unwrap();
        assert_eq!(min, serde_json::json!(i64::MIN));
        for value in [
            Json::Int(i128::from(u64::MAX) + 1),
            Json::Int(i128::from(i64::MIN) - 1),
            Json::Float(f64::NAN),
            Json::Float(f64::INFINITY),
        ] {
            let nested = Json::object().with("rows", vec![Json::Null, value]);
            assert!(nested.to_value().is_err(), "{nested:?}");
        }
    }

    #[test]
    fn a_typed_read_refuses_a_value_that_does_not_fit() {
        assert_eq!(Json::Int(255).int_as::<u8>().unwrap(), 255);
        assert_eq!(Json::Int(-1).int_as::<i8>().unwrap(), -1);
        let error = Json::Int(256).int_as::<u8>().unwrap_err().0;
        assert_eq!(error, "the integer 256 does not fit u8");
        assert!(Json::Int(-1).int_as::<usize>().is_err());
        assert!(Json::from("1").int_as::<u8>().is_err());
    }

    use super::*;

    #[test]
    fn layout_matches_indent_two_with_compact_int_arrays() {
        let value = Json::object()
            .with("b", vec![1, 2])
            .with("a", Json::object())
            .with("c", Vec::<Json>::new())
            .with("d", vec!["x", "y"]);
        assert_eq!(
            dumps(&value, true),
            "{\n  \"a\": {},\n  \"b\": [1, 2],\n  \"c\": [],\n  \"d\": [\n    \"x\",\n    \"y\"\n  ]\n}"
        );
        assert_eq!(
            dumps(&value, false),
            "{\n  \"b\": [1, 2],\n  \"a\": {},\n  \"c\": [],\n  \"d\": [\n    \"x\",\n    \"y\"\n  ]\n}"
        );
    }

    #[test]
    fn only_flat_integer_arrays_format_on_a_single_line() {
        let grid = Json::object()
            .with("rows", vec![vec![8, 8, 0], vec![-1, 42, 7]])
            .with("single", vec![9])
            .with("floats", vec![1.0, 2.0])
            .with("mixed_int_float", vec![Json::from(1), Json::from(2.0)])
            .with("mixed_int_null", vec![Json::from(1), Json::Null])
            .with(
                "mixed_int_nested",
                vec![Json::from(1), Json::from(vec![2, 3])],
            );
        assert_eq!(
            dumps(&grid, true),
            "{\n\
             \x20\x20\"floats\": [\n\
             \x20\x20\x20\x201.0,\n\
             \x20\x20\x20\x202.0\n\
             \x20\x20],\n\
             \x20\x20\"mixed_int_float\": [\n\
             \x20\x20\x20\x201,\n\
             \x20\x20\x20\x202.0\n\
             \x20\x20],\n\
             \x20\x20\"mixed_int_nested\": [\n\
             \x20\x20\x20\x201,\n\
             \x20\x20\x20\x20[2, 3]\n\
             \x20\x20],\n\
             \x20\x20\"mixed_int_null\": [\n\
             \x20\x20\x20\x201,\n\
             \x20\x20\x20\x20null\n\
             \x20\x20],\n\
             \x20\x20\"rows\": [\n\
             \x20\x20\x20\x20[8, 8, 0],\n\
             \x20\x20\x20\x20[-1, 42, 7]\n\
             \x20\x20],\n\
             \x20\x20\"single\": [9]\n\
             }"
        );
        assert_eq!(dumps_serialize(&grid, true).unwrap(), dumps(&grid, true));
    }

    #[test]
    fn insert_replaces_in_place() {
        let value = Json::object().with("x", 1).with("y", 2).with("x", 3);
        assert_eq!(dumps(&value, false), "{\n  \"x\": 3,\n  \"y\": 2\n}");
    }

    #[test]
    fn floats_follow_python_repr() {
        for (x, text) in [
            (1.0, "1.0"),
            (0.5, "0.5"),
            (1e-4, "0.0001"),
            (1e-5, "1e-05"),
            (1.5e-7, "1.5e-07"),
            (1e15, "1000000000000000.0"),
            (1e16, "1e+16"),
            (1.2345e22, "1.2345e+22"),
            (1e100, "1e+100"),
            (-2.5, "-2.5"),
            (0.1 + 0.2, "0.30000000000000004"),
            (-0.0, "-0.0"),
        ] {
            assert_eq!(float_repr(x), text, "{x:e}");
        }
    }

    #[test]
    fn strings_escape_like_ensure_ascii() {
        let mut out = String::new();
        write_str(&mut out, "a\"\\\n\r\t\u{8}\u{c}\u{1}\u{7f}é\u{1F600}~ ");
        assert_eq!(
            out,
            "\"a\\\"\\\\\\n\\r\\t\\b\\f\\u0001\\u007f\\u00e9\\ud83d\\ude00~ \""
        );
    }
}
