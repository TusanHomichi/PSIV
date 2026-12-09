//! `serde::Serializer` for JSON object keys, accepting strings, integers,
//! booleans, chars, unit variants, and newtypes over those.

use crate::PackError;

pub(super) struct KeySerializer;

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
