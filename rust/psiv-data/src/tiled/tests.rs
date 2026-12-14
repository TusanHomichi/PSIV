//! Round-trip and validation tests for the Tiled `.tmj` 1.10 <-> PSIV sparse patch converter.

use serde_json::{Value, json};

use crate::collision::CollisionType;
use crate::map::{CellPos, ContentsType, Direction};
use crate::mods::test_fixtures::overlay_json;
use crate::mods::{audit_mod_shareability, init_mod_dir, load_paths};
use crate::{GameData, MapId};

use super::{
    COLLISION_FIRST_GID, COLLISION_TILESET_NAME, TILED_VERSION, TiledLayerData, TiledMap,
    TiledObject, export_map_to_tmj, export_pack_map_to_tmj, import_tmj_to_patch, prop_bool,
    prop_int, prop_str, write_imported_map_patch,
};

fn sandbox_pack() -> std::path::PathBuf {
    psiv_testkit::sandbox_pack()
}

fn find_layer_mut<'a>(tiled: &'a mut TiledMap, name: &str) -> &'a mut super::TiledLayer {
    tiled
        .layers
        .iter_mut()
        .find(|l| l.name == name)
        .unwrap_or_else(|| panic!("missing layer `{name}`"))
}

fn set_prop(props: &mut Vec<super::TiledProperty>, name: &str, new_prop: super::TiledProperty) {
    if let Some(existing) = props.iter_mut().find(|p| p.name == name) {
        *existing = new_prop;
    } else {
        props.push(new_prop);
    }
}

#[test]
fn sandbox_maps_export_valid_tmj_and_round_trip_with_zero_diff() {
    let pack = sandbox_pack();
    let game = GameData::load(&pack).expect("load sandbox pack");

    for entry in &game.manifest().maps {
        let stem = entry
            .json
            .strip_prefix("maps/")
            .unwrap()
            .strip_suffix(".json")
            .unwrap();
        let (tiled, exported_stem) =
            export_pack_map_to_tmj(&pack, stem).expect("export sandbox map");
        assert_eq!(exported_stem, stem);
        assert_eq!(tiled.version, TILED_VERSION);
        assert_eq!(tiled.orientation, "orthogonal");
        assert_eq!(tiled.tilewidth, 16);
        assert_eq!(tiled.tileheight, 16);
        assert_eq!(tiled.width, entry.width_cells);
        assert_eq!(tiled.height, entry.height_cells);

        // Built-in 16-entry collision tileset.
        assert_eq!(tiled.tilesets.len(), 1);
        let ts = &tiled.tilesets[0];
        assert_eq!(ts.firstgid, COLLISION_FIRST_GID);
        assert_eq!(ts.name, COLLISION_TILESET_NAME);
        assert_eq!(ts.tilecount, 16);
        assert_eq!(ts.tiles.len(), 16);
        assert_eq!(ts.tiles[0].tile_type.as_deref(), Some("walkable"));
        assert_eq!(ts.tiles[1].tile_type.as_deref(), Some("warp"));
        assert_eq!(ts.tiles[8].tile_type.as_deref(), Some("wall"));
        assert_eq!(ts.tiles[12].tile_type.as_deref(), Some("shop"));

        // Backdrop imagelayer references `<stem>.png` without copying pixels.
        let backdrop = tiled.layers.iter().find(|l| l.name == "backdrop").unwrap();
        assert_eq!(backdrop.layer_type, "imagelayer");
        assert_eq!(
            backdrop.image.as_deref(),
            Some(format!("{stem}.png").as_str())
        );

        // Serialize to JSON and parse back.
        let json_text = serde_json::to_string_pretty(&tiled).expect("serialize tmj");
        let parsed: TiledMap = serde_json::from_str(&json_text).expect("deserialize tmj");

        let imported = import_tmj_to_patch(&pack, &parsed).expect("import unmodified tmj");
        assert_eq!(imported.map_id, entry.id);
        assert_eq!(imported.pack_stem, stem);
        assert_eq!(
            imported.patch, None,
            "unmodified tmj for `{stem}` must emit zero patch diff"
        );
    }
}

#[test]
fn mutated_sandbox_tmj_preserves_half_cell_npcs_all_collision_codes_and_applies_via_overlay() {
    let pack = sandbox_pack();
    let scratch = psiv_testkit::scratch_dir("tiled-roundtrip");

    let (mut tiled, stem) = export_pack_map_to_tmj(&pack, "0x010").expect("export SandboxTown");
    assert_eq!(stem, "010_SandboxTown");
    let width = tiled.width as usize;

    // 1. Mutate collision cells across multiple codes including unnamed nibble 7 and shop 12.
    {
        let coll = find_layer_mut(&mut tiled, "collision");
        let Some(TiledLayerData::Array(gids)) = &mut coll.data else {
            panic!("expected array collision data");
        };
        gids[3 * width + 4] = COLLISION_FIRST_GID + 7; // Unnamed7
        gids[4 * width + 5] = COLLISION_FIRST_GID + 12; // Shop
        gids[5 * width + 6] = COLLISION_FIRST_GID + 2; // Recovery
        gids[6 * width + 7] = COLLISION_FIRST_GID + 9; // Water
    }

    // 2. Move NPC 0 onto an 8-pixel half-cell coordinate (x=136, y=72) -> x_cell=8, y_cell=5 (+1 shift!)
    //    and toggle wander=true (NPCType1 -> NPCType2) and facing="right".
    //    Also add a brand-new NPC at index 2 on an 8px half-cell (x=152, y=88 -> x_cell=9, y_cell=6).
    {
        let npcs = find_layer_mut(&mut tiled, "npcs");
        let npc0 = &mut npcs.objects[0];
        npc0.x = Value::from(136_u32);
        npc0.y = Value::from(72_u32);
        set_prop(&mut npc0.properties, "facing", prop_str("facing", "right"));
        set_prop(&mut npc0.properties, "wander", prop_bool("wander", true));

        npcs.objects.push(TiledObject {
            id: 900,
            name: "npc_2_new".to_owned(),
            object_type: "npc".to_owned(),
            x: Value::from(152_u32),
            y: Value::from(88_u32),
            width: Value::from(0_u32),
            height: Value::from(0_u32),
            rotation: Value::from(0_u32),
            point: true,
            visible: true,
            properties: vec![
                prop_int("index", 2),
                prop_int("dialogue_id", 2),
                prop_str("facing", "left"),
                prop_str("sprite_sheet", "Guide"),
                prop_str("sprite_sheets", "sprites/npcs.json"),
                prop_str("sprite_idle_sequence", "idle_down"),
                prop_str("sprite_walk_sequence", "walk_down"),
            ],
        });
    }

    // 3. Move warp 0 from (10, 2) to (11, 2) and add warp 1 at (12, 2).
    {
        let warps = find_layer_mut(&mut tiled, "warps");
        warps.objects[0].x = Value::from(11_u32 * 16);
        warps.objects[0].y = Value::from(2_u32 * 16);
        warps.objects.push(TiledObject {
            id: 901,
            name: "warp_1_extra".to_owned(),
            object_type: "warp".to_owned(),
            x: Value::from(12_u32 * 16),
            y: Value::from(2_u32 * 16),
            width: Value::from(16_u32),
            height: Value::from(16_u32),
            rotation: Value::from(0_u32),
            point: false,
            visible: true,
            properties: vec![
                prop_int("index", 1),
                prop_int("target_map_id", 17),
                prop_str("target_map_symbol", "SandboxHall"),
                prop_int("dest_x_cell", 6),
                prop_int("dest_y_cell", 7),
                prop_str("facing", "up"),
            ],
        });
    }

    // 4. Edit treasure chest 0 (switch to meseta & move cell) and add chest 1.
    {
        let chests = find_layer_mut(&mut tiled, "treasure_chests");
        let chest0 = &mut chests.objects[0];
        chest0.x = Value::from(14_u32 * 16);
        chest0.y = Value::from(6_u32 * 16);
        set_prop(
            &mut chest0.properties,
            "white_chest",
            prop_bool("white_chest", true),
        );

        chests.objects.push(TiledObject {
            id: 902,
            name: "chest_1_bonus".to_owned(),
            object_type: "treasure_chest".to_owned(),
            x: Value::from(16_u32 * 16),
            y: Value::from(5_u32 * 16),
            width: Value::from(16_u32),
            height: Value::from(16_u32),
            rotation: Value::from(0_u32),
            point: false,
            visible: true,
            properties: vec![
                prop_int("index", 1),
                prop_str("contents_type", "meseta"),
                prop_int("meseta", 500),
                prop_int("chest_flag", 2),
            ],
        });
    }

    let imported = import_tmj_to_patch(&pack, &tiled).expect("import mutated tmj");
    assert_eq!(imported.collision_edits, 4);
    assert_eq!(imported.npc_edits, 2);
    assert_eq!(imported.warp_edits, 2);
    assert_eq!(imported.treasure_edits, 2);
    let patch = imported.patch.as_ref().expect("must emit sparse patch");

    // Verify sparse collision tuples (`collision.rows.cells`), never whole dense rows.
    let cells = patch["collision"]["rows"]["cells"]
        .as_array()
        .expect("sparse collision.rows.cells");
    assert_eq!(cells.len(), 4);
    assert!(cells.contains(&json!([3, 4, 7])));
    assert!(cells.contains(&json!([4, 5, 12])));

    // Write into a mod dir and validate through the loader and the shareability audit.
    let mod_dir = scratch.join("tiled-mod");
    init_mod_dir(&mod_dir, &overlay_json("tiled-mod", &json!({}))).expect("init mod dir");
    let written = write_imported_map_patch(&mod_dir, &imported)
        .expect("write map patch")
        .expect("patch file written");
    assert!(written.ends_with("patches/maps/010_SandboxTown.json"));

    let (_, validated) =
        load_paths(&pack, std::slice::from_ref(&mod_dir)).expect("overlay validates");
    let notices = audit_mod_shareability(&pack, &mod_dir).expect("audit shareability");
    assert!(
        notices.is_empty(),
        "tiled sparse patch must have zero shareability notices, got {notices:?}"
    );

    let patched_map = validated.game_data.map(MapId(0x010)).unwrap();
    assert_eq!(
        patched_map.collision_at(CellPos::new(4, 3)),
        Some(CollisionType::Unnamed(7))
    );
    assert_eq!(
        patched_map.collision_at(CellPos::new(5, 4)),
        Some(CollisionType::Shop)
    );
    assert_eq!(
        patched_map.collision_at(CellPos::new(6, 5)),
        Some(CollisionType::Recovery)
    );
    assert_eq!(
        patched_map.collision_at(CellPos::new(7, 6)),
        Some(CollisionType::Water)
    );

    // Check exact 8px half-cell NPC positioning and +1 standing-cell shift.
    assert_eq!(patched_map.npcs.len(), 3);
    assert_eq!(patched_map.npcs[0].x_pixels, 136);
    assert_eq!(patched_map.npcs[0].y_pixels, 72);
    assert_eq!(patched_map.npcs[0].x_cell, 8);
    assert_eq!(patched_map.npcs[0].y_cell, 5);
    assert_eq!(patched_map.npcs[0].object_id, 60);
    assert_eq!(patched_map.npcs[0].symbol.as_deref(), Some("NPCType2"));
    assert_eq!(
        patched_map.npcs[0].facing.direction(),
        Some(Direction::Right)
    );

    assert_eq!(patched_map.npcs[2].x_pixels, 152);
    assert_eq!(patched_map.npcs[2].y_pixels, 88);
    assert_eq!(patched_map.npcs[2].x_cell, 9);
    assert_eq!(patched_map.npcs[2].y_cell, 6);
    assert_eq!(
        patched_map.npcs[2].facing.direction(),
        Some(Direction::Left)
    );

    // Check warps.
    assert_eq!(patched_map.warps.len(), 2);
    assert_eq!(patched_map.warps[0].rect.unwrap().x, 11);
    assert_eq!(patched_map.warps[0].source.x_cell, 11);
    assert_eq!(patched_map.warps[0].source.y_byte, 1);
    assert_eq!(patched_map.warps[0].source.y_cell, 2);
    assert_eq!(patched_map.warps[1].rect.unwrap().x, 12);
    assert_eq!(patched_map.warps[1].destination.x_cell, 6);

    // Check treasure chests.
    assert_eq!(patched_map.treasure_chests.len(), 2);
    assert_eq!(patched_map.treasure_chests[0].x_pixels, 14 * 16);
    assert_eq!(patched_map.treasure_chests[0].y_pixels, 6 * 16);
    assert_eq!(patched_map.treasure_chests[0].x_cell, 14);
    assert_eq!(patched_map.treasure_chests[0].y_cell, 7);
    assert!(patched_map.treasure_chests[0].white_chest);
    assert_eq!(
        patched_map.treasure_chests[1].contents_type,
        ContentsType::Meseta
    );
    assert_eq!(patched_map.treasure_chests[1].meseta, Some(500));
    assert_eq!(patched_map.treasure_chests[1].x_cell, 16);
    assert_eq!(patched_map.treasure_chests[1].y_cell, 6);
}

#[test]
fn tail_delete_emits_dollar_delete_and_non_tail_delete_fails_closed() {
    let pack = sandbox_pack();
    let scratch = psiv_testkit::scratch_dir("tiled-delete");

    // Tail delete of NPC 1 succeeds and applies cleanly through PackOverlay.
    let (mut tiled, _) = export_pack_map_to_tmj(&pack, "SandboxTown").unwrap();
    find_layer_mut(&mut tiled, "npcs").objects.pop();
    let imported = import_tmj_to_patch(&pack, &tiled).expect("tail delete succeeds");
    let patch = imported.patch.as_ref().unwrap();
    assert_eq!(patch["npcs"]["$delete"], json!([1]));

    let mod_dir = scratch.join("tail-del");
    init_mod_dir(&mod_dir, &overlay_json("tail-del", &json!({}))).unwrap();
    write_imported_map_patch(&mod_dir, &imported).unwrap();
    let (_, validated) = load_paths(&pack, std::slice::from_ref(&mod_dir)).unwrap();
    assert_eq!(validated.game_data.map(MapId(0x010)).unwrap().npcs.len(), 1);

    // Non-tail delete of NPC 0 must fail closed.
    let (mut tiled_bad, _) = export_pack_map_to_tmj(&pack, "SandboxTown").unwrap();
    find_layer_mut(&mut tiled_bad, "npcs").objects.remove(0);
    let err = import_tmj_to_patch(&pack, &tiled_bad).expect_err("non-tail delete must fail");
    assert!(err.to_string().contains("contiguous tail"), "{err}");
}

#[test]
fn decimal_whole_coords_and_csv_collision_import_while_bad_inputs_fail_closed() {
    let pack = sandbox_pack();
    let (mut tiled, _) = export_pack_map_to_tmj(&pack, "011_SandboxHall").unwrap();

    // Whole-number decimal coordinate emitted by Tiled GUI (`88.0`) parses losslessly.
    let whole_num: Value = serde_json::from_str("88.0").unwrap();
    find_layer_mut(&mut tiled, "npcs").objects[0].x = whole_num;

    // CSV-encoded collision layer parses losslessly.
    let hall_width = tiled.width as usize;
    {
        let coll = find_layer_mut(&mut tiled, "collision");
        let Some(TiledLayerData::Array(gids)) = &coll.data else {
            panic!("expected array");
        };
        let mut edited = gids.clone();
        edited[hall_width + 2] = COLLISION_FIRST_GID + 11; // Ice
        let csv = edited
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        coll.encoding = Some("csv".to_owned());
        coll.data = Some(TiledLayerData::Encoded(csv));
    }

    let imported = import_tmj_to_patch(&pack, &tiled).expect("decimal whole + csv succeeds");
    assert_eq!(imported.collision_edits, 1);
    assert_eq!(imported.npc_edits, 1);

    // Fractional coordinate (`88.5`) must fail closed.
    let (mut bad_frac, _) = export_pack_map_to_tmj(&pack, "011_SandboxHall").unwrap();
    bad_frac
        .layers
        .iter_mut()
        .find(|l| l.name == "npcs")
        .unwrap()
        .objects[0]
        .x = serde_json::from_str("88.5").unwrap();
    let err = import_tmj_to_patch(&pack, &bad_frac).expect_err("fractional x must fail");
    assert!(err.to_string().contains("fractional"), "{err}");

    // Out-of-range collision GID (`0` or `17`) must fail closed.
    let (mut bad_gid, _) = export_pack_map_to_tmj(&pack, "011_SandboxHall").unwrap();
    if let Some(TiledLayerData::Array(gids)) = &mut find_layer_mut(&mut bad_gid, "collision").data {
        gids[0] = 17;
    }
    let err = import_tmj_to_patch(&pack, &bad_gid).expect_err("GID 17 must fail");
    assert!(err.to_string().contains("GID 17"), "{err}");

    // Dimension mismatch must fail closed.
    let (mut bad_dims, _) = export_pack_map_to_tmj(&pack, "011_SandboxHall").unwrap();
    bad_dims.width += 1;
    let err = import_tmj_to_patch(&pack, &bad_dims).expect_err("dimension mismatch must fail");
    assert!(err.to_string().contains("do not match base pack"), "{err}");
}

#[test]
fn export_emits_overlay_imagelayer_when_png_over_is_present() {
    let pack = sandbox_pack();
    let game = GameData::load(&pack).unwrap();
    let mut record = game.map(MapId(0x010)).unwrap().clone();
    record.png_over = Some("maps/010_SandboxTown_over.png".to_owned());

    let tiled = export_map_to_tmj(&record, "010_SandboxTown").expect("export with overlay");
    let overlay = tiled
        .layers
        .iter()
        .find(|l| l.name == "overlay")
        .expect("overlay imagelayer must be emitted");
    assert_eq!(overlay.layer_type, "imagelayer");
    assert_eq!(overlay.image.as_deref(), Some("010_SandboxTown_over.png"));
}

#[test]
fn npc_on_talk_event_round_trips_through_tmj_and_patch() {
    let pack = sandbox_pack();
    let game = GameData::load(&pack).unwrap();
    let mut record = game.map(MapId(0x010)).unwrap().clone();
    record.npcs[0].on_talk_event = Some(42);

    let mut exported =
        export_map_to_tmj(&record, "010_SandboxTown").expect("export with talk event");
    let npcs = find_layer_mut(&mut exported, "npcs");
    let prop_val = npcs.objects[0]
        .properties
        .iter()
        .find(|p| p.name == "on_talk_event")
        .and_then(|p| p.value.as_i64());
    assert_eq!(prop_val, Some(42));

    set_prop(
        &mut npcs.objects[0].properties,
        "on_talk_event",
        prop_int("on_talk_event", 77),
    );
    let imported = import_tmj_to_patch(&pack, &exported).expect("import on_talk_event edit");
    let patch = imported.patch.expect("expected sparse patch");
    assert_eq!(
        patch["npcs"]["0"]["on_talk_event"],
        json!(77),
        "sparse patch must encode edited on_talk_event: {patch}"
    );
}

#[test]
fn collision_layers_reject_invalid_sizes_flags_and_properties() {
    let make_layer = |width, height, encoding: Option<&str>, compression: Option<&str>, data| {
        super::TiledLayer {
            id: 1,
            name: "collision".to_owned(),
            layer_type: "tilelayer".to_owned(),
            visible: true,
            opacity: Value::from(1_u32),
            x: 0,
            y: 0,
            offsetx: None,
            offsety: None,
            image: None,
            width,
            height,
            encoding: encoding.map(str::to_owned),
            compression: compression.map(str::to_owned),
            data,
            objects: Vec::new(),
            layers: Vec::new(),
            properties: Vec::new(),
        }
    };

    // Oversized dimensions with short CSV must reject length mismatch before allocating.
    let huge = make_layer(
        Some(65535),
        Some(65535),
        Some("csv"),
        None,
        Some(TiledLayerData::Encoded("1,2,3".to_owned())),
    );
    let err = super::import::parse_collision_layer(&huge, 65535, 65535, COLLISION_FIRST_GID)
        .expect_err("huge short csv must fail");
    assert!(
        err.to_string()
            .contains("collision data length 3 does not match 65535x65535"),
        "{err}"
    );

    // Unsupported encoding, compression, missing data, and flip flags preserve exact diagnostics.
    let bad_enc = make_layer(
        Some(1),
        Some(1),
        Some("base64"),
        None,
        Some(TiledLayerData::Encoded("AQAAAA==".to_owned())),
    );
    let err = super::import::parse_collision_layer(&bad_enc, 1, 1, COLLISION_FIRST_GID)
        .expect_err("base64 must fail");
    assert!(
        err.to_string().contains("unsupported encoding `base64`"),
        "{err}"
    );

    let bad_comp = make_layer(
        Some(1),
        Some(1),
        Some("csv"),
        Some("zlib"),
        Some(TiledLayerData::Encoded("1".to_owned())),
    );
    let err = super::import::parse_collision_layer(&bad_comp, 1, 1, COLLISION_FIRST_GID)
        .expect_err("zlib must fail");
    assert!(
        err.to_string().contains("unsupported compression `zlib`"),
        "{err}"
    );

    let missing = make_layer(Some(1), Some(1), None, None, None);
    let err = super::import::parse_collision_layer(&missing, 1, 1, COLLISION_FIRST_GID)
        .expect_err("missing data must fail");
    assert!(err.to_string().contains("missing `data` payload"), "{err}");

    let flipped = make_layer(
        Some(1),
        Some(1),
        None,
        None,
        Some(TiledLayerData::Array(vec![super::TILED_FLIP_ALL | 1])),
    );
    let err = super::import::parse_collision_layer(&flipped, 1, 1, COLLISION_FIRST_GID)
        .expect_err("flip bit must fail");
    assert!(
        err.to_string().contains("unsupported tile flip flags"),
        "{err}"
    );

    // Duplicate and mistyped properties fail closed with PSIV's exact diagnostic text.
    let dup = vec![prop_str("facing", "up"), prop_str("facing", "down")];
    assert_eq!(
        super::get_str_prop(&dup, "facing", "npc").unwrap_err(),
        "npc: duplicate property `facing`"
    );
    let wrong = vec![prop_int("facing", 1)];
    assert_eq!(
        super::get_str_prop(&wrong, "facing", "npc").unwrap_err(),
        "npc: property `facing` must be a string"
    );
    assert_eq!(
        super::get_bool_prop(&wrong, "facing", "npc").unwrap_err(),
        "npc: property `facing` must be a bool"
    );

    // Omitted `"type"` defaults to `"string"` cleanly on deserialization.
    let prop: super::TiledProperty =
        serde_json::from_str(r#"{"name":"facing","value":"left"}"#).unwrap();
    assert_eq!(prop.property_type, "string");
    assert_eq!(
        super::get_str_prop(&[prop], "facing", "npc")
            .unwrap()
            .as_deref(),
        Some("left")
    );
}
