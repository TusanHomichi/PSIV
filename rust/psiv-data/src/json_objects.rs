// Serde's derived struct decoder also accepts positional arrays. Replay
// evidence requires named fields at every level. Route only map input to the
// derive, preserving its duplicate, unknown and missing field diagnostics.
macro_rules! json_objects {
    ($($record:ident $(<$param:ident>)?),+ $(,)?) => {$(
        impl$(<$param: serde::Serialize>)? serde::Serialize for $record$(<$param>)? {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                $record::serialize(self, serializer)
            }
        }

        impl<'de $(, $param: serde::Deserialize<'de>)?> serde::Deserialize<'de> for $record$(<$param>)? {
            fn deserialize<D: serde::Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
                struct Object<T>(std::marker::PhantomData<T>);
                impl<'de $(, $param: serde::Deserialize<'de>)?> serde::de::Visitor<'de> for Object<$record$(<$param>)?> {
                    type Value = $record$(<$param>)?;

                    fn expecting(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                        out.write_str(concat!(stringify!($record), " object"))
                    }

                    fn visit_map<Fields: serde::de::MapAccess<'de>>(self, map: Fields) -> Result<Self::Value, Fields::Error> {
                        $record::deserialize(serde::de::value::MapAccessDeserializer::new(map))
                    }
                }
                input.deserialize_map(Object::<Self>(std::marker::PhantomData))
            }
        }
    )+};
}

pub(crate) use json_objects;
