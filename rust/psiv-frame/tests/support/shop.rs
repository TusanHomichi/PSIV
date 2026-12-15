use serde_json::json;

pub fn shop_sandbox(label: &str, with_portrait: bool) -> psiv_testkit::TempDir {
    let scratch = psiv_testkit::scratch_dir(label);
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), scratch.path());
    let portraits = if with_portrait {
        json!([
            {"art": "0x200000", "png": "dialogue/portraits/01_Guide.png"}
        ])
    } else {
        json!([])
    };
    let shops = json!({
        "counters": [
            {
                "id": 0,
                "kind": "inn",
                "map_id": 0x10,
                "x_cell": 1,
                "y_cell": 1,
                "inn_index": 0,
                "portrait": "0x100000",
                "group": {"id": 0, "name": "inn"}
            },
            {
                "id": 1,
                "kind": "shop",
                "map_id": 0x10,
                "x_cell": 2,
                "y_cell": 1,
                "shop_inventory_index": 0,
                "portrait": "0x200000",
                "group": {"id": 1, "name": "shop"},
                "greeting": {"index": 0, "trade_fragment": 2, "text_variant": 0}
            },
            {
                "id": 2,
                "kind": "shop",
                "map_id": 0x10,
                "x_cell": 3,
                "y_cell": 1,
                "shop_inventory_index": 0,
                "portrait": "0x300000",
                "group": {"id": 1, "name": "shop"},
                "greeting": {"index": 1, "trade_fragment": 0, "text_variant": 0}
            }
        ],
        "inventories": [
            {
                "index": 0,
                "items": [
                    {"item_id": 1, "display_name": "Tonic", "symbol": "Tonic", "description": "Restores HP.", "buy_price": 20},
                    {"item_id": 2, "display_name": "Herb", "symbol": "Herb", "description": "Cures poison.", "buy_price": 45},
                    {"item_id": 3, "display_name": "Salve", "symbol": "Salve", "description": "Full balm.", "buy_price": 90}
                ]
            }
        ],
        "inns": [{"index": 0, "rate_per_character": 5, "text_variant": 0}],
        "portraits": portraits,
        "lines": {
            "farewell": ["Come again!"],
            "inn_farewell": ["Safe travels!"]
        }
    });
    std::fs::write(
        scratch.join("shops.json"),
        serde_json::to_vec_pretty(&shops).unwrap(),
    )
    .unwrap();
    scratch
}
