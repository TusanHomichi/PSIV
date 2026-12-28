//! What a document's serde type cannot say about its patching: which lists
//! are keyed tables, which nested lists are cell grids, which string-keyed
//! maps patch key by key, and which fields only the pack builder writes.
//!
//! One row per shape, applied over the derived type ([`super::derive`]).
//! A path names struct fields from the document root, with `*` stepping into
//! the rows of a table an earlier row made.

use kit_pack::key::KeyTy;
use kit_pack::ty::{Encoding, Order, Rows, TableSpec, Ty};
use serde_json::{Value, json};

/// How one list or field is patched.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Shape {
    /// A list of records keyed by one of their fields.
    Keyed {
        /// The key field (taken out of the row, as the kit keys it).
        key: &'static str,
        /// Whether keys are the records' 0-based positions.
        dense: bool,
        /// Whether packs may add (and delete) records.
        add: bool,
        /// The table's name, for references and codec sites.
        name: Option<&'static str>,
    },
    /// A list of rows of integer cells, patched cell by cell.
    Grid {
        /// Largest cell value.
        max: i64,
    },
    /// A string-keyed map patched key by key (`Ty::Any` values).
    MapTable,
    /// A string-keyed map patched key by key with strictly typed values.
    TypedMap(fn() -> Result<Ty, Vec<String>>),
    /// Written by the pack builder only (counts the game derives, format
    /// versions); a complete value written by a patch gets `default`.
    ReadOnly {
        /// Declared default for `$add` rows and replacements.
        default: Option<fn() -> Value>,
    },
}

/// One shape at one path of one document.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Annotation {
    /// Spec document name.
    pub doc: &'static str,
    /// Struct fields from the root, `*` for table rows.
    pub path: &'static [&'static str],
    /// The shape.
    pub shape: Shape,
}

const fn keyed(
    doc: &'static str,
    path: &'static [&'static str],
    key: &'static str,
    add: bool,
) -> Annotation {
    Annotation {
        doc,
        path,
        shape: Shape::Keyed {
            key,
            dense: false,
            add,
            name: None,
        },
    }
}

const fn named(
    doc: &'static str,
    path: &'static [&'static str],
    key: &'static str,
    add: bool,
    name: &'static str,
) -> Annotation {
    Annotation {
        doc,
        path,
        shape: Shape::Keyed {
            key,
            dense: false,
            add,
            name: Some(name),
        },
    }
}

const fn dense(doc: &'static str, path: &'static [&'static str], key: &'static str) -> Annotation {
    Annotation {
        doc,
        path,
        shape: Shape::Keyed {
            key,
            dense: true,
            add: true,
            name: None,
        },
    }
}

const fn grid(doc: &'static str, path: &'static [&'static str], max: i64) -> Annotation {
    Annotation {
        doc,
        path,
        shape: Shape::Grid { max },
    }
}

const fn map(doc: &'static str, path: &'static [&'static str]) -> Annotation {
    Annotation {
        doc,
        path,
        shape: Shape::MapTable,
    }
}

const fn typed_map(
    doc: &'static str,
    path: &'static [&'static str],
    value: fn() -> Result<Ty, Vec<String>>,
) -> Annotation {
    Annotation {
        doc,
        path,
        shape: Shape::TypedMap(value),
    }
}

fn rule_str() -> Result<Ty, Vec<String>> {
    super::derive::derived::<String>()
}

fn rule_entry_list() -> Result<Ty, Vec<String>> {
    super::derive::derived::<Vec<crate::mods::rules::RuleEntryWire>>()
}

fn declarative_hook_ty() -> Result<Ty, Vec<String>> {
    super::derive::derived::<crate::mods::rules::DeclarativeHook>()
}

fn declarative_provider_ty() -> Result<Ty, Vec<String>> {
    super::derive::derived::<crate::mods::rules::DeclarativeProvider>()
}

fn wasm_provider_ty() -> Result<Ty, Vec<String>> {
    super::derive::derived::<crate::mods::rules::WasmProviderSpec>()
}

fn declarative_script_ty() -> Result<Ty, Vec<String>> {
    super::derive::derived::<crate::mods::rules::DeclarativeScript>()
}

fn metric_u16_ty() -> Result<Ty, Vec<String>> {
    super::derive::derived::<u16>()
}

fn audio_cue_spec_ty() -> Result<Ty, Vec<String>> {
    super::derive::derived::<crate::mods::presentation::AudioCueSpecWire>()
}

/// What a derived count reads before it is reconciled, as in a row an
/// overlay adds.
pub(crate) fn zero() -> Value {
    json!(0)
}

/// A count the game derives from its table (kept in step after composing,
/// [`crate::mods::derived`]).
const fn count(doc: &'static str, path: &'static [&'static str]) -> Annotation {
    Annotation {
        doc,
        path,
        shape: Shape::ReadOnly {
            default: Some(zero),
        },
    }
}

/// Spec name of the map family (`maps/*.json`).
pub(crate) const MAPS: &str = "maps";
/// Spec name of the sprite-sheet family (`sprites/*.json`).
pub(crate) const SPRITES: &str = "sprites";
/// Spec name of the declarative rules family (`rules/*.json`).
pub(crate) const RULES: &str = "rules";
/// Spec name of the presentation-only theme family (`themes/*.json`).
pub(crate) const THEMES: &str = "themes";
/// Spec name of the presentation-only audio-cue family (`audio_cues/*.json`).
pub(crate) const AUDIO_CUES: &str = "audio_cues";

/// Every shape the serde types leave implicit.
pub(crate) const ANNOTATIONS: &[Annotation] = &[
    // Battle tables.
    named("battle/enemies.json", &["enemies"], "id", true, "enemies"),
    count("battle/enemies.json", &["count"]),
    named("battle/equipment.json", &["items"], "id", true, "items"),
    count("battle/equipment.json", &["count"]),
    keyed("battle/equipment.json", &["types"], "name", false),
    keyed(
        "battle/characters.json",
        &["characters"],
        "character_id",
        false,
    ),
    keyed("battle/abilities.json", &["techniques"], "id", false),
    keyed("battle/abilities.json", &["skills"], "id", false),
    keyed("battle/abilities.json", &["enemy_skills"], "id", false),
    keyed("battle/abilities.json", &["item_effects"], "id", false),
    keyed("battle/abilities.json", &["combos"], "id", false),
    named(
        "battle/formations.json",
        &["formations"],
        "id",
        true,
        "formations",
    ),
    keyed(
        "battle/formations.json",
        &["formations", "*", "enemies"],
        "slot",
        false,
    ),
    keyed(
        "battle/formations.json",
        &["boss_formations"],
        "event_battle_index",
        true,
    ),
    keyed(
        "battle/formations.json",
        &["boss_formations", "*", "enemies"],
        "slot",
        false,
    ),
    keyed(
        "battle/formations.json",
        &["encounter_groups", "groups"],
        "group",
        false,
    ),
    keyed("battle/formations.json", &["map_bindings"], "map_id", false),
    keyed("battle/formations.json", &["position_grids"], "name", false),
    keyed(
        "battle/formations.json",
        &["inline_formations"],
        "label",
        false,
    ),
    keyed(
        "battle/formations.json",
        &["inline_formations", "*", "enemies"],
        "slot",
        false,
    ),
    grid(
        "battle/formations.json",
        &["position_grids", "*", "cells"],
        0xFF,
    ),
    count("battle/formations.json", &["formation_count"]),
    count("battle/formations.json", &["boss_formation_count"]),
    keyed("battle/levels.json", &["characters"], "character_id", false),
    keyed(
        "battle/levels.json",
        &["characters", "*", "levels"],
        "level",
        false,
    ),
    keyed(
        "battle/enemy_animations.json",
        &["animations"],
        "enemy_id",
        true,
    ),
    count("battle/enemy_animations.json", &["count"]),
    keyed(
        "battle/art/backgrounds.json",
        &["backgrounds"],
        "index",
        false,
    ),
    keyed("battle/art/command_ui.json", &["tiles"], "vram_tile", false),
    keyed(
        "battle/art/damage_digits.json",
        &["tiles"],
        "vram_tile",
        false,
    ),
    keyed("battle/art/fusion.json", &["frames"], "index", false),
    map(
        "battle/art/enemy_attacks.json",
        &["enemies", "*", "palette_overrides"],
    ),
    map(
        "battle/art/enemies.json",
        &["palette_layout", "fixed_colors"],
    ),
    map(
        "battle/art/enemies.json",
        &["palette_layout", "index_15_by_cram_line"],
    ),
    // Shops and inns.
    keyed("shops.json", &["inventories"], "index", true),
    keyed("shops.json", &["inns"], "index", true),
    keyed("shops.json", &["counters"], "id", true),
    keyed("shops.json", &["portraits"], "png", false),
    // Dialogue and windows.
    named(
        "dialogue/trees.json",
        &["trees"],
        "tree",
        true,
        "dialogue_trees",
    ),
    dense("dialogue/trees.json", &["trees", "*", "entries"], "id"),
    count("dialogue/trees.json", &["trees", "*", "entry_count"]),
    count("dialogue/trees.json", &["tree_count"]),
    count("dialogue/trees.json", &["entry_count"]),
    keyed(
        "dialogue/trees.json",
        &["talk_options", "entries"],
        "flag",
        false,
    ),
    keyed(
        "dialogue/trees.json",
        &["system_messages", "messages"],
        "id",
        false,
    ),
    keyed("dialogue/portraits.json", &["portraits"], "id", true),
    count("dialogue/portraits.json", &["count"]),
    keyed("dialogue/window.json", &["windows"], "index", false),
    keyed("dialogue/window.json", &["menu_windows"], "index", false),
    map("dialogue/window.json", &["roles"]),
    map("dialogue/font.json", &["by_char"]),
    // Field maps.
    dense(MAPS, &["npcs"], "index"),
    dense(MAPS, &["warps"], "index"),
    dense(MAPS, &["treasure_chests"], "index"),
    keyed(MAPS, &["interaction_areas"], "index", true),
    keyed(MAPS, &["custom_triggers"], "id", true),
    keyed(MAPS, &["map_updates"], "index", false),
    keyed(MAPS, &["patch_tiles", "tiles"], "index", false),
    keyed(MAPS, &["overworld_patches"], "event_flag", false),
    grid(MAPS, &["collision", "rows"], 0xF),
    grid(MAPS, &["vehicle_battle", "rows"], 0xFFFF),
    keyed(MAPS, &["layout_variants"], "png", false),
    grid(MAPS, &["layout_variants", "*", "collision", "rows"], 0xF),
    grid(
        MAPS,
        &["layout_variants", "*", "vehicle_battle", "rows"],
        0xFFFF,
    ),
    map(MAPS, &["map_update_images"]),
    map(MAPS, &["art_cycle_images"]),
    // Travel, title, ship menu, presentation.
    keyed("travel.json", &["towns"], "town_flag", false),
    keyed("travel.json", &["dungeons"], "index", false),
    keyed("travel.json", &["world_maps"], "name", false),
    keyed("title/sound_test.json", &["tracks"], "index", false),
    map("title/palette_cycle.json", &["frames"]),
    keyed("ship_menu/ship_menu.json", &["windows"], "id", false),
    keyed("ship_menu/ship_menu.json", &["place_windows"], "id", false),
    keyed("presentation/panels.json", &["panels"], "id", true),
    // Sound tables.
    keyed("sound/music.json", &["records", "records"], "id", false),
    keyed(
        "sound/music.json",
        &["records", "records", "*", "tracks"],
        "track_id",
        false,
    ),
    keyed(
        "sound/music.json",
        &["records", "records", "*", "voices"],
        "index",
        false,
    ),
    keyed(
        "sound/sfx.json",
        &["records", "regular", "records"],
        "id",
        false,
    ),
    keyed(
        "sound/sfx.json",
        &["records", "regular", "records", "*", "tracks"],
        "track_id",
        false,
    ),
    keyed(
        "sound/sfx.json",
        &["records", "regular", "records", "*", "voices"],
        "index",
        false,
    ),
    keyed(
        "sound/sfx.json",
        &["records", "special", "records"],
        "id",
        false,
    ),
    keyed(
        "sound/sfx.json",
        &["records", "special", "records", "*", "tracks"],
        "track_id",
        false,
    ),
    keyed(
        "sound/sfx.json",
        &["records", "special", "records", "*", "voices"],
        "index",
        false,
    ),
    // Sprite sheets.
    keyed(SPRITES, &["sheets"], "id", true),
    count(SPRITES, &["sheet_count"]),
    // Declarative mod rules (`rules/*.json`).
    typed_map(RULES, &["formulas"], rule_str),
    typed_map(RULES, &["rule_tables"], rule_entry_list),
    typed_map(RULES, &["hooks"], declarative_hook_ty),
    typed_map(RULES, &["providers"], declarative_provider_ty),
    typed_map(RULES, &["wasm_providers"], wasm_provider_ty),
    typed_map(RULES, &["scripts"], declarative_script_ty),
    // Presentation-only UI themes (`themes/*.json`) and audio cues (`audio_cues/*.json`).
    typed_map(THEMES, &["colors"], rule_str),
    typed_map(THEMES, &["spacing"], metric_u16_ty),
    typed_map(THEMES, &["borders"], metric_u16_ty),
    typed_map(THEMES, &["fonts"], rule_str),
    typed_map(AUDIO_CUES, &["cues"], audio_cue_spec_ty),
];

/// Applies every annotation of `doc` to `root`.
///
/// # Errors
///
/// Every annotation whose path or shape does not fit the derived type.
pub(crate) fn annotate(doc: &str, root: &mut Ty) -> Result<(), Vec<String>> {
    let errors: Vec<String> = ANNOTATIONS
        .iter()
        .filter(|a| a.doc == doc)
        .filter_map(|a| {
            apply(root, a.path, a.shape)
                .err()
                .map(|e| format!("{doc} {:?}: {e}", a.path))
        })
        .collect();
    if !errors.is_empty() {
        return Err(errors);
    }
    if let Ty::Struct(st) = root
        && let Some(f) = st.fields.get_mut("format_version")
    {
        // The builder's: a document an overlay adds takes the current one.
        f.access = kit_pack::ty::Access::ReadOnly;
        f.default = Some(serde_json::json!(crate::PACK_FORMAT_VERSION));
    }
    Ok(())
}

fn apply(ty: &mut Ty, path: &[&str], shape: Shape) -> Result<(), String> {
    let Some((step, rest)) = path.split_first() else {
        return Err("empty path".into());
    };
    if *step == "*" {
        return match ty {
            Ty::Table(t) => match &mut t.rows {
                Rows::Uniform(row) => apply(row, rest, shape),
                Rows::BySlot(_) => Err("`*` into slot rows".into()),
            },
            // The items of a list a patch writes whole: the shape still
            // types what it writes.
            Ty::List { item, .. } => apply(item, rest, shape),
            _ => Err("`*` outside a table or list".into()),
        };
    }
    let ty = match ty {
        Ty::Nullable(inner) => inner.as_mut(),
        other => other,
    };
    let Ty::Struct(st) = ty else {
        return Err(format!("`{step}` is not a struct field"));
    };
    let field = st
        .fields
        .get_mut(*step)
        .ok_or_else(|| format!("no field `{step}`"))?;
    if !rest.is_empty() {
        return apply(&mut field.ty, rest, shape);
    }
    match shape {
        Shape::ReadOnly { default } => {
            field.access = kit_pack::ty::Access::ReadOnly;
            field.default = default.map(|d| d());
            Ok(())
        }
        Shape::Keyed {
            key,
            dense,
            add,
            name,
        } => in_nullable(&mut field.ty, |ty| keyed_table(ty, key, dense, add, name)),
        Shape::Grid { max } => in_nullable(&mut field.ty, |ty| cell_grid(ty, max)),
        Shape::MapTable => in_nullable(&mut field.ty, map_table),
        Shape::TypedMap(value_ty) => in_nullable(&mut field.ty, |ty| typed_map_table(ty, value_ty)),
    }
}

fn in_nullable(ty: &mut Ty, f: impl FnOnce(&Ty) -> Result<Ty, String>) -> Result<(), String> {
    let target = match ty {
        Ty::Nullable(inner) => inner.as_mut(),
        other => other,
    };
    *target = f(target)?;
    Ok(())
}

fn keyed_table(
    ty: &Ty,
    key: &str,
    dense: bool,
    add: bool,
    name: Option<&str>,
) -> Result<Ty, String> {
    let Ty::List { item, .. } = ty else {
        return Err(format!("not a list: {ty:?}"));
    };
    let Ty::Struct(row) = item.as_ref() else {
        return Err("rows are not structs".into());
    };
    let mut row = row.clone();
    let key_field = row
        .fields
        .remove(key)
        .ok_or_else(|| format!("rows have no key field `{key}`"))?;
    // A key a shared record type leaves optional (a formation's `id`, absent
    // on boss formations) is required in the table it keys.
    let key_ty = match key_field.ty {
        Ty::Nullable(inner) => *inner,
        other => other,
    };
    let key_ty = match key_ty {
        Ty::Int { max, .. } => {
            let digits = u8::try_from(max.max(1).ilog10() + 1).unwrap_or(15).min(15);
            KeyTy::int(digits)
        }
        // Builder-written string keys (track ids such as `music:81:fm:0`,
        // sheet ids, pack paths) are printable ASCII, not identifiers.
        Ty::Str { .. } => KeyTy::text(u8::MAX),
        other => return Err(format!("key field `{key}` is {other:?}")),
    };
    Ok(Ty::Table(Box::new(TableSpec {
        name: name.map(str::to_owned),
        key: key_ty,
        encoding: Encoding::KeyedArray {
            key_fields: vec![key.to_owned()],
            order: if dense { Order::Dense } else { Order::Stable },
        },
        rows: Rows::Uniform(Ty::Struct(row)),
        add,
        delete: add,
        min_rows: 0,
        max_rows: None,
    })))
}

fn cell_grid(ty: &Ty, max: i64) -> Result<Ty, String> {
    let Ty::List { item, .. } = ty else {
        return Err(format!("not a list of rows: {ty:?}"));
    };
    if !matches!(item.as_ref(), Ty::List { .. } | Ty::Any | Ty::Str { .. }) {
        return Err(format!("rows are {item:?}"));
    }
    Ok(Ty::Grid {
        cell: Box::new(Ty::Int { min: 0, max }),
        max_dim: u32::from(u16::MAX),
    })
}

fn map_table(ty: &Ty) -> Result<Ty, String> {
    let row = match ty {
        Ty::Any => Ty::Any,
        other => return Err(format!("not a string-keyed map: {other:?}")),
    };
    Ok(Ty::Table(Box::new(TableSpec {
        name: None,
        key: KeyTy::text(u8::MAX),
        encoding: Encoding::MapObject,
        rows: Rows::Uniform(row),
        add: true,
        delete: true,
        min_rows: 0,
        max_rows: None,
    })))
}

fn typed_map_table(ty: &Ty, value_ty: fn() -> Result<Ty, Vec<String>>) -> Result<Ty, String> {
    if !matches!(ty, Ty::Any) {
        return Err(format!("not a string-keyed map: {ty:?}"));
    }
    let row = value_ty().map_err(|floats| format!("floats at {floats:?}"))?;
    Ok(Ty::Table(Box::new(TableSpec {
        name: None,
        key: KeyTy::text(u8::MAX),
        encoding: Encoding::MapObject,
        rows: Rows::Uniform(row),
        add: true,
        delete: true,
        min_rows: 0,
        max_rows: None,
    })))
}
