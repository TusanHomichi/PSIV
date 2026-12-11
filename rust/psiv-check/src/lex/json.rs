//! JSON through `serde_json`: the string values of a document, each at its
//! place in the source.

use std::collections::BTreeMap;

use serde_json::value::RawValue;

use super::{Class, Span};

/// Every string value under `value`, a slice of `source`.
fn strings<'t>(
    source: &'t str,
    value: &'t RawValue,
    found: &mut Vec<Span<'t>>,
) -> Result<(), String> {
    let text = value.get();
    match text.as_bytes().first() {
        Some(b'{') => {
            let members: BTreeMap<String, &RawValue> =
                serde_json::from_str(text).map_err(|error| error.to_string())?;
            for member in members.into_values() {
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
        let source = "{\n  \"note\": \"see docs/DEVELOPMENT.md \\\"Current environment\\\"\",\n  \"n\": [1, \"tools/certify.py\"]\n}\n";
        let found: Vec<(usize, &str)> = spans(source)
            .unwrap_or_else(|error| panic!("{error}"))
            .into_iter()
            .map(|span| (span.line, span.text))
            .collect();
        assert_eq!(
            found,
            [
                (2, "see docs/DEVELOPMENT.md \\\"Current environment\\\""),
                (3, "tools/certify.py")
            ]
        );
        assert!(spans("{\"open\": ").is_err());
    }
}
