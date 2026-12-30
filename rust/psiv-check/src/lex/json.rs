//! JSON through `serde_json`: the string values of a document, each at its
//! place in the source.

use std::fmt;

use serde::de::{Deserialize, Deserializer, IgnoredAny, MapAccess, Visitor};
use serde_json::value::RawValue;

use super::{Class, Span};

/// An object's member values in source order, every value of a repeated key
/// kept: a map would keep only the last, and hide the others unread.
struct Members<'t>(Vec<&'t RawValue>);

impl<'de> Deserialize<'de> for Members<'de> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Values;
        impl<'de> Visitor<'de> for Values {
            type Value = Members<'de>;

            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("a JSON object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut values = Vec::new();
                while let Some((IgnoredAny, value)) = map.next_entry::<IgnoredAny, &RawValue>()? {
                    values.push(value);
                }
                Ok(Members(values))
            }
        }
        deserializer.deserialize_map(Values)
    }
}

/// Every string value under `value`, a slice of `source`.
fn strings<'t>(
    source: &'t str,
    value: &'t RawValue,
    found: &mut Vec<Span<'t>>,
) -> Result<(), String> {
    let text = value.get();
    match text.as_bytes().first() {
        Some(b'{') => {
            let Members(members) = serde_json::from_str(text).map_err(|error| error.to_string())?;
            for member in members {
                strings(source, member, found)?;
            }
        }
        Some(b'[') => {
            let items: Vec<&RawValue> =
                serde_json::from_str(text).map_err(|error| error.to_string())?;
            for item in items {
                strings(source, item, found)?;
            }
        }
        Some(b'"') => {
            let offset = text.as_ptr() as usize - source.as_ptr() as usize + 1;
            found.push(Span {
                offset,
                line: source[..offset].matches('\n').count() + 1,
                class: Class::Str,
                text: &text[1..text.len() - 1],
                own_line: false,
            });
        }
        _ => {}
    }
    Ok(())
}

/// The string values of the JSON document `source`, as written (escapes
/// undecoded), in source order; an error when it does not parse.
pub fn spans(source: &str) -> Result<Vec<Span<'_>>, String> {
    let document: &RawValue = serde_json::from_str(source).map_err(|error| error.to_string())?;
    let mut found = Vec::new();
    strings(source, document, &mut found)?;
    found.sort_by_key(|span| span.offset);
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn string_values_with_their_lines() {
        let source = "{\n  \"note\": \"see docs/DEVELOPMENT.md \\\"Current environment\\\"\",\n  \"n\": [1, \"rust/psiv-gate/commands.json\"]\n}\n";
        let found: Vec<(usize, &str)> = spans(source)
            .unwrap_or_else(|error| panic!("{error}"))
            .into_iter()
            .map(|span| (span.line, span.text))
            .collect();
        assert_eq!(
            found,
            [
                (2, "see docs/DEVELOPMENT.md \\\"Current environment\\\""),
                (3, "rust/psiv-gate/commands.json")
            ]
        );
        assert!(spans("{\"open\": ").is_err());
    }

    #[test]
    fn every_value_of_a_repeated_key_is_read() {
        let source = "{\"note\": \"first\", \"note\": [\"second\"]}";
        let found: Vec<&str> = spans(source)
            .unwrap_or_else(|error| panic!("{error}"))
            .into_iter()
            .map(|span| span.text)
            .collect();
        assert_eq!(found, ["first", "second"]);
    }
}
