//! `shops.json` and `shops/portraits/`: the port of [retired shop_pack](https://github.com/TusanHomichi/PSIV/blob/902868b517fd6b8eb0aee15b5dd500623cc7954c/psiv_tools/shop_pack.py),
//! which owns the reasons the file is one table and not a per-map section
//! (#216, slice 5).
//!
//! The file is `psiv_data::ShopData`: counters, inventories, inns and
//! portraits as the runtime reads them. The rules, the census, the source
//! block and each record's provenance (offsets, raw bytes, the shopkeeper
//! binding, sell prices) have no typed home yet and are laid over it.
//!
//! A counter names its shopkeeper by position, so this needs every map's
//! objects and collision grid: the `maps` section builds it once those are
//! written ([`ShopMap`]).

mod descriptions;
mod flow;
mod portraits;
mod tables;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use psiv_data::{
    CollisionGrid, Facing, InnRecord, Npc, ShopCounter, ShopGreeting, ShopGroup, ShopItem,
    ShopLines,
};
use serde::Serialize;

use crate::json::Json;
use crate::rom::hex6;
use crate::text::decode_string;
use crate::{PackError, Rom};

use flow::{Flow, MAX_PARTY, PRICE_OFFSET, read_flow, sell_price};
use tables::{INN_GROUP, Inventory, Location, SHOP_COUNT, item_symbol};

const FILE: &str = "shops.json";
/// The farewell a shopkeeper says when Cancel leaves the BUY/SELL menu
/// (`Win_ShopBuySell`'s `loc_65014`, `ps4.asm:135009-135045`): `loc_682A4`'s
/// four pointers, picked by the text variant in `$FFFFE3EE`.
const FAREWELL_TABLE: usize = 0x0682A4;
const FAREWELL_VARIANTS: usize = 4;
/// The innkeeper's, on Cancel or NO at the bill (`Win_RestConfirm`'s
/// `loc_660B6`, `ps4.asm:136345-136366`): one line per inn text variant.
const INN_FAREWELLS: [usize; 2] = [0x2AC18E, 0x2AC24E];
/// `TABLES["items"]`: 160 records of 22 bytes.
const ITEMS: usize = 0x2A8E28;
const ITEM_BYTES: usize = 22;
const ITEM_COUNT: usize = 160;
const ITEM_TYPE_OFFSET: usize = 10;
/// `ITEM_TYPES`, by the record's type byte.
const ITEM_TYPES: [&str; 11] = [
    "none_or_unused",
    "one_handed_single_target_weapon",
    "one_handed_multi_target_weapon",
    "two_handed_single_target_weapon",
    "two_handed_multi_target_weapon",
    "shield",
    "headwear_or_ring",
    "body_equipment",
    "disposable_item",
    "plot_item",
    "field_only_item",
];

/// What a counter needs from one written map.
pub struct ShopMap {
    pub id: u16,
    pub npcs: Vec<Npc>,
    pub collision: CollisionGrid,
}

struct Price {
    buy: u16,
    sell: u32,
    kind: u8,
}

/// Every item's two prices, from the record word the shop code reads.
fn prices(rom: &[u8], divisor: u32) -> Result<Vec<Price>, PackError> {
    (0..ITEM_COUNT)
        .map(|index| {
            let offset = ITEMS + index * ITEM_BYTES;
            let record = rom.get(offset..offset + ITEM_BYTES).ok_or_else(|| {
                PackError(format!("Item record {} runs past end of ROM", index + 1))
            })?;
            let buy = u16::from_be_bytes([record[PRICE_OFFSET], record[PRICE_OFFSET + 1]]);
            Ok(Price {
                buy,
                sell: sell_price(buy, divisor),
                kind: record[ITEM_TYPE_OFFSET],
            })
        })
        .collect()
}

fn price(prices: &[Price], item: u8) -> &Price {
    &prices[usize::from(item) - 1]
}

fn item_names(rom: &Rom) -> Result<HashMap<u64, String>, PackError> {
    let names = rom.names()?;
    Ok(names["item_names"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| Some((entry["id"].as_u64()?, entry["name"].as_str()?.to_owned())))
        .collect())
}

#[derive(Serialize)]
struct ItemTypeOut {
    id: u8,
    name: Option<&'static str>,
}

fn item_type(kind: u8) -> ItemTypeOut {
    ItemTypeOut {
        id: kind,
        name: ITEM_TYPES.get(usize::from(kind)).copied(),
    }
}

#[derive(Serialize)]
struct ShopsFile<'a> {
    format_version: u32,
    kind: &'static str,
    counter_count: usize,
    inventory_count: usize,
    inn_count: usize,
    source: ShopSource,
    rules: &'a flow::FlowRules,
    counters: Vec<CounterOut<'a>>,
    inventories: Vec<InventoryOut>,
    inns: Vec<InnOut>,
    portraits: &'a [portraits::Portrait],
    lines: ShopLines,
    census: &'a ShopCensus,
}

#[derive(Serialize)]
struct ShopSource {
    locations: LocationsSource,
    inventories: InventoriesSource,
    inn_rates: TableSource,
    greetings: TableSource,
    portraits: PortraitsSource,
}

#[derive(Serialize)]
struct LocationsSource {
    label: &'static str,
    rom_offset: String,
    entry_bytes: usize,
    terminator: &'static str,
}

#[derive(Serialize)]
struct InventoriesSource {
    label: &'static str,
    rom_offset: String,
    rom_end_exclusive: String,
    terminator: &'static str,
    indexing: &'static str,
}

#[derive(Serialize)]
struct TableSource {
    label: &'static str,
    rom_offset: String,
    entry_bytes: u8,
}

#[derive(Serialize)]
struct PortraitsSource {
    label: &'static str,
    rom_offset: String,
}

#[derive(Serialize)]
struct ShopkeeperOut<'a> {
    object_index: u32,
    object_id: u16,
    symbol: Option<&'a str>,
    facing: &'a Facing,
    dialogue_id: u16,
    x_cell: u32,
    y_cell: u32,
}

#[derive(Serialize)]
struct CounterGreetingOut<'a> {
    #[serde(flatten)]
    record: &'a ShopGreeting,
    rom_offset: &'a str,
    raw_hex: &'a str,
}

#[derive(Serialize)]
struct CounterOut<'a> {
    id: usize,
    live: bool,
    map_id: u16,
    kind: &'a str,
    x_cell: u16,
    y_cell: u16,
    inn_index: Option<usize>,
    shop_inventory_index: Option<usize>,
    portrait: &'a str,
    group: &'a ShopGroup,
    #[serde(skip_serializing_if = "Option::is_none")]
    greeting: Option<CounterGreetingOut<'a>>,
    rom_offset: &'a str,
    raw_hex: &'a str,
    map_symbol: Option<&'static str>,
    x_pixels: u16,
    y_pixels: u16,
    selector: String,
    index: usize,
    collision: Option<u8>,
    shopkeeper: Option<ShopkeeperOut<'a>>,
}

#[derive(Serialize)]
struct ShopItemOut {
    #[serde(flatten)]
    record: ShopItem,
    #[serde(rename = "type")]
    kind: ItemTypeOut,
    sell_price: u32,
}

#[derive(Serialize)]
struct InventoryOut {
    index: usize,
    rom_offset: String,
    raw_hex: String,
    item_count: usize,
    items: Vec<ShopItemOut>,
    reachable: bool,
    bound_by: Vec<usize>,
}

#[derive(Serialize)]
struct InnOut {
    #[serde(flatten)]
    record: InnRecord,
    rom_offset: String,
    raw_hex: String,
    portrait: String,
    cost_by_party_size: BTreeMap<String, u32>,
    bound_by: Vec<usize>,
    maps: Vec<Option<&'static str>>,
}

#[derive(Serialize)]
struct DeadCounter {
    id: usize,
    map_symbol: Option<&'static str>,
    selector: String,
    rom_offset: String,
}

#[derive(Serialize)]
struct StatRange {
    min: Option<u64>,
    max: Option<u64>,
}

#[derive(Serialize)]
struct ShopCensus {
    counters_by_group: BTreeMap<String, usize>,
    live_counters: usize,
    dead_counters: Vec<DeadCounter>,
    counters_bound_to_an_object: usize,
    live_counters_without_an_object: Vec<usize>,
    unreachable_inventories: Vec<usize>,
    inventory_sizes: StatRange,
    distinct_items_sold: usize,
    items_never_sold: Vec<u8>,
    items_sold_with_no_price: Vec<u8>,
    price_range: StatRange,
    inn_rates: StatRange,
    inns_with_alternate_text: Vec<usize>,
    distinct_portraits: usize,
    maps_with_a_counter: usize,
    counter_collision: BTreeMap<String, usize>,
}

#[derive(Serialize)]
struct ShopsManifest {
    file: &'static str,
    sha256: String,
    counters: usize,
    inventories: usize,
    inns: usize,
    prices: ManifestPrices,
    census: ShopCensus,
}

#[derive(Serialize)]
struct ManifestPrices {
    offset: String,
    sell_divisor: u32,
    unlimited_stock: bool,
}

/// A counter's standing cell: `GetChunkAndCollision` adds `$10` to Y.
fn cell(x: u16, y: u16) -> (u16, u16) {
    (x >> 4, (y + 0x10) >> 4)
}

struct Counter<'a> {
    row: &'a Location,
    record: ShopCounter,
    rom_offset: String,
    raw_hex: String,
    greeting_rom_offset: Option<String>,
    greeting_raw_hex: Option<String>,
    shopkeeper: Option<ShopkeeperOut<'a>>,
    collision: Option<u8>,
    bound: bool,
}

impl<'a> Counter<'a> {
    fn out(&'a self) -> CounterOut<'a> {
        let greeting = self
            .record
            .greeting
            .as_ref()
            .map(|record| CounterGreetingOut {
                record,
                rom_offset: self
                    .greeting_rom_offset
                    .as_deref()
                    .expect("greeting offset"),
                raw_hex: self.greeting_raw_hex.as_deref().expect("greeting hex"),
            });
        CounterOut {
            id: self.record.id,
            live: self.record.live,
            map_id: self.record.map_id,
            kind: &self.record.kind,
            x_cell: self.record.x_cell,
            y_cell: self.record.y_cell,
            inn_index: self.record.inn_index,
            shop_inventory_index: self.record.shop_inventory_index,
            portrait: &self.record.portrait,
            group: &self.record.group,
            greeting,
            rom_offset: &self.rom_offset,
            raw_hex: &self.raw_hex,
            map_symbol: self.row.map_symbol(),
            x_pixels: self.row.x,
            y_pixels: self.row.y,
            selector: format!("0x{:04X}", self.row.selector),
            index: self.row.index(),
            collision: self.collision,
            shopkeeper: self.shopkeeper.as_ref().map(|npc| ShopkeeperOut {
                object_index: npc.object_index,
                object_id: npc.object_id,
                symbol: npc.symbol,
                facing: npc.facing,
                dialogue_id: npc.dialogue_id,
                x_cell: npc.x_cell,
                y_cell: npc.y_cell,
            }),
        }
    }
}

fn counter<'a>(
    id: usize,
    row: &'a Location,
    objects: &HashMap<(u16, u32, u32), &'a Npc>,
    maps: &BTreeMap<u16, &ShopMap>,
    flow: &Flow,
    greetings: &[u16],
) -> Result<Counter<'a>, PackError> {
    let is_inn = row.is_inn();
    let index = row.index();
    let (x_cell, y_cell) = cell(row.x, row.y);
    let art = &flow.portrait_groups[usize::from(!is_inn)];
    let portrait = art.get(index).ok_or_else(|| {
        PackError(format!(
            "counter {id} selects portrait {index}, past the group's {}",
            art.len()
        ))
    })?;
    let keeper = objects.get(&(row.map_id, u32::from(row.x), u32::from(row.y)));
    let collision = maps.get(&row.map_id).and_then(|map| {
        map.collision
            .at(u32::from(x_cell), u32::from(y_cell))
            .map(|code| code.code())
    });
    let greeting = (!is_inn).then(|| greetings[index]);
    let record = ShopCounter {
        id,
        live: (row.x, row.y) != (0, 0),
        map_id: row.map_id,
        kind: if is_inn { "inn" } else { "shop" }.to_owned(),
        x_cell,
        y_cell,
        inn_index: is_inn.then_some(index),
        shop_inventory_index: row.shop_inventory_index(),
        portrait: format!("0x{portrait:06X}"),
        group: ShopGroup {
            id: row.group_id(),
            name: row.group_name().map(str::to_owned),
        },
        greeting: greeting.map(|word| ShopGreeting {
            index,
            trade_fragment: (word & 0xFF) as u8,
            text_variant: (word >> 8) as u8,
        }),
    };
    let shopkeeper = keeper.map(|npc| ShopkeeperOut {
        object_index: npc.index,
        object_id: npc.object_id,
        symbol: npc.symbol.as_deref(),
        facing: &npc.facing,
        dialogue_id: npc.dialogue_id,
        x_cell: npc.x_cell,
        y_cell: npc.y_cell,
    });
    Ok(Counter {
        row,
        bound: keeper.is_some(),
        record,
        rom_offset: hex6(row.rom_offset),
        raw_hex: crate::png::hex(&row.raw),
        greeting_rom_offset: greeting.map(|_| hex6(flow.greetings_table + index * 2)),
        greeting_raw_hex: greeting.map(|word| format!("{word:04x}")),
        shopkeeper,
        collision,
    })
}

/// The whole file and the portraits beside it, under `root`.
/// Returns `emit_shops`' manifest fragment.
pub fn build(rom: &Rom, root: &Path, maps: &[ShopMap]) -> Result<Json, PackError> {
    let data = rom.bytes();
    let flow = read_flow(rom)?;
    let lists = tables::inventories(data)?;
    let rows = tables::locations(data, lists.len())?;
    let prices = prices(data, flow.sell_divisor)?;
    let names = item_names(rom)?;
    let descriptions = descriptions::descriptions(data)?;
    let maps_by_id: BTreeMap<u16, &ShopMap> = maps.iter().map(|map| (map.id, map)).collect();
    let mut objects: HashMap<(u16, u32, u32), &Npc> = HashMap::new();
    for map in maps {
        for npc in &map.npcs {
            objects
                .entry((map.id, npc.x_pixels, npc.y_pixels))
                .or_insert(npc);
        }
    }

    let inn_indexes: BTreeSet<usize> = rows
        .iter()
        .filter(|row| row.group_id() == INN_GROUP)
        .map(Location::index)
        .collect();
    if inn_indexes.iter().copied().ne(0..inn_indexes.len()) {
        return Err(PackError(format!(
            "the location table binds inn indexes {inn_indexes:?}, which is not the rate \
             table's index space"
        )));
    }
    let rates: Vec<u16> = (0..inn_indexes.len())
        .map(|index| crate::m68k::w(data, flow.inn_table + index * 2))
        .collect::<Result<_, _>>()?;
    let greetings: Vec<u16> = (0..SHOP_COUNT)
        .map(|index| crate::m68k::w(data, flow.greetings_table + index * 2))
        .collect::<Result<_, _>>()?;

    let counters = rows
        .iter()
        .enumerate()
        .map(|(id, row)| counter(id, row, &objects, &maps_by_id, &flow, &greetings))
        .collect::<Result<Vec<_>, _>>()?;
    let mut bound: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for c in counters.iter().filter(|c| c.record.live) {
        if let Some(index) = c.record.shop_inventory_index {
            bound.entry(index).or_default().push(c.record.id);
        }
    }
    let inventories = inventories(&lists, &prices, &names, &descriptions, &bound)?;
    let inns = inns(&rates, &counters, &flow)?;
    let portraits = portraits::write(data, rom.decodes(), root)?;

    let census = census(&counters, &lists, &inventories, &rates, &prices, &flow);
    let unbound = census_unbound(&counters);
    if !unbound.is_empty() {
        return Err(PackError(format!(
            "these live counters name a position no map object occupies, so the shopkeeper \
             binding does not hold: {unbound:?}"
        )));
    }

    let counter_count = counters.len();
    let inventory_count = lists.len();
    let inn_count = rates.len();
    let file = ShopsFile {
        format_version: crate::PACK_FORMAT_VERSION,
        kind: "shops",
        counter_count,
        inventory_count,
        inn_count,
        source: source(&flow),
        rules: &flow.rules,
        counters: counters.iter().map(Counter::out).collect(),
        inventories,
        inns,
        portraits: &portraits,
        lines: lines(rom)?,
        census: &census,
    };
    let sha = crate::write_typed(root, FILE, &file)?;
    let manifest = ShopsManifest {
        file: FILE,
        sha256: sha,
        counters: counter_count,
        inventories: inventory_count,
        inns: inn_count,
        prices: ManifestPrices {
            offset: flow.rules.prices.price_offset,
            sell_divisor: flow.rules.prices.sell.divisor,
            unlimited_stock: flow.rules.prices.stock.unlimited,
        },
        census,
    };
    Json::from_serialize(&manifest, "shops manifest")
}

/// One `RunText` line in the dialogue charset, up to its `$FF`.
fn window_line(data: &[u8], address: usize) -> Result<String, PackError> {
    let tail = data
        .get(address..)
        .ok_or_else(|| PackError(format!("line at 0x{address:06X} is past the ROM")))?;
    let end = tail
        .iter()
        .position(|&byte| byte == 0xFF)
        .ok_or_else(|| PackError(format!("line at 0x{address:06X} has no terminator")))?;
    let decoded = decode_string(&tail[..end], "dialogue", 1)
        .map_err(|error| PackError(format!("line at 0x{address:06X}: {error}")))?;
    match decoded.get("text") {
        Some(Json::Str(text)) => Ok(text.clone()),
        _ => Err(PackError(format!(
            "line at 0x{address:06X} decoded no text"
        ))),
    }
}

/// The lines a shop or inn window says as the party leaves.
fn lines(rom: &Rom) -> Result<ShopLines, PackError> {
    let data = rom.bytes();
    let farewell = (0..FAREWELL_VARIANTS)
        .map(|index| {
            let address = crate::m68k::l(data, FAREWELL_TABLE + 4 * index)? as usize;
            window_line(data, address)
        })
        .collect::<Result<_, _>>()?;
    let inn_farewell = INN_FAREWELLS
        .iter()
        .map(|&address| window_line(data, address))
        .collect::<Result<_, _>>()?;
    Ok(ShopLines {
        farewell,
        inn_farewell,
    })
}

fn source(flow: &Flow) -> ShopSource {
    ShopSource {
        locations: LocationsSource {
            label: tables::LOCATIONS_LABEL,
            rom_offset: hex6(tables::LOCATIONS_START),
            entry_bytes: tables::LOCATION_ENTRY_BYTES,
            terminator: "0xFFFF",
        },
        inventories: InventoriesSource {
            label: tables::INVENTORIES_LABEL,
            rom_offset: hex6(tables::INVENTORIES_START),
            rom_end_exclusive: hex6(tables::INVENTORIES_END),
            terminator: "0xFF",
            indexing: tables::INDEXING,
        },
        inn_rates: TableSource {
            label: "loc_68112",
            rom_offset: hex6(flow.inn_table),
            entry_bytes: 2,
        },
        greetings: TableSource {
            label: "loc_68136",
            rom_offset: hex6(flow.greetings_table),
            entry_bytes: 2,
        },
        portraits: PortraitsSource {
            label: "ShopPortraitGroupsPtrs",
            rom_offset: hex6(flow.portrait_pointers),
        },
    }
}

fn inventories(
    lists: &[Inventory],
    prices: &[Price],
    names: &HashMap<u64, String>,
    descriptions: &[String],
    bound: &BTreeMap<usize, Vec<usize>>,
) -> Result<Vec<InventoryOut>, PackError> {
    let mut out = Vec::new();
    for list in lists {
        let mut items = Vec::new();
        for &item in &list.items {
            let p = price(prices, item);
            let display_name = names.get(&u64::from(item)).cloned().ok_or_else(|| {
                PackError(format!(
                    "shop {} sells item {item}, which has no name",
                    list.index
                ))
            })?;
            items.push(ShopItemOut {
                record: ShopItem {
                    item_id: item,
                    buy_price: u32::from(p.buy),
                    display_name,
                    symbol: item_symbol(item).expect("checked by the table").to_owned(),
                    description: usize::from(item)
                        .checked_sub(1)
                        .and_then(|index| descriptions.get(index))
                        .cloned()
                        .ok_or_else(|| {
                            PackError(format!(
                                "shop {} sells item {item}, which has no description",
                                list.index
                            ))
                        })?,
                },
                kind: item_type(p.kind),
                sell_price: p.sell,
            });
        }
        let by = bound.get(&list.index).cloned().unwrap_or_default();
        out.push(InventoryOut {
            index: list.index,
            rom_offset: hex6(list.rom_offset),
            raw_hex: crate::png::hex(&list.raw),
            item_count: list.items.len(),
            items,
            reachable: !by.is_empty(),
            bound_by: by,
        });
    }
    Ok(out)
}

fn inns(rates: &[u16], counters: &[Counter], flow: &Flow) -> Result<Vec<InnOut>, PackError> {
    let mut out = Vec::new();
    for (index, &word) in rates.iter().enumerate() {
        let rate = u32::from(word & 0xFF);
        let portrait = flow.portrait_groups[0]
            .get(index)
            .ok_or_else(|| PackError(format!("inn {index} has no innkeeper portrait")))?;
        let at: Vec<&Counter> = counters
            .iter()
            .filter(|c| c.record.inn_index == Some(index))
            .collect();
        let cost_by_party_size = (1..=MAX_PARTY)
            .map(|size| (size.to_string(), rate * size))
            .collect();
        out.push(InnOut {
            record: InnRecord {
                index,
                rate_per_character: rate,
                text_variant: (word >> 8) as u8,
            },
            rom_offset: hex6(flow.inn_table + index * 2),
            raw_hex: format!("{word:04x}"),
            portrait: format!("0x{portrait:06X}"),
            cost_by_party_size,
            bound_by: at.iter().map(|c| c.record.id).collect(),
            maps: at.iter().map(|c| c.row.map_symbol()).collect(),
        });
    }
    Ok(out)
}

fn census_unbound(counters: &[Counter]) -> Vec<usize> {
    counters
        .iter()
        .filter(|c| c.record.live && !c.bound)
        .map(|c| c.record.id)
        .collect()
}

fn census(
    counters: &[Counter],
    lists: &[Inventory],
    inventories: &[InventoryOut],
    rates: &[u16],
    prices: &[Price],
    flow: &Flow,
) -> ShopCensus {
    let mut counters_by_group: BTreeMap<String, usize> = BTreeMap::new();
    for c in counters {
        *counters_by_group
            .entry(c.row.group_id().to_string())
            .or_default() += 1;
    }
    let sold: BTreeSet<u8> = lists.iter().flat_map(|l| l.items.iter().copied()).collect();
    let unreachable_inventories: Vec<usize> = inventories
        .iter()
        .filter(|inv| !inv.reachable)
        .map(|inv| inv.index)
        .collect();
    let sizes = lists.iter().map(|l| l.items.len());
    let sold_prices = sold.iter().map(|&i| price(prices, i).buy);
    let inn_rates = rates.iter().map(|w| w & 0xFF);
    let mut counter_collision: BTreeMap<String, usize> = BTreeMap::new();
    for code in counters.iter().filter_map(|c| c.collision) {
        *counter_collision.entry(code.to_string()).or_default() += 1;
    }
    let range = |min: Option<u64>, max: Option<u64>| StatRange { min, max };
    let distinct_portraits: BTreeSet<u32> =
        flow.portrait_groups.iter().flatten().copied().collect();
    ShopCensus {
        counters_by_group,
        live_counters: counters.iter().filter(|c| c.record.live).count(),
        dead_counters: counters
            .iter()
            .filter(|c| !c.record.live)
            .map(|c| DeadCounter {
                id: c.record.id,
                map_symbol: c.row.map_symbol(),
                selector: format!("0x{:04X}", c.row.selector),
                rom_offset: hex6(c.row.rom_offset),
            })
            .collect(),
        counters_bound_to_an_object: counters.iter().filter(|c| c.bound).count(),
        live_counters_without_an_object: census_unbound(counters),
        unreachable_inventories,
        inventory_sizes: range(
            sizes.clone().min().map(|n| n as u64),
            sizes.max().map(|n| n as u64),
        ),
        distinct_items_sold: sold.len(),
        items_never_sold: (1..=ITEM_COUNT as u8)
            .filter(|item| !sold.contains(item))
            .collect(),
        items_sold_with_no_price: sold
            .iter()
            .copied()
            .filter(|&item| price(prices, item).buy == 0)
            .collect(),
        price_range: range(
            sold_prices.clone().min().map(u64::from),
            sold_prices.max().map(u64::from),
        ),
        inn_rates: range(
            inn_rates.clone().min().map(u64::from),
            inn_rates.max().map(u64::from),
        ),
        inns_with_alternate_text: rates
            .iter()
            .enumerate()
            .filter(|(_, w)| *w >> 8 != 0)
            .map(|(index, _)| index)
            .collect(),
        distinct_portraits: distinct_portraits.len(),
        maps_with_a_counter: counters
            .iter()
            .map(|c| c.row.map_id)
            .collect::<BTreeSet<_>>()
            .len(),
        counter_collision,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_counter_stands_on_the_cell_its_y_is_shifted_into() {
        assert_eq!(cell(656, 464), (41, 30));
        assert_eq!(cell(0, 0), (0, 1));
    }

    #[test]
    fn an_item_type_outside_the_table_has_no_name() {
        let named = serde_json::to_value(item_type(8)).unwrap();
        assert_eq!(named["name"], "disposable_item");
        assert!(serde_json::to_value(item_type(11)).unwrap()["name"].is_null());
    }

    #[test]
    fn counter_portraits_use_inn_or_shop_index_spaces_and_group_two_reuses_shops() {
        let flow = Flow {
            rules: flow::FlowRules::default(),
            sell_divisor: 2,
            inn_table: 0,
            greetings_table: 0,
            portrait_pointers: 0,
            portrait_groups: [vec![0x100, 0x110], vec![0x200, 0x210, 0x220]],
        };
        let objects = HashMap::new();
        let maps = BTreeMap::new();
        let greetings = [0, 0, 0x0102];
        for (selector, portrait) in [
            (0x0001, "0x000110"),
            (0x0102, "0x000220"),
            (0x0202, "0x000220"),
        ] {
            let row = Location {
                rom_offset: 0,
                raw: [0; 8],
                map_id: 1,
                x: 16,
                y: 32,
                selector,
            };
            let c = counter(0, &row, &objects, &maps, &flow, &greetings).unwrap();
            assert_eq!(c.record.portrait, portrait);
            if row.is_inn() {
                assert!(c.record.greeting.is_none());
                assert_eq!(c.record.inn_index, Some(1));
                assert_eq!(c.record.shop_inventory_index, None);
            } else {
                let greeting = c.record.greeting.unwrap();
                assert_eq!(
                    (
                        greeting.index,
                        greeting.text_variant,
                        greeting.trade_fragment
                    ),
                    (2, 1, 2)
                );
                assert_eq!(c.record.shop_inventory_index, Some(2));
                assert_eq!(c.record.inn_index, None);
            }
        }
        let row = Location {
            rom_offset: 0,
            raw: [0; 8],
            map_id: 1,
            x: 16,
            y: 32,
            selector: 3,
        };
        let error = counter(0, &row, &objects, &maps, &flow, &greetings)
            .err()
            .expect("out-of-group portrait accepted");
        assert!(error.0.contains("selects portrait 3"), "{error}");
    }

    #[test]
    fn typed_shops_file_round_trips_through_psiv_data() {
        let rules = flow::FlowRules::default();
        let flow = Flow {
            rules,
            sell_divisor: 2,
            inn_table: 0,
            greetings_table: 0,
            portrait_pointers: 0,
            portrait_groups: [vec![0x100], vec![0x200]],
        };
        let objects = HashMap::new();
        let maps = BTreeMap::new();
        let row = Location {
            rom_offset: 0x68394,
            raw: [0; 8],
            map_id: 1,
            x: 16,
            y: 32,
            selector: 0x0100,
        };
        let counters = [counter(0, &row, &objects, &maps, &flow, &[0x0102]).unwrap()];
        let file = ShopsFile {
            format_version: crate::PACK_FORMAT_VERSION,
            kind: "shops",
            counter_count: 1,
            inventory_count: 1,
            inn_count: 1,
            source: source(&flow),
            rules: &flow.rules,
            counters: counters.iter().map(Counter::out).collect(),
            inventories: vec![InventoryOut {
                index: 0,
                rom_offset: "0x0681A4".into(),
                raw_hex: "01ff".into(),
                item_count: 1,
                items: vec![ShopItemOut {
                    record: ShopItem {
                        item_id: 1,
                        buy_price: 60,
                        display_name: "Dagger".into(),
                        symbol: "ItemID_Dagger".into(),
                        description: "Desc".into(),
                    },
                    kind: item_type(1),
                    sell_price: 30,
                }],
                reachable: true,
                bound_by: vec![0],
            }],
            inns: vec![InnOut {
                record: InnRecord {
                    index: 0,
                    rate_per_character: 10,
                    text_variant: 0,
                },
                rom_offset: "0x068112".into(),
                raw_hex: "000a".into(),
                portrait: "0x000100".into(),
                cost_by_party_size: [("1".to_owned(), 10)].into(),
                bound_by: Vec::new(),
                maps: Vec::new(),
            }],
            portraits: &[portraits::Portrait {
                record: psiv_data::ShopPortrait {
                    art: "0x000100".into(),
                    png: "shops/portraits/000100.png".into(),
                },
                png_sha256: "deadbeef".into(),
                source_consumed: 16,
                mapping: "0x2A2B36".into(),
                size_pixels: [48, 48],
                cram_line: 2,
            }],
            lines: ShopLines {
                farewell: vec!["Bye".into()],
                inn_farewell: vec!["Rest".into()],
            },
            census: &census(&counters, &[], &[], &[10], &[], &flow),
        };
        let bytes = crate::json::pack_bytes_serialize(&file).unwrap();
        let data: psiv_data::ShopData = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(data.counters.len(), 1);
        assert_eq!(data.inventories[0].items[0].buy_price, 60);
        assert_eq!(data.inns[0].rate_per_character, 10);
        assert_eq!(data.portraits[0].art, "0x000100");
    }
}
