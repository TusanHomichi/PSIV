//! The kit type of one pack document, derived from the JSON Schema of the
//! serde type the game decodes it with via [`kit_pack::ty::ty_from_schema`].
//!
//! A field exists, is required, or has a range in one place only: the Rust
//! type. [`super::tables`] then says what the schema cannot: which lists are
//! keyed tables, which are grids, which fields only the pack builder writes.
//!
//! `psiv-data` holds no floats, so a `number` is a spec error, never a type.

use kit_pack::ty::{SchemaDeriveOptions, Ty, ty_from_schema, union_ty};
use schemars::JsonSchema;
use schemars::generate::SchemaSettings;

/// The kit type of `T`, or the schema pointers that are floats.
pub(crate) fn derived<T: JsonSchema>() -> Result<Ty, Vec<String>> {
    let generator = SchemaSettings::draft2020_12().into_generator();
    let root = generator.into_root_schema_for::<T>();
    ty_from_schema(root.as_value(), &SchemaDeriveOptions::default()).into_strict_int()
}

/// One document's type when several serde types each read part of it: the
/// union of their fields, required where any reader requires it.
///
/// # Errors
///
/// A field two readers type differently (the pack cannot satisfy both).
pub(crate) fn union(a: Ty, b: Ty) -> Result<Ty, String> {
    union_ty(a, b).map_err(|e| e.to_string())
}
