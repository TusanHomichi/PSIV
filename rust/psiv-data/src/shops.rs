//! Shop counters, stock lists and inn rates: the pack's `shops.json`.
//!
//! The cartridge binds a shop to the shopkeeper's position (`docs/camp/SHOPS.md`,
//! "How a shop opens"): `Shop_FindCounter` (`0x065D12`) scans the eight-byte rows of
//! `ShopCounters` for the map and the position of the object the party talked
//! to. A row is a counter, an inn or a shop; a shop names one of the
//! `ShopInventories` lists, an inn one of the eighteen rate words.
//!
//! This module is the schema only. The rules that use it — what a counter
//! opens, what a night costs — live in `psiv-runtime`.

use std::collections::BTreeSet;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::DataError;

/// The pack's shop file, relative to the pack directory.
pub const SHOPS_FILE: &str = "shops.json";

/// A shopkeeper portrait the counters point at by ROM art address.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ShopPortrait {
    /// The ROM address of the portrait's art, as the counters spell it.
    pub art: String,
    /// The extracted PNG, relative to the pack directory.
    pub png: String,
}

/// One row of the cartridge's counter table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ShopCounter {
    /// The row's index in `ShopCounters`.
    pub id: usize,
    /// Whether the row is reachable in the game. Three Tonoe rows are dead.
    #[serde(default = "live_by_default")]
    pub live: bool,
    /// The map the counter stands on.
    pub map_id: u16,
    /// `"inn"` or `"shop"`.
    pub kind: String,
    /// The shopkeeper's cell.
    pub x_cell: u16,
    /// The shopkeeper's cell.
    pub y_cell: u16,
    /// The inn this row is, for an inn.
    #[serde(default)]
    pub inn_index: Option<usize>,
    /// The `ShopInventories` list this row sells, for a shop.
    #[serde(default)]
    pub shop_inventory_index: Option<usize>,
    /// The shopkeeper's portrait art address.
    pub portrait: String,
    /// The selector's group (`$FFFFECD0`'s high byte): `0` inn, `1` shop,
    /// `2` a shop with its own dialogue.
    #[serde(default)]
    pub group: ShopGroup,
    /// The shop's greeting selector. An inn has none, and writes no key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub greeting: Option<ShopGreeting>,
}

fn live_by_default() -> bool {
    true
}

impl ShopCounter {
    /// Whether this row is an inn.
    #[must_use]
    pub fn is_inn(&self) -> bool {
        self.kind == "inn"
    }
}

/// A counter's selector group.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ShopGroup {
    /// `0` inn, `1` shop, `2` a shop with its own dialogue.
    pub id: u8,
    /// The pack's name for it; `None` for a group the table does not name.
    pub name: Option<String>,
}

/// A shop's greeting word: which noun names its trade.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ShopGreeting {
    /// The greeting word's index: the shop's index in its group
    /// (`$FFFFECD1`).
    #[serde(default)]
    pub index: usize,
    /// `0` weapons, `1` armor, anything else items.
    #[serde(default)]
    pub trade_fragment: u8,
    /// The word's high byte, the shop's text variant (`$FFFFE3EE`).
    #[serde(default)]
    pub text_variant: u8,
}

/// One item a shop sells.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ShopItem {
    /// The `InventoryData` index.
    pub item_id: u8,
    /// The record's price word, spent unchanged (`ps4.asm:135153`).
    pub buy_price: u32,
    /// The cartridge's name for the item.
    pub display_name: String,
    /// The disassembly's symbol.
    pub symbol: String,
    /// What the buy list says of the item under its cursor: the item's
    /// `InventoryDescriptions` line (`ps4.asm:344143`), which `loc_65BCC`
    /// finds by the item id less one (`ps4.asm:135947-135957`).
    #[serde(default)]
    pub description: String,
}

/// One `ShopInventories` list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ShopInventory {
    /// The list's index.
    pub index: usize,
    /// The items it sells, in menu order. Stock is unlimited.
    pub items: Vec<ShopItem>,
}

/// One inn's rate word.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InnRecord {
    /// The rate's index; also the inn selector (`Inn_Index`).
    pub index: usize,
    /// Meseta per occupied party slot.
    pub rate_per_character: u32,
    /// The rate word's high byte, the inn's text variant (`$FFFFE3EE`).
    #[serde(default)]
    pub text_variant: u8,
}

/// The decoded `shops.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ShopData {
    /// The shopkeeper portraits, by art address.
    #[serde(default)]
    pub portraits: Vec<ShopPortrait>,
    /// Every counter row, in table order.
    pub counters: Vec<ShopCounter>,
    /// The `ShopInventories` lists, in table order.
    pub inventories: Vec<ShopInventory>,
    /// The inn rate words, in table order.
    pub inns: Vec<InnRecord>,
    /// The window's own lines, decoded from the cartridge.
    #[serde(default)]
    pub lines: ShopLines,
}

/// The lines a shop or inn window says as the party leaves, decoded through
/// the dialogue charset (`$FC` a line break).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ShopLines {
    /// The shopkeeper's farewell when Cancel leaves the BUY/SELL menu,
    /// `loc_682A4`'s four lines by text variant (`$FFFFE3EE`).
    pub farewell: Vec<String>,
    /// The innkeeper's when Cancel or NO refuses the bill, by inn text
    /// variant.
    pub inn_farewell: Vec<String>,
}

impl ShopData {
    /// Reads and validates `shops.json` through a [`crate::PackOverlay`].
    ///
    /// Returns `Err(DataError::ManifestMismatch)` with `"rebuild the pack"`
    /// when any stocked item lacks a non-empty `description` (for instance,
    /// an older v2 pack predating `InventoryDescriptions` extraction), so
    /// installs trigger a pack rebuild rather than rendering blank BUY
    /// prompts.
    pub(crate) fn load_overlay(overlay: &crate::mods::PackOverlay) -> Result<ShopData, DataError> {
        let data: ShopData = overlay.read_json_data(SHOPS_FILE)?;
        for inventory in &data.inventories {
            for item in &inventory.items {
                if item.description.trim().is_empty() {
                    return Err(DataError::ManifestMismatch {
                        path: overlay.logical_path(SHOPS_FILE),
                        field: "description",
                        manifest: "non-empty for every stocked item; rebuild the pack".into(),
                        record: format!(
                            "inventory {} item {} ({}) has no description; rebuild the pack",
                            inventory.index, item.item_id, item.symbol
                        ),
                    });
                }
            }
        }
        data.validate().map_err(|message| {
            DataError::invalid_table(overlay.logical_path(SHOPS_FILE), message)
        })?;
        Ok(data)
    }

    /// Every row resolves the way `Shop_FindCounter` (`0x065D12`) and the
    /// windows it opens read it: one row per counter id, an inn naming one
    /// rate word and a shop one stock list, each of which the table holds
    /// once. A row that resolves to nothing would open an empty window.
    fn validate(&self) -> Result<(), String> {
        let mut inventories = BTreeSet::new();
        for inventory in &self.inventories {
            if !inventories.insert(inventory.index) {
                return Err(format!(
                    "inventory index {} is listed twice",
                    inventory.index
                ));
            }
        }
        let mut inns = BTreeSet::new();
        for inn in &self.inns {
            if !inns.insert(inn.index) {
                return Err(format!("inn index {} is listed twice", inn.index));
            }
        }
        let mut counters = BTreeSet::new();
        for counter in &self.counters {
            let id = counter.id;
            if !counters.insert(id) {
                return Err(format!("counter id {id} is listed twice"));
            }
            match (
                counter.kind.as_str(),
                counter.inn_index,
                counter.shop_inventory_index,
            ) {
                ("inn", Some(inn), None) => {
                    if !inns.contains(&inn) {
                        return Err(format!(
                            "counter id {id} charges the rate of inn {inn}, which the table lacks"
                        ));
                    }
                }
                ("shop", None, Some(stock)) => {
                    if !inventories.contains(&stock) {
                        return Err(format!(
                            "counter id {id} sells inventory {stock}, which the table lacks"
                        ));
                    }
                }
                ("inn", _, _) => {
                    return Err(format!(
                        "counter id {id} is an inn: it names an inn_index and no \
                         shop_inventory_index"
                    ));
                }
                ("shop", _, _) => {
                    return Err(format!(
                        "counter id {id} is a shop: it names a shop_inventory_index and no \
                         inn_index"
                    ));
                }
                (kind, _, _) => {
                    return Err(format!(
                        "counter id {id} has kind {kind:?}; a row is an \"inn\" or a \"shop\""
                    ));
                }
            }
        }
        Ok(())
    }

    /// The shopkeeper portraits, by art address.
    #[must_use]
    pub fn portraits(&self) -> &[ShopPortrait] {
        &self.portraits
    }

    /// The pack path of the portrait for a counter's art address.
    ///
    /// `0x29FC66` is the alternate-greeting baker the portrait table's own row
    /// may not carry; its extracted image is `dialogue/portraits/12_Baker.png`.
    #[must_use]
    pub fn portrait_png(&self, art: &str) -> Option<&str> {
        self.portraits
            .iter()
            .find(|portrait| portrait.art == art)
            .map(|portrait| portrait.png.as_str())
            .or_else(|| (art == "0x29FC66").then_some("dialogue/portraits/12_Baker.png"))
    }

    /// Every counter row, in table order.
    #[must_use]
    pub fn counters(&self) -> &[ShopCounter] {
        &self.counters
    }

    /// The live counter whose shopkeeper stands on `(x, y)` of `map_id`.
    #[must_use]
    pub fn counter_at(&self, map_id: u16, x: u16, y: u16) -> Option<&ShopCounter> {
        self.counters.iter().find(|counter| {
            counter.live && counter.map_id == map_id && counter.x_cell == x && counter.y_cell == y
        })
    }

    /// The live counter with row id `index`, or failing that the row at that
    /// position in the table. The debug selector's lookup.
    #[must_use]
    pub fn counter_index(&self, index: usize) -> Option<&ShopCounter> {
        self.counters
            .iter()
            .find(|counter| counter.live && counter.id == index)
            .or_else(|| self.counters.get(index))
            .filter(|counter| counter.live)
    }

    /// The stock list with this index.
    #[must_use]
    pub fn inventory(&self, index: usize) -> Option<&ShopInventory> {
        self.inventories
            .iter()
            .find(|inventory| inventory.index == index)
    }

    /// The inn rate with this index.
    #[must_use]
    pub fn inn(&self, index: usize) -> Option<&InnRecord> {
        self.inns.iter().find(|inn| inn.index == index)
    }

    /// Every item every stock list sells, in table order.
    pub fn inventory_items(&self) -> impl Iterator<Item = &ShopItem> {
        self.inventories
            .iter()
            .flat_map(|inventory| inventory.items.iter())
    }

    /// The first listed buy price of an item, in table order.
    #[must_use]
    pub fn listed_price(&self, item: u8) -> Option<u32> {
        self.inventory_items()
            .find(|candidate| candidate.item_id == item)
            .map(|candidate| candidate.buy_price)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> ShopData {
        serde_json::from_value(serde_json::json!({
            "portraits": [{"art": "0xAA", "png": "shops/portraits/aa.png"}],
            "counters": [
                {"id": 0, "map_id": 25, "kind": "inn", "x_cell": 41, "y_cell": 30,
                 "inn_index": 0, "portrait": "0xAA"},
                {"id": 1, "live": false, "map_id": 25, "kind": "shop", "x_cell": 1, "y_cell": 2,
                 "shop_inventory_index": 0, "portrait": "0xAA"},
                {"id": 2, "map_id": 26, "kind": "shop", "x_cell": 3, "y_cell": 4,
                 "shop_inventory_index": 0, "portrait": "0xAA",
                 "greeting": {"trade_fragment": 1}}
            ],
            "inventories": [{"index": 0, "items": [
                {"item_id": 125, "buy_price": 20, "display_name": "MONOMATE", "symbol": "Monomate",
                 "description": "A weak medicine that\nrestores HP."}
            ]}],
            "inns": [{"index": 0, "rate_per_character": 5}]
        }))
        .unwrap()
    }

    fn load_value(name: &str, value: &serde_json::Value) -> Result<ShopData, DataError> {
        let dir = std::env::temp_dir().join(format!("psiv-shops-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(SHOPS_FILE), value.to_string()).unwrap();
        let result = ShopData::load_overlay(&crate::mods::PackOverlay::base(&dir));
        let _ = std::fs::remove_dir_all(&dir);
        result
    }

    #[test]
    fn a_shop_table_whose_rows_do_not_resolve_is_refused() {
        let good = serde_json::to_value(sample()).unwrap();
        assert_eq!(load_value("good", &good).unwrap(), sample());
        type Case = (&'static str, fn(&mut serde_json::Value), &'static str);
        let cases: [Case; 9] = [
            (
                "dup-counter",
                |v| v["counters"][2]["id"] = 0.into(),
                "counter id 0",
            ),
            (
                "kind",
                |v| v["counters"][2]["kind"] = "bank".into(),
                "\"bank\"",
            ),
            (
                "inn-no-rate",
                |v| v["counters"][0]["inn_index"] = serde_json::Value::Null,
                "inn_index",
            ),
            (
                "inn-sells",
                |v| v["counters"][0]["shop_inventory_index"] = 0.into(),
                "shop_inventory_index",
            ),
            (
                "shop-no-stock",
                |v| v["counters"][2]["shop_inventory_index"] = serde_json::Value::Null,
                "shop_inventory_index",
            ),
            (
                "missing-stock",
                |v| v["counters"][2]["shop_inventory_index"] = 9.into(),
                "inventory 9",
            ),
            (
                "missing-rate",
                |v| v["counters"][0]["inn_index"] = 9.into(),
                "inn 9",
            ),
            (
                "dup-stock",
                |v| {
                    let copy = v["inventories"][0].clone();
                    v["inventories"].as_array_mut().unwrap().push(copy);
                },
                "inventory index 0",
            ),
            (
                "dup-rate",
                |v| {
                    let copy = v["inns"][0].clone();
                    v["inns"].as_array_mut().unwrap().push(copy);
                },
                "inn index 0",
            ),
        ];
        for (name, edit, needle) in cases {
            let mut value = good.clone();
            edit(&mut value);
            let err = load_value(name, &value).expect_err(name).to_string();
            assert!(
                err.contains(SHOPS_FILE) && err.contains(needle),
                "{name}: {err}"
            );
        }
    }

    #[test]
    fn a_counter_is_found_by_map_and_cell_and_dead_rows_never_match() {
        let data = sample();
        assert_eq!(data.counter_at(25, 41, 30).map(|c| c.id), Some(0));
        assert!(data.counter_at(25, 41, 31).is_none(), "wrong cell");
        assert!(data.counter_at(99, 41, 30).is_none(), "wrong map");
        assert!(data.counter_at(25, 1, 2).is_none(), "a dead row");
        assert!(data.counter_index(1).is_none(), "a dead row by index");
        assert_eq!(data.counter_index(2).map(|c| c.map_id), Some(26));
    }

    #[test]
    fn stock_prices_and_rates_resolve_through_their_indexes() {
        let data = sample();
        assert_eq!(data.inventory(0).unwrap().items[0].buy_price, 20);
        assert_eq!(data.listed_price(125), Some(20));
        assert_eq!(data.listed_price(1), None);
        assert_eq!(data.inn(0).unwrap().rate_per_character, 5);
        assert_eq!(data.portrait_png("0xAA"), Some("shops/portraits/aa.png"));
        assert_eq!(
            data.portrait_png("0x29FC66"),
            Some("dialogue/portraits/12_Baker.png")
        );
        assert!(data.counters()[0].is_inn());
    }

    #[test]
    fn a_shop_table_missing_item_descriptions_asks_for_a_rebuild() {
        for (name, blank) in [("missing-description", false), ("blank-description", true)] {
            let mut value = serde_json::to_value(sample()).unwrap();
            let item = value["inventories"][0]["items"][0].as_object_mut().unwrap();
            if blank {
                item.insert("description".to_owned(), "   ".into());
            } else {
                item.remove("description");
            }
            match load_value(name, &value) {
                Err(DataError::ManifestMismatch {
                    field: "description",
                    manifest,
                    record,
                    ..
                }) => {
                    assert!(manifest.contains("rebuild the pack"), "{name}: {manifest}");
                    assert!(record.contains("rebuild the pack"), "{name}: {record}");
                }
                other => {
                    panic!("{name}: expected ManifestMismatch asking for rebuild, got {other:?}")
                }
            }
        }
    }
}
