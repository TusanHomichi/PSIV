//! Direct `serde::Serializer` writing [`crate::json`]'s Python-parity layout
//! without building an intermediate `serde_json::Value` or [`super::Json`] tree.

use std::borrow::Cow;
use std::fmt::Write as _;

use serde::ser::{
    self, SerializeMap, SerializeSeq, SerializeStruct, SerializeStructVariant, SerializeTuple,
    SerializeTupleStruct, SerializeTupleVariant,
};

use crate::PackError;

impl ser::Error for PackError {
    fn custom<T: std::fmt::Display>(msg: T) -> Self {
        PackError(msg.to_string())
    }
}

/// Serialize `value` with `json.dumps(..., indent=2, sort_keys=sort_keys)`
/// formatting directly into a UTF-8 buffer.
///
/// When `sort_keys` is true, object entries are sorted lexicographically by
/// key bytes and duplicate keys (for instance from colliding `#[serde(flatten)]`
/// fields) are refused.
pub fn dumps_serialize<T: serde::Serialize + ?Sized>(
    value: &T,
    sort_keys: bool,
) -> Result<String, PackError> {
    let mut out = String::with_capacity(256);
    value.serialize(&mut Serializer {
        out: &mut out,
        sort_keys,
        level: 0,
    })?;
    Ok(out)
}

/// A sorted pack JSON file's bytes from a `serde::Serialize` value, plus `\n`.
pub fn pack_bytes_serialize<T: serde::Serialize + ?Sized>(value: &T) -> Result<Vec<u8>, PackError> {
    let mut text = dumps_serialize(value, true)?;
    text.push('\n');
    Ok(text.into_bytes())
}

/// An unsorted (`sort_keys=false`) pack JSON file's bytes from a `serde::Serialize`
/// value, plus `\n` (e.g. `presentation/panels.json`).
pub fn pack_bytes_unsorted<T: serde::Serialize + ?Sized>(value: &T) -> Result<Vec<u8>, PackError> {
    let mut text = dumps_serialize(value, false)?;
    text.push('\n');
    Ok(text.into_bytes())
}

struct Serializer<'a> {
    out: &'a mut String,
    sort_keys: bool,
    level: usize,
}

impl<'a> Serializer<'a> {
    fn serialize_child<T: serde::Serialize + ?Sized>(
        out: &mut String,
        sort_keys: bool,
        level: usize,
        value: &T,
    ) -> Result<(), PackError> {
        value.serialize(&mut Serializer {
            out,
            sort_keys,
            level,
        })
    }

    fn write_int(&mut self, v: impl std::fmt::Display) -> Result<(), PackError> {
        let _ = write!(self.out, "{v}");
        Ok(())
    }

    fn write_variant_open(&mut self, variant: &str) {
        self.out.push('{');
        super::indent(self.out, self.level + 1);
        super::write_str(self.out, variant);
        self.out.push_str(": ");
    }

    fn make_map(
        out: &mut String,
        sort_keys: bool,
        level: usize,
        len: Option<usize>,
    ) -> MapSerializer<'_> {
        if sort_keys {
            MapSerializer::Sorted {
                out,
                level,
                pending_key: None,
                entries: Vec::with_capacity(len.unwrap_or(0)),
            }
        } else {
            MapSerializer::Unsorted {
                out,
                level,
                count: 0,
            }
        }
    }
}

impl<'a> serde::Serializer for &'a mut Serializer<'_> {
    type Ok = ();
    type Error = PackError;

    type SerializeSeq = SeqSerializer<'a>;
    type SerializeTuple = SeqSerializer<'a>;
    type SerializeTupleStruct = SeqSerializer<'a>;
    type SerializeTupleVariant = TupleVariantSerializer<'a>;
    type SerializeMap = MapSerializer<'a>;
    type SerializeStruct = MapSerializer<'a>;
    type SerializeStructVariant = StructVariantSerializer<'a>;

    fn serialize_bool(self, v: bool) -> Result<(), PackError> {
        self.out.push_str(if v { "true" } else { "false" });
        Ok(())
    }

    fn serialize_i8(self, v: i8) -> Result<(), PackError> {
        self.write_int(v)
    }

    fn serialize_i16(self, v: i16) -> Result<(), PackError> {
        self.write_int(v)
    }

    fn serialize_i32(self, v: i32) -> Result<(), PackError> {
        self.write_int(v)
    }

    fn serialize_i64(self, v: i64) -> Result<(), PackError> {
        self.write_int(v)
    }

    fn serialize_i128(self, v: i128) -> Result<(), PackError> {
        self.write_int(v)
    }

    fn serialize_u8(self, v: u8) -> Result<(), PackError> {
        self.write_int(v)
    }

    fn serialize_u16(self, v: u16) -> Result<(), PackError> {
        self.write_int(v)
    }

    fn serialize_u32(self, v: u32) -> Result<(), PackError> {
        self.write_int(v)
    }

    fn serialize_u64(self, v: u64) -> Result<(), PackError> {
        self.write_int(v)
    }

    fn serialize_u128(self, v: u128) -> Result<(), PackError> {
        self.write_int(v)
    }

    fn serialize_f32(self, v: f32) -> Result<(), PackError> {
        self.out.push_str(&super::float_repr(f64::from(v)));
        Ok(())
    }

    fn serialize_f64(self, v: f64) -> Result<(), PackError> {
        self.out.push_str(&super::float_repr(v));
        Ok(())
    }

    fn serialize_char(self, v: char) -> Result<(), PackError> {
        let mut buf = [0u8; 4];
        self.serialize_str(v.encode_utf8(&mut buf))
    }

    fn serialize_str(self, v: &str) -> Result<(), PackError> {
        super::write_str(self.out, v);
        Ok(())
    }

    fn serialize_bytes(self, v: &[u8]) -> Result<(), PackError> {
        let mut seq = self.serialize_seq(Some(v.len()))?;
        for &byte in v {
            seq.push(&byte)?;
        }
        seq.finish();
        Ok(())
    }

    fn serialize_none(self) -> Result<(), PackError> {
        self.serialize_unit()
    }

    fn serialize_some<T: serde::Serialize + ?Sized>(self, value: &T) -> Result<(), PackError> {
        value.serialize(self)
    }

    fn serialize_unit(self) -> Result<(), PackError> {
        self.out.push_str("null");
        Ok(())
    }

    fn serialize_unit_struct(self, _name: &'static str) -> Result<(), PackError> {
        self.serialize_unit()
    }

    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
    ) -> Result<(), PackError> {
        self.serialize_str(variant)
    }

    fn serialize_newtype_struct<T: serde::Serialize + ?Sized>(
        self,
        _name: &'static str,
        value: &T,
    ) -> Result<(), PackError> {
        value.serialize(self)
    }

    fn serialize_newtype_variant<T: serde::Serialize + ?Sized>(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<(), PackError> {
        self.write_variant_open(variant);
        Serializer::serialize_child(self.out, self.sort_keys, self.level + 1, value)?;
        super::indent(self.out, self.level);
        self.out.push('}');
        Ok(())
    }

    fn serialize_seq(self, _len: Option<usize>) -> Result<SeqSerializer<'a>, PackError> {
        Ok(SeqSerializer {
            out: self.out,
            sort_keys: self.sort_keys,
            level: self.level,
            count: 0,
        })
    }

    fn serialize_tuple(self, len: usize) -> Result<SeqSerializer<'a>, PackError> {
        self.serialize_seq(Some(len))
    }

    fn serialize_tuple_struct(
        self,
        _name: &'static str,
        len: usize,
    ) -> Result<SeqSerializer<'a>, PackError> {
        self.serialize_seq(Some(len))
    }

    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
        _len: usize,
    ) -> Result<TupleVariantSerializer<'a>, PackError> {
        self.write_variant_open(variant);
        let sort_keys = self.sort_keys;
        let outer_level = self.level;
        Ok(TupleVariantSerializer {
            seq: SeqSerializer {
                out: self.out,
                sort_keys,
                level: outer_level + 1,
                count: 0,
            },
            outer_level,
        })
    }

    fn serialize_map(self, len: Option<usize>) -> Result<MapSerializer<'a>, PackError> {
        Ok(Serializer::make_map(
            self.out,
            self.sort_keys,
            self.level,
            len,
        ))
    }

    fn serialize_struct(
        self,
        _name: &'static str,
        len: usize,
    ) -> Result<MapSerializer<'a>, PackError> {
        Ok(Serializer::make_map(
            self.out,
            self.sort_keys,
            self.level,
            Some(len),
        ))
    }

    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<StructVariantSerializer<'a>, PackError> {
        self.write_variant_open(variant);
        let outer_level = self.level;
        Ok(StructVariantSerializer {
            map: Serializer::make_map(self.out, self.sort_keys, outer_level + 1, Some(len)),
            outer_level,
        })
    }
}

struct SeqSerializer<'a> {
    out: &'a mut String,
    sort_keys: bool,
    level: usize,
    count: usize,
}

impl<'a> SeqSerializer<'a> {
    fn push<T: serde::Serialize + ?Sized>(&mut self, value: &T) -> Result<(), PackError> {
        if self.count == 0 {
            self.out.push('[');
        } else {
            self.out.push(',');
        }
        super::indent(self.out, self.level + 1);
        Serializer::serialize_child(self.out, self.sort_keys, self.level + 1, value)?;
        self.count += 1;
        Ok(())
    }

    fn finish(self) -> &'a mut String {
        if self.count == 0 {
            self.out.push_str("[]");
        } else {
            super::indent(self.out, self.level);
            self.out.push(']');
        }
        self.out
    }
}

impl SerializeSeq for SeqSerializer<'_> {
    type Ok = ();
    type Error = PackError;

    fn serialize_element<T: serde::Serialize + ?Sized>(
        &mut self,
        value: &T,
    ) -> Result<(), PackError> {
        self.push(value)
    }

    fn end(self) -> Result<(), PackError> {
        self.finish();
        Ok(())
    }
}

impl SerializeTuple for SeqSerializer<'_> {
    type Ok = ();
    type Error = PackError;

    fn serialize_element<T: serde::Serialize + ?Sized>(
        &mut self,
        value: &T,
    ) -> Result<(), PackError> {
        self.push(value)
    }

    fn end(self) -> Result<(), PackError> {
        self.finish();
        Ok(())
    }
}

impl SerializeTupleStruct for SeqSerializer<'_> {
    type Ok = ();
    type Error = PackError;

    fn serialize_field<T: serde::Serialize + ?Sized>(
        &mut self,
        value: &T,
    ) -> Result<(), PackError> {
        self.push(value)
    }

    fn end(self) -> Result<(), PackError> {
        self.finish();
        Ok(())
    }
}

struct TupleVariantSerializer<'a> {
    seq: SeqSerializer<'a>,
    outer_level: usize,
}

impl SerializeTupleVariant for TupleVariantSerializer<'_> {
    type Ok = ();
    type Error = PackError;

    fn serialize_field<T: serde::Serialize + ?Sized>(
        &mut self,
        value: &T,
    ) -> Result<(), PackError> {
        self.seq.push(value)
    }

    fn end(self) -> Result<(), PackError> {
        let out = self.seq.finish();
        super::indent(out, self.outer_level);
        out.push('}');
        Ok(())
    }
}

enum MapSerializer<'a> {
    Unsorted {
        out: &'a mut String,
        level: usize,
        count: usize,
    },
    Sorted {
        out: &'a mut String,
        level: usize,
        pending_key: Option<Cow<'static, str>>,
        entries: Vec<(Cow<'static, str>, String)>,
    },
}

impl<'a> MapSerializer<'a> {
    fn write_key_prefix(out: &mut String, level: usize, count: &mut usize, key: &str) {
        if *count == 0 {
            out.push('{');
        } else {
            out.push(',');
        }
        super::indent(out, level + 1);
        super::write_str(out, key);
        out.push_str(": ");
        *count += 1;
    }

    fn push_entry<T: serde::Serialize + ?Sized>(
        &mut self,
        key: Cow<'static, str>,
        value: &T,
    ) -> Result<(), PackError> {
        match self {
            MapSerializer::Unsorted { out, level, count } => {
                Self::write_key_prefix(out, *level, count, &key);
                Serializer::serialize_child(out, false, *level + 1, value)
            }
            MapSerializer::Sorted { level, entries, .. } => {
                let mut val = String::new();
                Serializer::serialize_child(&mut val, true, *level + 1, value)?;
                entries.push((key, val));
                Ok(())
            }
        }
    }

    fn finish(self) -> Result<&'a mut String, PackError> {
        match self {
            MapSerializer::Unsorted { out, level, count } => {
                if count == 0 {
                    out.push_str("{}");
                } else {
                    super::indent(out, level);
                    out.push('}');
                }
                Ok(out)
            }
            MapSerializer::Sorted {
                out,
                level,
                pending_key,
                mut entries,
            } => {
                if pending_key.is_some() {
                    return Err(PackError(
                        "serialize_key called without serialize_value".into(),
                    ));
                }
                if entries.is_empty() {
                    out.push_str("{}");
                    return Ok(out);
                }
                entries.sort_by(|a, b| a.0.cmp(&b.0));
                if let Some(dup) = entries.windows(2).find(|w| w[0].0 == w[1].0) {
                    return Err(PackError(format!("duplicate JSON key {:?}", dup[0].0)));
                }
                out.push('{');
                for (i, (key, val)) in entries.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    super::indent(out, level + 1);
                    super::write_str(out, key);
                    out.push_str(": ");
                    out.push_str(val);
                }
                super::indent(out, level);
                out.push('}');
                Ok(out)
            }
        }
    }
}

impl SerializeMap for MapSerializer<'_> {
    type Ok = ();
    type Error = PackError;

    fn serialize_key<T: serde::Serialize + ?Sized>(&mut self, key: &T) -> Result<(), PackError> {
        let key = key.serialize(KeySerializer)?;
        match self {
            MapSerializer::Unsorted { out, level, count } => {
                Self::write_key_prefix(out, *level, count, &key);
                Ok(())
            }
            MapSerializer::Sorted { pending_key, .. } => {
                *pending_key = Some(Cow::Owned(key));
                Ok(())
            }
        }
    }

    fn serialize_value<T: serde::Serialize + ?Sized>(
        &mut self,
        value: &T,
    ) -> Result<(), PackError> {
        match self {
            MapSerializer::Unsorted { out, level, .. } => {
                Serializer::serialize_child(out, false, *level + 1, value)
            }
            MapSerializer::Sorted {
                level,
                pending_key,
                entries,
                ..
            } => {
                let key = pending_key.take().ok_or_else(|| {
                    PackError("serialize_value called without serialize_key".into())
                })?;
                let mut val = String::new();
                Serializer::serialize_child(&mut val, true, *level + 1, value)?;
                entries.push((key, val));
                Ok(())
            }
        }
    }

    fn serialize_entry<K: serde::Serialize + ?Sized, V: serde::Serialize + ?Sized>(
        &mut self,
        key: &K,
        value: &V,
    ) -> Result<(), PackError> {
        let key = key.serialize(KeySerializer)?;
        self.push_entry(Cow::Owned(key), value)
    }

    fn end(self) -> Result<(), PackError> {
        self.finish()?;
        Ok(())
    }
}

impl SerializeStruct for MapSerializer<'_> {
    type Ok = ();
    type Error = PackError;

    fn serialize_field<T: serde::Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), PackError> {
        self.push_entry(Cow::Borrowed(key), value)
    }

    fn end(self) -> Result<(), PackError> {
        self.finish()?;
        Ok(())
    }
}

struct StructVariantSerializer<'a> {
    map: MapSerializer<'a>,
    outer_level: usize,
}

impl SerializeStructVariant for StructVariantSerializer<'_> {
    type Ok = ();
    type Error = PackError;

    fn serialize_field<T: serde::Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), PackError> {
        self.map.push_entry(Cow::Borrowed(key), value)
    }

    fn end(self) -> Result<(), PackError> {
        let out = self.map.finish()?;
        super::indent(out, self.outer_level);
        out.push('}');
        Ok(())
    }
}

struct KeySerializer;

impl serde::Serializer for KeySerializer {
    type Ok = String;
    type Error = PackError;

    type SerializeSeq = serde::ser::Impossible<String, PackError>;
    type SerializeTuple = serde::ser::Impossible<String, PackError>;
    type SerializeTupleStruct = serde::ser::Impossible<String, PackError>;
    type SerializeTupleVariant = serde::ser::Impossible<String, PackError>;
    type SerializeMap = serde::ser::Impossible<String, PackError>;
    type SerializeStruct = serde::ser::Impossible<String, PackError>;
    type SerializeStructVariant = serde::ser::Impossible<String, PackError>;

    fn serialize_bool(self, v: bool) -> Result<String, PackError> {
        Ok(if v { "true" } else { "false" }.to_owned())
    }

    fn serialize_i8(self, v: i8) -> Result<String, PackError> {
        Ok(v.to_string())
    }

    fn serialize_i16(self, v: i16) -> Result<String, PackError> {
        Ok(v.to_string())
    }

    fn serialize_i32(self, v: i32) -> Result<String, PackError> {
        Ok(v.to_string())
    }

    fn serialize_i64(self, v: i64) -> Result<String, PackError> {
        Ok(v.to_string())
    }

    fn serialize_i128(self, v: i128) -> Result<String, PackError> {
        Ok(v.to_string())
    }

    fn serialize_u8(self, v: u8) -> Result<String, PackError> {
        Ok(v.to_string())
    }

    fn serialize_u16(self, v: u16) -> Result<String, PackError> {
        Ok(v.to_string())
    }

    fn serialize_u32(self, v: u32) -> Result<String, PackError> {
        Ok(v.to_string())
    }

    fn serialize_u64(self, v: u64) -> Result<String, PackError> {
        Ok(v.to_string())
    }

    fn serialize_u128(self, v: u128) -> Result<String, PackError> {
        Ok(v.to_string())
    }

    fn serialize_f32(self, _v: f32) -> Result<String, PackError> {
        Err(PackError("JSON object keys cannot be floats".into()))
    }

    fn serialize_f64(self, _v: f64) -> Result<String, PackError> {
        Err(PackError("JSON object keys cannot be floats".into()))
    }

    fn serialize_char(self, v: char) -> Result<String, PackError> {
        Ok(v.to_string())
    }

    fn serialize_str(self, v: &str) -> Result<String, PackError> {
        Ok(v.to_owned())
    }

    fn serialize_bytes(self, _v: &[u8]) -> Result<String, PackError> {
        Err(PackError("JSON object keys cannot be byte arrays".into()))
    }

    fn serialize_none(self) -> Result<String, PackError> {
        Err(PackError("JSON object keys cannot be None".into()))
    }

    fn serialize_some<T: serde::Serialize + ?Sized>(self, _value: &T) -> Result<String, PackError> {
        Err(PackError("JSON object keys cannot be Option".into()))
    }

    fn serialize_unit(self) -> Result<String, PackError> {
        Err(PackError("JSON object keys cannot be unit".into()))
    }

    fn serialize_unit_struct(self, _name: &'static str) -> Result<String, PackError> {
        Err(PackError("JSON object keys cannot be unit structs".into()))
    }

    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
    ) -> Result<String, PackError> {
        Ok(variant.to_owned())
    }

    fn serialize_newtype_struct<T: serde::Serialize + ?Sized>(
        self,
        _name: &'static str,
        value: &T,
    ) -> Result<String, PackError> {
        value.serialize(self)
    }

    fn serialize_newtype_variant<T: serde::Serialize + ?Sized>(
        self,
        _name: &'static str,
        _variant_index: u32,
        _variant: &'static str,
        _value: &T,
    ) -> Result<String, PackError> {
        Err(PackError("JSON object keys cannot be enum variants".into()))
    }

    fn serialize_seq(
        self,
        _len: Option<usize>,
    ) -> Result<serde::ser::Impossible<String, PackError>, PackError> {
        Err(PackError("JSON object keys cannot be sequences".into()))
    }

    fn serialize_tuple(
        self,
        _len: usize,
    ) -> Result<serde::ser::Impossible<String, PackError>, PackError> {
        Err(PackError("JSON object keys cannot be tuples".into()))
    }

    fn serialize_tuple_struct(
        self,
        _name: &'static str,
        _len: usize,
    ) -> Result<serde::ser::Impossible<String, PackError>, PackError> {
        Err(PackError("JSON object keys cannot be tuple structs".into()))
    }

    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        _variant: &'static str,
        _len: usize,
    ) -> Result<serde::ser::Impossible<String, PackError>, PackError> {
        Err(PackError(
            "JSON object keys cannot be tuple variants".into(),
        ))
    }

    fn serialize_map(
        self,
        _len: Option<usize>,
    ) -> Result<serde::ser::Impossible<String, PackError>, PackError> {
        Err(PackError("JSON object keys cannot be maps".into()))
    }

    fn serialize_struct(
        self,
        _name: &'static str,
        _len: usize,
    ) -> Result<serde::ser::Impossible<String, PackError>, PackError> {
        Err(PackError("JSON object keys cannot be structs".into()))
    }

    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        _variant: &'static str,
        _len: usize,
    ) -> Result<serde::ser::Impossible<String, PackError>, PackError> {
        Err(PackError(
            "JSON object keys cannot be struct variants".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde::Serialize;

    use super::*;
    use crate::json::{Json, dumps};

    #[derive(Serialize)]
    struct Inner {
        zeta: u16,
        alpha: Option<&'static str>,
    }

    #[derive(Serialize)]
    enum Variant {
        Unit,
        Newtype(i32),
        Tuple(u8, bool),
        EmptyStruct {},
        Struct { x: u8, a: &'static str },
    }

    #[derive(Serialize)]
    struct Outer {
        z_empty_vec: Vec<u8>,
        a_map: BTreeMap<&'static str, f64>,
        #[serde(flatten)]
        inner: Inner,
        variants: Vec<Variant>,
        #[serde(skip_serializing_if = "Option::is_none")]
        omitted: Option<u8>,
        present: Option<u8>,
    }

    #[test]
    fn direct_serializer_matches_json_tree_byte_for_byte() {
        let mut a_map = BTreeMap::new();
        a_map.insert("small", 1e-5);
        a_map.insert("whole", 1.0);
        let value = Outer {
            z_empty_vec: Vec::new(),
            a_map,
            inner: Inner {
                zeta: 42,
                alpha: None,
            },
            variants: vec![
                Variant::Unit,
                Variant::Newtype(-7),
                Variant::Tuple(3, true),
                Variant::EmptyStruct {},
                Variant::Struct { x: 9, a: "hi\n" },
            ],
            omitted: None,
            present: Some(5),
        };
        let via_tree = dumps(&Json::from_serialize(&value, "outer").unwrap(), true);
        let direct = dumps_serialize(&value, true).unwrap();
        assert_eq!(direct, via_tree);
    }

    #[test]
    fn unsorted_preserves_insertion_and_field_order() {
        let value = Inner {
            zeta: 2,
            alpha: Some("one"),
        };
        assert_eq!(
            dumps_serialize(&value, false).unwrap(),
            "{\n  \"zeta\": 2,\n  \"alpha\": \"one\"\n}"
        );
    }

    #[test]
    fn duplicate_keys_are_refused_when_sorting() {
        #[derive(Serialize)]
        struct DuplicateFlatten {
            alpha: u8,
            #[serde(flatten)]
            inner: Inner,
        }
        let value = DuplicateFlatten {
            alpha: 1,
            inner: Inner {
                zeta: 2,
                alpha: None,
            },
        };
        let error = dumps_serialize(&value, true).unwrap_err();
        assert!(error.0.contains("duplicate JSON key"), "{}", error.0);
        assert!(error.0.contains("alpha"), "{}", error.0);
    }
}
