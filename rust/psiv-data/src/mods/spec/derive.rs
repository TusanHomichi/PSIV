//! The kit type of one pack document, derived from the JSON Schema of the
//! serde type the game decodes it with.
//!
//! A field exists, is required, or has a range in one place only: the Rust
//! type. [`super::tables`] then says what the schema cannot: which lists are
//! keyed tables, which are grids, which fields only the pack builder writes.
//!
//! Conversion, by JSON Schema construct:
//!
//! - object with `properties`: a struct (required as the schema says);
//! - object with only `additionalProperties`: a string-keyed map, one opaque
//!   value unless [`super::tables`] makes it a keyed map table;
//! - integer: an integer within the schema's bounds (or its format's);
//! - string `enum`/`const`, or a `oneOf` of string constants: a closed set;
//! - a `oneOf` of objects sharing a constant tag field: a tagged union;
//! - `anyOf [T, null]` or `type: [T, "null"]`: nullable;
//! - array: a list (written whole by patches);
//! - anything else (untagged or externally tagged enums, recursion, `true`):
//!   one opaque value the kit writes whole and the game's decoder checks.
//!
//! `psiv-data` holds no floats, so a `number` is a spec error, never a type.

use kit_pack::num::SAFE_INT;
use kit_pack::ty::{FieldDef, StructTy, Ty, UnionTy};
use schemars::JsonSchema;
use schemars::generate::SchemaSettings;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

/// The kit type of `T`, or the schema pointers that are floats.
pub(crate) fn derived<T: JsonSchema>() -> Result<Ty, Vec<String>> {
    let generator = SchemaSettings::draft2020_12().into_generator();
    let root = generator.into_root_schema_for::<T>();
    let root = root.as_value();
    let empty = Map::new();
    let defs = root
        .get("$defs")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let mut cx = Derive {
        defs,
        stack: Vec::new(),
        at: Vec::new(),
        floats: Vec::new(),
    };
    let ty = cx.ty(root);
    if cx.floats.is_empty() {
        Ok(ty)
    } else {
        Err(cx.floats)
    }
}

struct Derive<'a> {
    defs: &'a Map<String, Value>,
    /// Definitions being converted (a recursive type is opaque).
    stack: Vec<String>,
    /// Property path, for float reports.
    at: Vec<String>,
    /// Where a `number` was found.
    floats: Vec<String>,
}

impl Derive<'_> {
    fn ty(&mut self, schema: &Value) -> Ty {
        let Some(obj) = schema.as_object() else {
            return Ty::Any;
        };
        if let Some(Value::Array(parts)) = obj.get("allOf")
            && let [one] = parts.as_slice()
            && !obj.contains_key("properties")
        {
            return self.ty(one);
        }
        if let Some(alts) = obj.get("anyOf").or_else(|| obj.get("oneOf")) {
            return alts
                .as_array()
                .map_or(Ty::Any, |alts| self.alternatives(alts));
        }
        if let Some(target) = target(obj)
            && !obj.contains_key("properties")
        {
            return self.with_def(target, |cx, def| cx.ty(def));
        }
        if let Some(c) = obj.get("const") {
            return closed(std::slice::from_ref(c));
        }
        if let Some(Value::Array(values)) = obj.get("enum") {
            return closed(values);
        }
        match obj.get("type") {
            Some(Value::String(t)) => self.typed(t, obj),
            Some(Value::Array(types)) => self.nullable_type(types, obj),
            _ => Ty::Any,
        }
    }

    fn with_def(&mut self, name: &str, f: impl FnOnce(&mut Self, &Value) -> Ty) -> Ty {
        let Some(def) = self.defs.get(name) else {
            return Ty::Any;
        };
        if self.stack.iter().any(|n| n == name) {
            return Ty::Any;
        }
        self.stack.push(name.to_owned());
        let ty = f(self, def);
        self.stack.pop();
        ty
    }

    fn typed(&mut self, t: &str, obj: &Map<String, Value>) -> Ty {
        match t {
            "boolean" => Ty::Bool,
            "integer" => integer(obj),
            "number" => {
                self.floats.push(format!("/{}", self.at.join("/")));
                Ty::Any
            }
            "string" => Ty::Str {
                max_chars: u32::MAX,
                charset: None,
            },
            "array" => self.list(obj),
            "object" => self.fields(obj).map_or(Ty::Any, Ty::Struct),
            _ => Ty::Any,
        }
    }

    /// `type: [T, "null"]`.
    fn nullable_type(&mut self, types: &[Value], obj: &Map<String, Value>) -> Ty {
        let inner: Vec<&Value> = types
            .iter()
            .filter(|t| t.as_str() != Some("null"))
            .collect();
        match inner.as_slice() {
            [Value::String(t)] if types.len() == 2 => Ty::Nullable(Box::new(self.typed(t, obj))),
            _ => Ty::Any,
        }
    }

    fn list(&mut self, obj: &Map<String, Value>) -> Ty {
        let Some(items) = obj.get("items") else {
            return Ty::Any;
        };
        if obj.contains_key("prefixItems") {
            return Ty::Any;
        }
        let max_items = obj
            .get("maxItems")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(u32::MAX);
        self.at.push("*".to_owned());
        let item = self.ty(items);
        self.at.pop();
        Ty::List {
            item: Box::new(item),
            max_items,
        }
    }

    /// The fields of an object schema (its own and a `$ref`'d struct's);
    /// `None` for a string-keyed map or a non-struct reference.
    fn fields(&mut self, obj: &Map<String, Value>) -> Option<StructTy> {
        let mut props: Map<String, Value> = Map::new();
        let mut required: BTreeSet<String> = BTreeSet::new();
        if let Some(target) = target(obj) {
            let def = self.defs.get(target)?.as_object()?;
            collect(def, &mut props, &mut required)?;
        }
        collect(obj, &mut props, &mut required)?;
        let mut fields = BTreeMap::new();
        for (name, schema) in &props {
            self.at.push(name.clone());
            let ty = self.ty(schema);
            self.at.pop();
            let field = if required.contains(name) {
                FieldDef::req(ty)
            } else {
                FieldDef::opt(ty)
            };
            fields.insert(name.clone(), field);
        }
        Some(StructTy { fields })
    }

    /// `anyOf`/`oneOf`: nullable, closed string set, tagged union, or opaque.
    fn alternatives(&mut self, alts: &[Value]) -> Ty {
        let is_null = |v: &Value| v.get("type").and_then(Value::as_str) == Some("null");
        if let [a, b] = alts {
            match (is_null(a), is_null(b)) {
                (false, true) => return Ty::Nullable(Box::new(self.ty(a))),
                (true, false) => return Ty::Nullable(Box::new(self.ty(b))),
                _ => {}
            }
        }
        let consts: Option<Vec<Value>> = alts
            .iter()
            .map(|a| {
                a.get("const")
                    .cloned()
                    .or_else(|| match a.get("enum").and_then(Value::as_array) {
                        Some(one) if one.len() == 1 => one.first().cloned(),
                        _ => None,
                    })
            })
            .collect();
        if let Some(consts) = consts {
            return closed(&consts);
        }
        self.union(alts).map_or(Ty::Any, Ty::Union)
    }

    /// A `oneOf` of objects that all carry one constant string tag field.
    fn union(&mut self, alts: &[Value]) -> Option<UnionTy> {
        let objects: Vec<&Map<String, Value>> =
            alts.iter().map(Value::as_object).collect::<Option<_>>()?;
        let tag_of = |o: &Map<String, Value>| -> Vec<(String, String)> {
            o.get("properties")
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
                .filter_map(|(k, v)| Some((k.clone(), v.get("const")?.as_str()?.to_owned())))
                .collect()
        };
        let first = tag_of(objects.first()?);
        let kind_field = first
            .iter()
            .map(|(k, _)| k)
            .find(|k| {
                objects
                    .iter()
                    .all(|o| tag_of(o).iter().any(|(t, _)| t == *k))
            })?
            .clone();
        let mut variants = BTreeMap::new();
        for o in objects {
            let tag = tag_of(o).into_iter().find(|(k, _)| *k == kind_field)?.1;
            let mut st = self.fields(o)?;
            st.fields.remove(&kind_field);
            if variants.insert(tag, st).is_some() {
                return None;
            }
        }
        // Variants must agree on every field they share.
        let mut seen: BTreeMap<&String, &FieldDef> = BTreeMap::new();
        for st in variants.values() {
            for (name, field) in &st.fields {
                if seen.insert(name, field).is_some_and(|prev| prev != field) {
                    return None;
                }
            }
        }
        Some(UnionTy {
            kind_field,
            variants,
        })
    }
}

/// The `$defs` name a `$ref` points at.
fn target(obj: &Map<String, Value>) -> Option<&str> {
    obj.get("$ref")?.as_str()?.strip_prefix("#/$defs/")
}

/// Adds an object schema's `properties` and `required` (`None` for a map).
fn collect(
    obj: &Map<String, Value>,
    props: &mut Map<String, Value>,
    required: &mut BTreeSet<String>,
) -> Option<()> {
    // A map (string or integer keys) rather than a record.
    let open = obj
        .get("additionalProperties")
        .is_some_and(|a| a.is_object() || a == &Value::Bool(true));
    if (open || obj.contains_key("patternProperties")) && !obj.contains_key("properties") {
        return None;
    }
    if let Some(p) = obj.get("properties") {
        props.extend(p.as_object()?.clone());
    }
    if let Some(r) = obj.get("required") {
        required.extend(
            r.as_array()?
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned),
        );
    }
    Some(())
}

/// A closed set of string constants (opaque if any value is not a string).
fn closed(values: &[Value]) -> Ty {
    let names: Option<BTreeSet<String>> = values
        .iter()
        .map(|v| v.as_str().map(str::to_owned))
        .collect();
    names.map_or(Ty::Any, |n| Ty::Enum(n.into_iter().collect()))
}

/// An integer within the schema's bounds, else its format's, within the
/// kit's exact range.
fn integer(obj: &Map<String, Value>) -> Ty {
    let (fmin, fmax) = match obj.get("format").and_then(Value::as_str) {
        Some("int8") => (i64::from(i8::MIN), i64::from(i8::MAX)),
        Some("uint8") => (0, i64::from(u8::MAX)),
        Some("int16") => (i64::from(i16::MIN), i64::from(i16::MAX)),
        Some("uint16") => (0, i64::from(u16::MAX)),
        Some("int32") => (i64::from(i32::MIN), i64::from(i32::MAX)),
        Some("uint32") => (0, i64::from(u32::MAX)),
        Some(f) if f.starts_with("uint") => (0, SAFE_INT),
        _ => (-SAFE_INT, SAFE_INT),
    };
    let bound = |key: &str, default: i64| {
        obj.get(key)
            .and_then(Value::as_i64)
            .unwrap_or(default)
            .clamp(-SAFE_INT, SAFE_INT)
    };
    Ty::Int {
        min: bound("minimum", fmin),
        max: bound("maximum", fmax),
    }
}

/// One document's type when several serde types each read part of it: the
/// union of their fields, required where any reader requires it.
///
/// # Errors
///
/// A field two readers type differently (the pack cannot satisfy both).
pub(crate) fn union(a: Ty, b: Ty) -> Result<Ty, String> {
    match (a, b) {
        (Ty::Struct(mut a), Ty::Struct(b)) => {
            for (name, field) in b.fields {
                let merged = match a.fields.remove(&name) {
                    None => field,
                    Some(mut have) => {
                        have.required |= field.required;
                        have.ty = union(have.ty, field.ty).map_err(|e| format!("`{name}`: {e}"))?;
                        have
                    }
                };
                a.fields.insert(name, merged);
            }
            Ok(Ty::Struct(a))
        }
        (Ty::Nullable(a), Ty::Nullable(b)) => Ok(Ty::Nullable(Box::new(union(*a, *b)?))),
        (Ty::Nullable(a), b) | (b, Ty::Nullable(a)) => Ok(Ty::Nullable(Box::new(union(*a, b)?))),
        (
            Ty::List {
                item: a,
                max_items: max_a,
            },
            Ty::List {
                item: b,
                max_items: max_b,
            },
        ) => Ok(Ty::List {
            item: Box::new(union(*a, *b)?),
            max_items: max_a.min(max_b),
        }),
        (Ty::Any, other) | (other, Ty::Any) => Ok(other),
        (a, b) if a == b => Ok(a),
        (a, b) => Err(format!("read as {a:?} and as {b:?}")),
    }
}
