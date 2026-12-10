//! PSIV's pack spec: every ID-keyed table array, 2D cell grid, free-form map
//! and derived count in the runtime pack, as data the `kit_pack` engine reads.
//!
//! Shared between the overlay, schema generation, and the schema/pack guard
//! tests so a field rename cannot silently drift away from the actual pack
//! schema.

use kit_pack::{
    CellGridSpec, CellValueKind, CountRule, DerivedCountSpec, DynamicMapSpec, FilePattern,
    KeyedArraySpec, PackSpec,
};

/// PSIV's pack: its tables, grids, maps and counts.
pub(crate) static PACK_SPEC: PackSpec = PackSpec {
    keyed_arrays: KEYED_ARRAYS,
    cell_grids: CELL_GRIDS,
    dynamic_maps: DYNAMIC_MAPS,
    derived_counts: DERIVED_COUNTS,
    pack_manifest: "manifest.json",
};

pub(crate) const MAPS_JSON: FilePattern = FilePattern::Prefix {
    prefix: "maps/",
    suffix: ".json",
};

pub(crate) const SPRITES_JSON: FilePattern = FilePattern::Prefix {
    prefix: "sprites/",
    suffix: ".json",
};

/// Every pack table array that supports sparse ID-keyed patching and diffing.
pub(crate) const KEYED_ARRAYS: &[KeyedArraySpec] = &[
    // Battle tables
    KeyedArraySpec::additive(
        FilePattern::Exact("battle/enemies.json"),
        &["enemies"],
        "id",
    ),
    KeyedArraySpec::additive(
        FilePattern::Exact("battle/equipment.json"),
        &["items"],
        "id",
    ),
    KeyedArraySpec::edit_only(
        FilePattern::Exact("battle/equipment.json"),
        &["types"],
        "name",
    ),
    KeyedArraySpec::edit_only(
        FilePattern::Exact("battle/characters.json"),
        &["characters"],
        "character_id",
    ),
    KeyedArraySpec::edit_only(
        FilePattern::Exact("battle/abilities.json"),
        &["techniques"],
        "id",
    ),
    KeyedArraySpec::edit_only(
        FilePattern::Exact("battle/abilities.json"),
        &["skills"],
        "id",
    ),
    KeyedArraySpec::edit_only(
        FilePattern::Exact("battle/abilities.json"),
        &["enemy_skills"],
        "id",
    ),
    KeyedArraySpec::edit_only(
        FilePattern::Exact("battle/abilities.json"),
        &["item_effects"],
        "id",
    ),
    KeyedArraySpec::edit_only(
        FilePattern::Exact("battle/abilities.json"),
        &["combos"],
        "id",
    ),
    KeyedArraySpec::additive(
        FilePattern::Exact("battle/formations.json"),
        &["formations"],
        "id",
    ),
    KeyedArraySpec::edit_only(
        FilePattern::Exact("battle/formations.json"),
        &["formations", "*", "enemies"],
        "slot",
    ),
    KeyedArraySpec::additive(
        FilePattern::Exact("battle/formations.json"),
        &["boss_formations"],
        "event_battle_index",
    ),
    KeyedArraySpec::edit_only(
        FilePattern::Exact("battle/formations.json"),
        &["boss_formations", "*", "enemies"],
        "slot",
    ),
    KeyedArraySpec::edit_only(
        FilePattern::Exact("battle/formations.json"),
        &["inline_formations"],
        "label",
    ),
    KeyedArraySpec::edit_only(
        FilePattern::Exact("battle/formations.json"),
        &["inline_formations", "*", "enemies"],
        "slot",
    ),
    KeyedArraySpec::edit_only(
        FilePattern::Exact("battle/formations.json"),
        &["encounter_groups", "groups"],
        "group",
    ),
    KeyedArraySpec::edit_only(
        FilePattern::Exact("battle/formations.json"),
        &["map_bindings"],
        "map_id",
    ),
    KeyedArraySpec::edit_only(
        FilePattern::Exact("battle/formations.json"),
        &["position_grids"],
        "name",
    ),
    KeyedArraySpec::edit_only(
        FilePattern::Exact("battle/levels.json"),
        &["characters"],
        "character_id",
    ),
    KeyedArraySpec::edit_only(
        FilePattern::Exact("battle/levels.json"),
        &["characters", "*", "levels"],
        "level",
    ),
    KeyedArraySpec::additive(
        FilePattern::Exact("battle/enemy_animations.json"),
        &["animations"],
        "enemy_id",
    ),
    KeyedArraySpec::edit_only(
        FilePattern::Exact("battle/art/backgrounds.json"),
        &["backgrounds"],
        "index",
    ),
    KeyedArraySpec::edit_only(
        FilePattern::Exact("battle/art/command_ui.json"),
        &["tiles"],
        "vram_tile",
    ),
    KeyedArraySpec::edit_only(
        FilePattern::Exact("battle/art/damage_digits.json"),
        &["tiles"],
        "vram_tile",
    ),
    KeyedArraySpec::edit_only(
        FilePattern::Exact("battle/art/fusion.json"),
        &["frames"],
        "index",
    ),
    // Shops & inns
    KeyedArraySpec::additive(FilePattern::Exact("shops.json"), &["inventories"], "index"),
    KeyedArraySpec::additive(FilePattern::Exact("shops.json"), &["inns"], "index"),
    KeyedArraySpec::additive(FilePattern::Exact("shops.json"), &["counters"], "id"),
    KeyedArraySpec::edit_only(FilePattern::Exact("shops.json"), &["portraits"], "png"),
    // Dialogue & windows
    KeyedArraySpec::additive(
        FilePattern::Exact("dialogue/trees.json"),
        &["trees"],
        "tree",
    ),
    KeyedArraySpec::additive_dense(
        FilePattern::Exact("dialogue/trees.json"),
        &["trees", "*", "entries"],
        "id",
    ),
    KeyedArraySpec::edit_only(
        FilePattern::Exact("dialogue/trees.json"),
        &["talk_options", "entries"],
        "flag",
    ),
    KeyedArraySpec::edit_only(
        FilePattern::Exact("dialogue/trees.json"),
        &["system_messages", "messages"],
        "id",
    ),
    KeyedArraySpec::additive(
        FilePattern::Exact("dialogue/portraits.json"),
        &["portraits"],
        "id",
    ),
    KeyedArraySpec::edit_only(
        FilePattern::Exact("dialogue/window.json"),
        &["windows"],
        "index",
    ),
    KeyedArraySpec::edit_only(
        FilePattern::Exact("dialogue/window.json"),
        &["menu_windows"],
        "index",
    ),
    // Field maps
    KeyedArraySpec::additive_dense(MAPS_JSON, &["npcs"], "index"),
    KeyedArraySpec::additive_dense(MAPS_JSON, &["warps"], "index"),
    KeyedArraySpec::additive_dense(MAPS_JSON, &["treasure_chests"], "index"),
    KeyedArraySpec::additive(MAPS_JSON, &["interaction_areas"], "index"),
    KeyedArraySpec::additive_mod_only(MAPS_JSON, &["custom_triggers"], "id"),
    KeyedArraySpec::edit_only(MAPS_JSON, &["map_updates"], "index"),
    KeyedArraySpec::edit_only(MAPS_JSON, &["layout_variants"], "png"),
    KeyedArraySpec::edit_only(MAPS_JSON, &["patch_tiles", "tiles"], "index"),
    KeyedArraySpec::edit_only(MAPS_JSON, &["overworld_patches"], "event_flag"),
    // Travel, title, ship menu, presentation
    KeyedArraySpec::edit_only(FilePattern::Exact("travel.json"), &["towns"], "town_flag"),
    KeyedArraySpec::edit_only(FilePattern::Exact("travel.json"), &["dungeons"], "index"),
    KeyedArraySpec::edit_only(FilePattern::Exact("travel.json"), &["world_maps"], "name"),
    KeyedArraySpec::edit_only(
        FilePattern::Exact("title/sound_test.json"),
        &["tracks"],
        "index",
    ),
    KeyedArraySpec::edit_only(
        FilePattern::Exact("ship_menu/ship_menu.json"),
        &["windows"],
        "id",
    ),
    KeyedArraySpec::edit_only(
        FilePattern::Exact("ship_menu/ship_menu.json"),
        &["place_windows"],
        "id",
    ),
    KeyedArraySpec::additive(
        FilePattern::Exact("presentation/panels.json"),
        &["panels"],
        "id",
    ),
    // Sound tables
    KeyedArraySpec::edit_only(
        FilePattern::Exact("sound/music.json"),
        &["records", "records"],
        "id",
    ),
    KeyedArraySpec::edit_only(
        FilePattern::Exact("sound/music.json"),
        &["records", "records", "*", "tracks"],
        "track_id",
    ),
    KeyedArraySpec::edit_only(
        FilePattern::Exact("sound/music.json"),
        &["records", "records", "*", "voices"],
        "index",
    ),
    KeyedArraySpec::edit_only(
        FilePattern::Exact("sound/sfx.json"),
        &["records", "regular", "records"],
        "id",
    ),
    KeyedArraySpec::edit_only(
        FilePattern::Exact("sound/sfx.json"),
        &["records", "regular", "records", "*", "tracks"],
        "track_id",
    ),
    KeyedArraySpec::edit_only(
        FilePattern::Exact("sound/sfx.json"),
        &["records", "regular", "records", "*", "voices"],
        "index",
    ),
    KeyedArraySpec::edit_only(
        FilePattern::Exact("sound/sfx.json"),
        &["records", "special", "records"],
        "id",
    ),
    KeyedArraySpec::edit_only(
        FilePattern::Exact("sound/sfx.json"),
        &["records", "special", "records", "*", "tracks"],
        "track_id",
    ),
    KeyedArraySpec::edit_only(
        FilePattern::Exact("sound/sfx.json"),
        &["records", "special", "records", "*", "voices"],
        "index",
    ),
    // Sprite sheets
    KeyedArraySpec::additive(SPRITES_JSON, &["sheets"], "id"),
];

/// Every free-form object map: JSON objects that map arbitrary user/asset
/// keys rather than fixed struct fields.
const DYNAMIC_MAPS: &[DynamicMapSpec] = &[
    DynamicMapSpec {
        file: MAPS_JSON,
        path: &["map_update_images"],
    },
    DynamicMapSpec {
        file: MAPS_JSON,
        path: &["art_cycle_images"],
    },
    DynamicMapSpec {
        file: FilePattern::Exact("dialogue/font.json"),
        path: &["by_char"],
    },
    DynamicMapSpec {
        file: FilePattern::Exact("dialogue/window.json"),
        path: &["roles"],
    },
    DynamicMapSpec {
        file: FilePattern::Exact("title/palette_cycle.json"),
        path: &["frames"],
    },
    DynamicMapSpec {
        file: FilePattern::Exact("battle/art/enemy_attacks.json"),
        path: &["enemies", "*", "palette_overrides"],
    },
    DynamicMapSpec {
        file: FilePattern::Exact("battle/art/enemies.json"),
        path: &["palette_layout", "fixed_colors"],
    },
    DynamicMapSpec {
        file: FilePattern::Exact("battle/art/enemies.json"),
        path: &["palette_layout", "index_15_by_cram_line"],
    },
];

/// Table-level count fields (`count`, `formation_count`,
/// `boss_formation_count`, `tree_count`, `entry_count`, `sheet_count`) kept
/// consistent when `"$add"` / `"$delete"` resizes a table.
const DERIVED_COUNTS: &[DerivedCountSpec] = &[
    DerivedCountSpec {
        file: FilePattern::Exact("battle/enemies.json"),
        path: &[],
        rules: &[CountRule::Length {
            table: "enemies",
            count: "count",
        }],
    },
    DerivedCountSpec {
        file: FilePattern::Exact("battle/enemy_animations.json"),
        path: &[],
        rules: &[CountRule::Length {
            table: "animations",
            count: "count",
        }],
    },
    DerivedCountSpec {
        file: FilePattern::Exact("battle/equipment.json"),
        path: &[],
        rules: &[CountRule::Length {
            table: "items",
            count: "count",
        }],
    },
    DerivedCountSpec {
        file: FilePattern::Exact("battle/formations.json"),
        path: &[],
        rules: &[
            CountRule::Length {
                table: "formations",
                count: "formation_count",
            },
            CountRule::Length {
                table: "boss_formations",
                count: "boss_formation_count",
            },
        ],
    },
    DerivedCountSpec {
        file: FilePattern::Exact("dialogue/portraits.json"),
        path: &[],
        rules: &[CountRule::Length {
            table: "portraits",
            count: "count",
        }],
    },
    DerivedCountSpec {
        file: SPRITES_JSON,
        path: &[],
        rules: &[CountRule::Length {
            table: "sheets",
            count: "sheet_count",
        }],
    },
    DerivedCountSpec {
        file: FilePattern::Exact("dialogue/trees.json"),
        path: &["trees", "*"],
        rules: &[CountRule::Length {
            table: "entries",
            count: "entry_count",
        }],
    },
    DerivedCountSpec {
        file: FilePattern::Exact("dialogue/trees.json"),
        path: &[],
        rules: &[
            CountRule::Length {
                table: "trees",
                count: "tree_count",
            },
            CountRule::NestedLength {
                table: "trees",
                nested: "entries",
                count: "entry_count",
            },
        ],
    },
];

/// 4-bit retail collision nibble (`0..=15`); base rows may be numeric arrays
/// or hex-nibble strings (`Collision` serialization format).
const COLLISION_NIBBLE: CellValueKind = CellValueKind {
    max: 0xF,
    label: "4-bit collision code (0..=15)",
    hex_rows: true,
};

/// 4-bit collision nibble in numeric rows only: a layout variant's
/// `VariantCollision.rows` is `Vec<Vec<u8>>`, which reads no hex strings.
const NUMERIC_NIBBLE: CellValueKind = CellValueKind {
    max: 0xF,
    label: "4-bit collision code (0..=15)",
    hex_rows: false,
};

/// Unsigned 8-bit cell code (`0..=255`).
const U8_CELL: CellValueKind = CellValueKind {
    max: 0xFF,
    label: "u8 cell code (0..=255)",
    hex_rows: false,
};

/// Unsigned 16-bit chunk/tile code (`0..=65535`).
const U16_CHUNK: CellValueKind = CellValueKind {
    max: 0xFFFF,
    label: "u16 chunk id (0..=65535)",
    hex_rows: false,
};

/// Every 2D tile/cell grid in the runtime pack that supports sparse cell-level
/// patching and diffing: map collision grids (`collision.rows`,
/// `layout_variants.*.collision.rows`), raw chunk grids (`vehicle_battle.rows`,
/// `layout_variants.*.vehicle_battle.rows`), and overworld encounter grids
/// (`position_grids.*.cells`).
pub(crate) const CELL_GRIDS: &[CellGridSpec] = &[
    CellGridSpec {
        file: MAPS_JSON,
        path: &["collision", "rows"],
        kind: COLLISION_NIBBLE,
    },
    CellGridSpec {
        file: MAPS_JSON,
        path: &["vehicle_battle", "rows"],
        kind: U16_CHUNK,
    },
    CellGridSpec {
        file: MAPS_JSON,
        path: &["layout_variants", "*", "collision", "rows"],
        kind: NUMERIC_NIBBLE,
    },
    CellGridSpec {
        file: MAPS_JSON,
        path: &["layout_variants", "*", "vehicle_battle", "rows"],
        kind: U16_CHUNK,
    },
    CellGridSpec {
        file: FilePattern::Exact("battle/formations.json"),
        path: &["position_grids", "*", "cells"],
        kind: U8_CELL,
    },
];
