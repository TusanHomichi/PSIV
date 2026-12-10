//! Serde-driven unknown-field verification for patched pack JSON files.
//!
//! Instead of maintaining hand-written field allowlists that drift from a
//! game's Rust types, [`TrackedValue`] wraps `&serde_json::Value` as a
//! `serde::Deserializer` and records every JSON path for which serde invokes
//! `deserialize_ignored_any`. Comparing the ignored paths of the patched JSON
//! against the unmodified base JSON's baseline catches any unknown or misspelled
//! field anywhere in the deserialized schema—including newly inserted optional
//! subtrees, `null`-replaced fields, and replaced unkeyed arrays—while allowing
//! every modeled optional field automatically and tolerating packer
//! provenance fields that already existed in the unmodified base pack.
//!
//! The game says which type reads which file through
//! [`crate::PackHooks::table_fields`], calling [`ignored_paths`].

use crate::engine::ModEngine;
use serde::de::{
    self, DeserializeOwned, DeserializeSeed, Deserializer as _, EnumAccess, IntoDeserializer,
    MapAccess, SeqAccess, VariantAccess, Visitor,
};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::BTreeSet;

/// Baseline of ignored and flattened paths already present in the unmodified
/// base JSON.
pub(crate) struct SchemaBaseline {
    ignored: BTreeSet<String>,
    extra_keys: BTreeSet<String>,
}

impl ModEngine<'_> {
    /// Computes the schema-validation baseline for `base` if the game has a
    /// type for `rel_file` and `base` parses as a complete record of it.
    ///
    /// Returns `None` for files the game has no type for, or partial synthetic
    /// JSON snippets used in unit tests; callers fall back to base-key
    /// comparison in that case.
    pub(crate) fn prepare_baseline(&self, rel_file: &str, base: &Value) -> Option<SchemaBaseline> {
        let ignored = self.hooks().table_fields(rel_file, base)?.ok()?;
        let extra_keys = self.hooks().flattened_keys(rel_file, base);
        Some(SchemaBaseline {
            ignored,
            extra_keys,
        })
    }

    /// Verifies that `patched` introduces no unknown/ignored fields relative to
    /// `baseline` according to the game's `Deserialize` type for `rel_file`.
    pub(crate) fn verify_patched(
        &self,
        rel_file: &str,
        baseline: &SchemaBaseline,
        patched: &Value,
    ) -> Result<(), String> {
        let Some(res) = self.hooks().table_fields(rel_file, patched) else {
            return Ok(());
        };
        let patched_extra = self.hooks().flattened_keys(rel_file, patched);
        if let Some(unknown) = patched_extra.difference(&baseline.extra_keys).next() {
            return Err(format!(
                "unknown field `{unknown}` (not in schema for `{rel_file}`)"
            ));
        }
        let patched_ignored = match res {
            Ok(set) => set,
            Err(error) => {
                // A game may defer value/range errors (like hp = 70000) to its own
                // loaders so they report full pack file context; unknown fields and
                // files it does not defer fail closed immediately here.
                if error.contains("unknown field") || !self.hooks().defers_value_errors(rel_file) {
                    return Err(error);
                }
                return Ok(());
            }
        };
        if let Some(unknown) = patched_ignored.difference(&baseline.ignored).next() {
            return Err(format!(
                "unknown field `{unknown}` (not in schema for `{rel_file}`)"
            ));
        }
        Ok(())
    }
}

/// Deserializes `value` as `T`, returning every JSON path serde ignored (an
/// unknown field) or the deserialization error.
pub fn ignored_paths<T: DeserializeOwned>(value: &Value) -> Result<BTreeSet<String>, String> {
    let ignored = RefCell::new(BTreeSet::new());
    let mut path = Vec::new();
    let de = TrackedValue {
        value,
        path: &mut path,
        ignored: &ignored,
    };
    T::deserialize(de).map_err(|error| error.to_string())?;
    Ok(ignored.into_inner())
}

fn format_tracked_path(segments: &[String]) -> String {
    let mut out = String::new();
    for seg in segments {
        if seg.starts_with('[') {
            out.push_str(seg);
        } else {
            if !out.is_empty() {
                out.push('.');
            }
            out.push_str(seg);
        }
    }
    out
}

struct TrackedValue<'a, 'b> {
    value: &'a Value,
    path: &'b mut Vec<String>,
    ignored: &'b RefCell<BTreeSet<String>>,
}

impl<'de, 'b> de::Deserializer<'de> for TrackedValue<'de, 'b> {
    type Error = serde_json::Error;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        match self.value {
            Value::Null => visitor.visit_unit(),
            Value::Bool(v) => visitor.visit_bool(*v),
            Value::Number(n) => n.deserialize_any(visitor),
            Value::String(s) => visitor.visit_borrowed_str(s),
            Value::Array(_) => self.deserialize_seq(visitor),
            Value::Object(_) => self.deserialize_map(visitor),
        }
    }

    fn deserialize_bool<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.value.deserialize_bool(visitor)
    }

    fn deserialize_i8<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.value.deserialize_i8(visitor)
    }

    fn deserialize_i16<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.value.deserialize_i16(visitor)
    }

    fn deserialize_i32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.value.deserialize_i32(visitor)
    }

    fn deserialize_i64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.value.deserialize_i64(visitor)
    }

    fn deserialize_u8<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.value.deserialize_u8(visitor)
    }

    fn deserialize_u16<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.value.deserialize_u16(visitor)
    }

    fn deserialize_u32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.value.deserialize_u32(visitor)
    }

    fn deserialize_u64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.value.deserialize_u64(visitor)
    }

    fn deserialize_f32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.value.deserialize_f32(visitor)
    }

    fn deserialize_f64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.value.deserialize_f64(visitor)
    }

    fn deserialize_char<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.value.deserialize_char(visitor)
    }

    fn deserialize_str<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.value.deserialize_str(visitor)
    }

    fn deserialize_string<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.value.deserialize_string(visitor)
    }

    fn deserialize_bytes<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.value.deserialize_bytes(visitor)
    }

    fn deserialize_byte_buf<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.value.deserialize_byte_buf(visitor)
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        match self.value {
            Value::Null => visitor.visit_none(),
            _ => visitor.visit_some(self),
        }
    }

    fn deserialize_unit<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.value.deserialize_unit(visitor)
    }

    fn deserialize_unit_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.value.deserialize_unit_struct(name, visitor)
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        match self.value {
            Value::Array(items) => visitor.visit_seq(TrackedSeqAccess {
                iter: items.iter().enumerate(),
                path: self.path,
                ignored: self.ignored,
            }),
            other => other.deserialize_seq(visitor),
        }
    }

    fn deserialize_tuple<V: Visitor<'de>>(
        self,
        _len: usize,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.deserialize_seq(visitor)
    }

    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _len: usize,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.deserialize_seq(visitor)
    }

    fn deserialize_map<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        match self.value {
            Value::Object(map) => visitor.visit_map(TrackedMapAccess {
                iter: map.iter(),
                pending: None,
                path: self.path,
                ignored: self.ignored,
            }),
            other => other.deserialize_map(visitor),
        }
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        match self.value {
            Value::Array(_) => self.deserialize_seq(visitor),
            Value::Object(_) => self.deserialize_map(visitor),
            other => other.deserialize_map(visitor),
        }
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        name: &'static str,
        variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        match self.value {
            Value::String(s) => visitor.visit_enum(s.as_str().into_deserializer()),
            Value::Object(map) => {
                let mut iter = map.iter();
                let Some((variant, payload)) = iter.next() else {
                    return self.value.deserialize_enum(name, variants, visitor);
                };
                if iter.next().is_some() {
                    return self.value.deserialize_enum(name, variants, visitor);
                }
                visitor.visit_enum(TrackedEnumAccess {
                    variant,
                    payload,
                    path: self.path,
                    ignored: self.ignored,
                })
            }
            other => other.deserialize_enum(name, variants, visitor),
        }
    }

    fn deserialize_identifier<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.value.deserialize_identifier(visitor)
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        self.ignored
            .borrow_mut()
            .insert(format_tracked_path(self.path));
        visitor.visit_unit()
    }
}

struct TrackedSeqAccess<'a, 'b> {
    iter: std::iter::Enumerate<std::slice::Iter<'a, Value>>,
    path: &'b mut Vec<String>,
    ignored: &'b RefCell<BTreeSet<String>>,
}

impl<'de, 'b> SeqAccess<'de> for TrackedSeqAccess<'de, 'b> {
    type Error = serde_json::Error;

    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, Self::Error> {
        let Some((idx, item)) = self.iter.next() else {
            return Ok(None);
        };
        self.path.push(format!("[{idx}]"));
        let res = seed.deserialize(TrackedValue {
            value: item,
            path: self.path,
            ignored: self.ignored,
        });
        self.path.pop();
        res.map(Some)
    }
}

struct TrackedMapAccess<'a, 'b> {
    iter: serde_json::map::Iter<'a>,
    pending: Option<(&'a str, &'a Value)>,
    path: &'b mut Vec<String>,
    ignored: &'b RefCell<BTreeSet<String>>,
}

impl<'de, 'b> MapAccess<'de> for TrackedMapAccess<'de, 'b> {
    type Error = serde_json::Error;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Self::Error> {
        let Some((k, v)) = self.iter.next() else {
            return Ok(None);
        };
        self.pending = Some((k.as_str(), v));
        seed.deserialize(k.as_str().into_deserializer()).map(Some)
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(
        &mut self,
        seed: V,
    ) -> Result<V::Value, Self::Error> {
        let (k, v) = self
            .pending
            .take()
            .expect("next_value_seed called before next_key_seed");
        self.path.push(k.to_owned());
        let res = seed.deserialize(TrackedValue {
            value: v,
            path: self.path,
            ignored: self.ignored,
        });
        self.path.pop();
        res
    }
}

struct TrackedEnumAccess<'a, 'b> {
    variant: &'a str,
    payload: &'a Value,
    path: &'b mut Vec<String>,
    ignored: &'b RefCell<BTreeSet<String>>,
}

impl<'de, 'b> EnumAccess<'de> for TrackedEnumAccess<'de, 'b> {
    type Error = serde_json::Error;
    type Variant = TrackedVariantAccess<'de, 'b>;

    fn variant_seed<V: DeserializeSeed<'de>>(
        self,
        seed: V,
    ) -> Result<(V::Value, Self::Variant), Self::Error> {
        let val = seed.deserialize(self.variant.into_deserializer())?;
        Ok((
            val,
            TrackedVariantAccess {
                variant: self.variant,
                payload: self.payload,
                path: self.path,
                ignored: self.ignored,
            },
        ))
    }
}

struct TrackedVariantAccess<'a, 'b> {
    variant: &'a str,
    payload: &'a Value,
    path: &'b mut Vec<String>,
    ignored: &'b RefCell<BTreeSet<String>>,
}

impl<'de, 'b> VariantAccess<'de> for TrackedVariantAccess<'de, 'b> {
    type Error = serde_json::Error;

    fn unit_variant(self) -> Result<(), Self::Error> {
        de::Deserialize::deserialize(self.payload)
    }

    fn newtype_variant_seed<T: DeserializeSeed<'de>>(
        self,
        seed: T,
    ) -> Result<T::Value, Self::Error> {
        self.path.push(self.variant.to_owned());
        let res = seed.deserialize(TrackedValue {
            value: self.payload,
            path: &mut *self.path,
            ignored: self.ignored,
        });
        self.path.pop();
        res
    }

    fn tuple_variant<V: Visitor<'de>>(
        self,
        _len: usize,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.path.push(self.variant.to_owned());
        let res = TrackedValue {
            value: self.payload,
            path: self.path,
            ignored: self.ignored,
        }
        .deserialize_seq(visitor);
        self.path.pop();
        res
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        _fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.path.push(self.variant.to_owned());
        let res = TrackedValue {
            value: self.payload,
            path: self.path,
            ignored: self.ignored,
        }
        .deserialize_map(visitor);
        self.path.pop();
        res
    }
}
