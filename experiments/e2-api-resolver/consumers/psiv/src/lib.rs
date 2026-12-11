//! PSIV-shaped consumer of `reborn-kit`, written against the kit's public
//! API only: numeric ids, dense tables, the dialogue `replace`/`lines`
//! shorthands, the map-art palette redirect, a namespaced `mod.json` block,
//! the presentation policy that decides art-only saves, and settings
//! migration from PSIV's v1 and v2 layouts.
//!
//! Every table, record and value here is invented for the spike; nothing
//! is read from or modeled on cartridge data beyond its shape.

pub mod codecs;
pub mod settings;

use reborn_kit::{
    AssetPattern, Content, ContentSchema, FileSet, GameExt, KeyField, KeyKind, PresentationPolicy,
    ReadOnlyField, RelPath, TableHandle, TableLayout, TableSpec, Typed,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// `mod.json` `"game": { "psiv": { ... } }`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PsivExt {
    /// Map a new game starts on (changes what a save means).
    #[serde(default)]
    pub entry_map: Option<u16>,
}

impl GameExt for PsivExt {
    const NAMESPACE: &'static str = "psiv";

    fn affects_saves(&self) -> bool {
        self.entry_map.is_some()
    }
}

/// An item (dense, id = index).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Item {
    /// Index.
    pub id: u16,
    /// Display name.
    pub name: String,
    /// Shop price.
    pub price: u32,
    /// Free-form tags.
    #[serde(default)]
    pub tags: Vec<String>,
}

/// One dialogue segment: text or a control code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Segment {
    /// Literal text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Control byte, as written in the table.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// Control name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ctrl: Option<String>,
    /// Control operands.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operands: Option<Vec<u8>>,
}

/// How a dialogue page ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PageEnd {
    /// Waits for input, then the next page.
    Wait,
    /// Ends the entry.
    End,
}

/// One dialogue page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Page {
    /// Lines.
    pub lines: Vec<String>,
    /// How it ends.
    pub end: PageEnd,
}

/// One dialogue entry (dense, id = index).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dialogue {
    /// Index.
    pub id: u16,
    /// Flattened text.
    pub text: String,
    /// Segments.
    pub segments: Vec<Segment>,
    /// Pages.
    pub pages: Vec<Page>,
}

/// One map (a file per record).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MapRecord {
    /// Map id.
    pub id: u16,
    /// Display name.
    pub name: String,
    /// Width in tiles.
    pub width: u16,
    /// Height in tiles.
    pub height: u16,
    /// Live-palette redirects: art image -> pre-indexed copy.
    #[serde(default)]
    pub map_update_images: BTreeMap<String, String>,
}

/// One row of the build manifest (`manifest.json`, the game's own build
/// record; unrelated to the pack descriptor `mod.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuiltMap {
    /// Map id.
    pub id: u16,
    /// File in the pack.
    pub file: String,
    /// Hash of the source the builder read.
    pub source_sha1: String,
}

/// `items.json`: a dense array; packs may append.
pub static ITEMS: TableSpec = TableSpec {
    allow_add: true,
    ..TableSpec::new(
        "items",
        FileSet::File("items.json"),
        TableLayout::KeyedArray {
            at: "",
            keys: &[KeyField {
                name: "id",
                kind: KeyKind::Int,
            }],
            dense: true,
        },
    )
};

/// `text/dialogue.json`: a dense array with both shorthands.
pub static DIALOGUE: TableSpec = TableSpec {
    allow_add: true,
    codecs: &[&codecs::DialogueCodec],
    ..TableSpec::new(
        "dialogue",
        FileSet::File("text/dialogue.json"),
        TableLayout::KeyedArray {
            at: "/entries",
            keys: &[KeyField {
                name: "id",
                kind: KeyKind::Int,
            }],
            dense: true,
        },
    )
};

/// `maps/*.json`: one file per map, with the palette shorthand.
pub static MAPS: TableSpec = TableSpec {
    codecs: &[&codecs::PaletteCodec],
    ..TableSpec::new(
        "maps",
        FileSet::Dir {
            dir: "maps",
            ext: "json",
        },
        TableLayout::FilePerRecord {
            key: KeyField {
                name: "id",
                kind: KeyKind::Int,
            },
        },
    )
};

/// `manifest.json`: the build record; hashes are code-backed.
pub static BUILD_MANIFEST: TableSpec = TableSpec {
    read_only: &[ReadOnlyField {
        field: "/source_sha1",
        capability: "written by the pack builder from its input",
    }],
    ..TableSpec::new(
        "build_manifest",
        FileSet::File("manifest.json"),
        TableLayout::KeyedArray {
            at: "/maps",
            keys: &[KeyField {
                name: "id",
                kind: KeyKind::Int,
            }],
            dense: false,
        },
    )
};

/// Map art and portraits cannot change game state.
pub static PRESENTATION: PresentationPolicy = PresentationPolicy {
    patterns: &[
        AssetPattern {
            dir: "maps",
            extensions: &["png"],
        },
        AssetPattern {
            dir: "portraits",
            extensions: &["png"],
        },
        AssetPattern {
            dir: "music",
            extensions: &["ogg", "vgm"],
        },
    ],
};

/// Typed handles to every table.
#[derive(Debug, Clone, Copy)]
pub struct Tables {
    /// Items.
    pub items: TableHandle<Item>,
    /// Dialogue.
    pub dialogue: TableHandle<Dialogue>,
    /// Maps.
    pub maps: TableHandle<MapRecord>,
    /// Build manifest.
    pub build_manifest: TableHandle<BuiltMap>,
}

/// The PSIV content schema.
#[must_use]
pub fn schema() -> (ContentSchema, Tables) {
    let mut schema = ContentSchema::new();
    let tables = Tables {
        items: schema.table(&ITEMS, Typed::<Item>::new()),
        dialogue: schema.table(&DIALOGUE, Typed::<Dialogue>::new()),
        maps: schema.table(&MAPS, Typed::<MapRecord>::new()),
        build_manifest: schema.table(&BUILD_MANIFEST, Typed::<BuiltMap>::new()),
    };
    schema.validate().expect("valid schema");
    (schema, tables)
}

/// Where the renderer reads a map image from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MapImage {
    /// The pre-indexed copy (live palette).
    Indexed(String),
    /// The art itself (baked colours, or a pack's replacement art).
    Art(String),
}

/// Resolves a map image from the records and the asset layering, without
/// mutating records: a redirect whose index copy is older than the art (or
/// absent while the art was replaced) is stale and the art wins. This keeps
/// an art-only pack presentation-only.
#[must_use]
pub fn map_image(content: &Content, map: &MapRecord, image: &str) -> MapImage {
    let Some(index) = map.map_update_images.get(image) else {
        return MapImage::Art(image.to_owned());
    };
    let layer = |p: &str| {
        RelPath::parse(p)
            .ok()
            .and_then(|p| content.assets.get(&p))
            .map(|a| a.layer)
    };
    match (layer(image), layer(index)) {
        (Some(art), Some(idx)) if idx >= art => MapImage::Indexed(index.clone()),
        (Some(_), _) => MapImage::Art(image.to_owned()),
        (None, _) => MapImage::Indexed(index.clone()),
    }
}
