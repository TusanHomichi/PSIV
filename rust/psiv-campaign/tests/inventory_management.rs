//! Synthetic (zero-ROM) tests for ordinary pad-input inventory management:
//! optional selling of all copies at shops (`sell` with `all: true`), explicit
//! route-defined expendables on full-pack chests (`open_chest` with
//! `expendables`), validation, and strict halt preservation.

use std::fs;
use std::path::{Path, PathBuf};

use psiv_campaign::driver::Driver;
use psiv_campaign::exec::{Memory, execute};
use psiv_campaign::halt::HaltKind;
use psiv_campaign::route::{NameOrId, Route};
use psiv_campaign::validate::validate;
use psiv_core::{
    CharId, Direction, Flag, GameState, INVENTORY_SLOTS, PARTY_SLOTS, RetailLocation, RetailSave,
};
use psiv_data::{BattleFiles, GameData};
use psiv_runtime::Session;

const SANDBOX_MAP: u16 = 16;
const IRON_BLADE: u8 = 1;
const OLD_CLUB: u8 = 2;
const TONIC: u8 = 125;
const RELIC: u8 = 141;

fn copy_dir_all(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).expect("create temp sandbox dir");
    for entry in fs::read_dir(src).expect("read sandbox dir") {
        let entry = entry.expect("dir entry");
        let ty = entry.file_type().expect("file type");
        let target = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_all(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).expect("copy sandbox file");
        }
    }
}

/// Copies the tracked zero-ROM MIT `packs/sandbox` into a scratch directory and
/// adds a shop counter, an inn counter, an expendable weapon (`OLD-CLUB`), and
/// a necessary key item (`RELIC`) so all tests run without a ROM or local pack.
struct SyntheticPack {
    _dir: psiv_testkit::TempDir,
    data: GameData,
    battle: BattleFiles,
}

impl SyntheticPack {
    fn build(tag: &str) -> Self {
        let dir = psiv_testkit::scratch_dir(&format!("inv-mgmt-{tag}"));
        let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../packs/sandbox");
        copy_dir_all(&src, dir.path());

        // Add OLD-CLUB (id 2, cost 40) and RELIC (id 141, kind 9, cost 0 -> necessary).
        let equip_path = dir.path().join("battle/equipment.json");
        let mut equip: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&equip_path).unwrap()).unwrap();
        equip["items"].as_array_mut().unwrap().push(serde_json::json!({
            "bonuses": {"agility": 0, "attack": 2, "defense": 0, "dexterity": 0, "magic_defense": 0, "mental": 0, "strength": 0},
            "display_name": "OLD-CLUB",
            "element": {"id": 1, "name": "physical", "role": "attack_element"},
            "equippable_by_mask": "0xFFFF",
            "id": OLD_CLUB,
            "is_weapon": true,
            "meseta_cost": 40,
            "multi_target": false,
            "post_attack_effect_id": null,
            "symbol": "OldClub",
            "two_handed": false,
            "type": {"id": 1, "name": "weapon_single"}
        }));
        equip["items"].as_array_mut().unwrap().push(serde_json::json!({
            "bonuses": {"agility": 0, "attack": 0, "defense": 0, "dexterity": 0, "magic_defense": 0, "mental": 0, "strength": 0},
            "display_name": "RELIC",
            "element": {"id": 0, "name": "none", "role": null},
            "equippable_by_mask": "0x0000",
            "id": RELIC,
            "is_weapon": false,
            "meseta_cost": 0,
            "multi_target": false,
            "post_attack_effect_id": null,
            "symbol": "Relic",
            "two_handed": false,
            "type": {"id": 9, "name": "key_item"}
        }));
        equip["types"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "element_role": null,
                "equippable": false,
                "is_weapon": false,
                "multi_target": false,
                "name": "key_item",
                "slot": "none",
                "two_handed": false,
                "type": 9
            }));
        equip["count"] = serde_json::json!(equip["items"].as_array().unwrap().len());
        fs::write(&equip_path, serde_json::to_string_pretty(&equip).unwrap()).unwrap();

        // Mark counter cells (4, 5) for the trade shop and (6, 5) for the inn on SandboxTown,
        // and place the two shopkeeper NPCs behind the counters at (4, 4) and (6, 4).
        let map_path = dir.path().join("maps/010_SandboxTown.json");
        let mut map: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&map_path).unwrap()).unwrap();
        let rows = map["collision"]["rows"].as_array_mut().unwrap();
        rows[5].as_array_mut().unwrap()[4] = serde_json::json!(12);
        rows[5].as_array_mut().unwrap()[6] = serde_json::json!(12);
        let npcs = map["npcs"].as_array_mut().unwrap();
        let next_idx = npcs.len();
        for (offset, x_cell) in [(0usize, 4u16), (1usize, 6u16)] {
            npcs.push(serde_json::json!({
                "art_tile": 0,
                "dialogue_id": 0,
                "facing": {"id": 0, "name": "down"},
                "index": next_idx + offset,
                "object_id": 56,
                "record_offset": "0x000000",
                "sprite": {
                    "idle_sequence": "idle_down",
                    "sheet": "Guide",
                    "sheets": "sprites/npcs.json",
                    "walk_sequence": "walk_down"
                },
                "sprite_reason": null,
                "symbol": "NPCType1",
                "x_cell": x_cell,
                "x_pixels": u32::from(x_cell) * 16,
                "y_cell": 4,
                "y_pixels": 48
            }));
        }
        fs::write(&map_path, serde_json::to_string_pretty(&map).unwrap()).unwrap();

        // Write shops.json with a trade shop at (4, 4) and an inn at (6, 4).
        let shops = serde_json::json!({
            "counters": [
                {
                    "id": 0,
                    "map_id": SANDBOX_MAP,
                    "kind": "shop",
                    "x_cell": 4,
                    "y_cell": 4,
                    "shop_inventory_index": 0,
                    "portrait": "0x0",
                    "group": {"id": 1, "name": "shop"},
                    "greeting": {"index": 0, "trade_fragment": 2, "text_variant": 0}
                },
                {
                    "id": 1,
                    "map_id": SANDBOX_MAP,
                    "kind": "inn",
                    "x_cell": 6,
                    "y_cell": 4,
                    "inn_index": 0,
                    "portrait": "0x0",
                    "group": {"id": 0, "name": "inn"}
                }
            ],
            "inventories": [
                {
                    "index": 0,
                    "items": [
                        {
                            "item_id": TONIC,
                            "buy_price": 15,
                            "display_name": "TONIC",
                            "symbol": "Tonic",
                            "description": "Restores HP."
                        }
                    ]
                }
            ],
            "inns": [
                {"index": 0, "rate_per_character": 10, "text_variant": 0}
            ]
        });
        fs::write(
            dir.path().join("shops.json"),
            serde_json::to_string_pretty(&shops).unwrap(),
        )
        .unwrap();

        let data = GameData::load(dir.path()).expect("synthetic pack loads");
        let battle = BattleFiles::load(dir.path()).expect("synthetic battle files load");
        Self {
            _dir: dir,
            data,
            battle,
        }
    }

    fn driver(&self, x: u16, y: u16, items: &[u8], money: u32) -> Driver {
        let initial = Session::start(self.data.clone())
            .with_battles(self.battle.clone())
            .field()
            .expect("synthetic field boots");
        let mut game = GameState::from_snapshot(&initial.runtime().game().snapshot());
        let mut party: [Option<CharId>; PARTY_SLOTS] = [None; PARTY_SLOTS];
        party[0] = Some(CharId(0));
        game.set_party(party);
        for &item in items {
            game.inventory_mut()
                .add(item)
                .expect("room in synthetic pack");
        }
        game.set_money(money);
        let session = Session::start(self.data.clone())
            .with_battles(self.battle.clone())
            .from_save(RetailSave {
                snapshot: game.snapshot(),
                location: RetailLocation {
                    world_index: 0,
                    map_index_2: 0,
                    map_index: SANDBOX_MAP,
                    char_x: x * 16,
                    char_y: y * 16,
                },
            })
            .expect("synthetic save loads");
        Driver::new(session, None)
    }
}

fn inventory_ids(driver: &Driver) -> Vec<u8> {
    driver
        .runtime()
        .game()
        .inventory()
        .slots()
        .iter()
        .copied()
        .filter(|&id| id != 0)
        .collect()
}

#[test]
fn sell_all_sells_zero_one_and_many_copies_without_halting_on_zero() {
    let pack = SyntheticPack::build("sell-all");

    // 0 copies in an empty pack: opens counter, leaves cleanly, no halt.
    let mut empty = pack.driver(4, 6, &[], 500);
    empty
        .sell_all(&NameOrId::Name("OLD-CLUB".into()), Some(Direction::Up))
        .expect("0 copies in empty pack completes");
    assert!(empty.session().shop_view().is_none());
    assert_eq!(empty.runtime().game().money(), 500);
    assert!(
        empty
            .pending_decisions()
            .iter()
            .any(|d| d.contains("sold 0")),
        "{:?}",
        empty.pending_decisions()
    );

    // 0 copies in a non-empty pack: leaves other items intact.
    let mut non_empty = pack.driver(4, 6, &[IRON_BLADE, RELIC], 500);
    non_empty
        .sell_all(&NameOrId::Name("OLD-CLUB".into()), Some(Direction::Up))
        .expect("0 copies in non-empty pack completes");
    assert_eq!(inventory_ids(&non_empty), vec![IRON_BLADE, RELIC]);
    assert_eq!(non_empty.runtime().game().money(), 500);

    // Interleaved 5 copies: sells every copy, pays half-price (20 each = 100), preserves others.
    let items = [
        OLD_CLUB, IRON_BLADE, OLD_CLUB, OLD_CLUB, RELIC, OLD_CLUB, OLD_CLUB,
    ];
    let mut many = pack.driver(4, 6, &items, 500);
    many.sell_all(&NameOrId::Name("OLD-CLUB".into()), Some(Direction::Up))
        .expect("all 5 copies sold");
    assert!(many.session().shop_view().is_none());
    assert_eq!(inventory_ids(&many), vec![IRON_BLADE, RELIC]);
    assert_eq!(many.runtime().game().money(), 600);
    assert!(
        many.pending_decisions()
            .iter()
            .any(|d| d.contains("sold 5")),
        "{:?}",
        many.pending_decisions()
    );

    // Selling the sole item in a 1-slot pack empties the pack cleanly.
    let mut sole = pack.driver(4, 6, &[OLD_CLUB], 100);
    sole.sell_all(&NameOrId::Id(u16::from(OLD_CLUB)), Some(Direction::Up))
        .expect("last item sold cleanly");
    assert!(inventory_ids(&sole).is_empty());
    assert_eq!(sole.runtime().game().money(), 120);
}

#[test]
fn strict_sell_and_sell_all_preserve_halt_semantics() {
    let pack = SyntheticPack::build("sell-halts");

    // Strict sell (all = false) still halts with MenuEntryMissing on 0 copies.
    let mut strict = pack.driver(4, 6, &[IRON_BLADE], 500);
    let halt = strict
        .sell(&NameOrId::Name("OLD-CLUB".into()), Some(Direction::Up))
        .expect_err("strict sell halts when absent");
    assert_eq!(halt.kind, HaltKind::MenuEntryMissing, "{halt:?}");

    // sell_all at an inn counter halts instead of silently succeeding on 0 copies.
    let mut inn = pack.driver(6, 6, &[], 500);
    let halt = inn
        .sell_all(&NameOrId::Name("OLD-CLUB".into()), Some(Direction::Up))
        .expect_err("sell_all at an inn must halt");
    assert_eq!(halt.kind, HaltKind::UnexpectedState, "{halt:?}");

    // sell_all away from any counter halts instead of silently succeeding.
    let mut nowhere = pack.driver(10, 10, &[], 500);
    let halt = nowhere
        .sell_all(&NameOrId::Name("OLD-CLUB".into()), None)
        .expect_err("sell_all away from counter must halt");
    assert_eq!(halt.kind, HaltKind::WrongObject, "{halt:?}");
}

#[test]
fn full_pack_chest_without_expendables_still_halts() {
    let pack = SyntheticPack::build("chest-strict-full");
    let mut items = vec![OLD_CLUB; INVENTORY_SLOTS - 1];
    items.push(RELIC);
    let mut driver = pack.driver(15, 6, &items, 0);

    let halt = driver
        .open_chest(0)
        .expect_err("full pack with empty expendables must halt");
    assert_eq!(halt.kind, HaltKind::UnexpectedState, "{halt:?}");
    assert!(
        halt.detail.contains("full item pack"),
        "detail: {}",
        halt.detail
    );
    assert!(
        !driver.runtime().game().is_set(Flag::chest(0)),
        "chest flag stays clear"
    );
    assert_eq!(inventory_ids(&driver), items);
}

#[test]
fn full_pack_chest_discards_first_listed_expendable_in_preference_order() {
    let pack = SyntheticPack::build("chest-discard");
    // Put RELIC at slot 0, 38x IRON BLADE at slots 1..39, and OLD-CLUB at slot 39.
    // Preference order lists OLD-CLUB before IRON BLADE, so OLD-CLUB must be chosen
    // even though IRON BLADE sits earlier in the pack.
    let mut items = Vec::with_capacity(INVENTORY_SLOTS);
    items.push(RELIC);
    items.extend(std::iter::repeat_n(IRON_BLADE, INVENTORY_SLOTS - 2));
    items.push(OLD_CLUB);
    let mut driver = pack.driver(15, 6, &items, 0);

    driver
        .open_chest_with_expendables(
            0,
            &[
                NameOrId::Name("OLD-CLUB".into()),
                NameOrId::Name("IRON BLADE".into()),
            ],
        )
        .expect("chest discards OLD-CLUB and procures TONIC");

    let after = inventory_ids(&driver);
    assert_eq!(after.len(), INVENTORY_SLOTS);
    assert!(driver.runtime().game().is_set(Flag::chest(0)));
    assert!(after.contains(&TONIC), "chest item procured");
    assert!(after.contains(&RELIC), "key item preserved");
    assert!(!after.contains(&OLD_CLUB), "preferred expendable discarded");
    assert_eq!(
        after.iter().filter(|&&id| id == IRON_BLADE).count(),
        INVENTORY_SLOTS - 2,
        "secondary expendable untouched"
    );
    assert!(
        driver
            .pending_decisions()
            .iter()
            .any(|d| d.contains("chest discard OLD-CLUB")),
        "{:?}",
        driver.pending_decisions()
    );
}

#[test]
fn full_pack_chest_halts_when_no_expendable_matches_or_item_is_necessary() {
    let pack = SyntheticPack::build("chest-refusals");

    // No listed expendable held in the pack -> halt.
    let blades = vec![IRON_BLADE; INVENTORY_SLOTS];
    let mut no_match = pack.driver(15, 6, &blades, 0);
    let halt = no_match
        .open_chest_with_expendables(0, &[NameOrId::Name("OLD-CLUB".into())])
        .expect_err("must halt when none of the expendables are held");
    assert_eq!(halt.kind, HaltKind::UnexpectedState, "{halt:?}");
    assert!(
        halt.detail.contains("none of the route's expendables"),
        "{}",
        halt.detail
    );
    assert!(!no_match.runtime().game().is_set(Flag::chest(0)));

    // Necessary key item listed as expendable -> cartridge replies LootBlocked, driver halts.
    let relics = vec![RELIC; INVENTORY_SLOTS];
    let mut necessary = pack.driver(15, 6, &relics, 0);
    let halt = necessary
        .open_chest_with_expendables(0, &[NameOrId::Name("RELIC".into())])
        .expect_err("must halt when cartridge blocks discarding a necessary item");
    assert_eq!(halt.kind, HaltKind::UnexpectedState, "{halt:?}");
    assert!(
        halt.detail.contains("chest discard refused"),
        "{}",
        halt.detail
    );
    assert!(!necessary.runtime().game().is_set(Flag::chest(0)));
}

#[test]
fn route_parse_and_validate_cover_sell_all_and_chest_expendables() {
    let pack = SyntheticPack::build("validate");
    let json = r#"{
      "format": 1,
      "title": "Inventory management route",
      "start": {"map": 16, "cell": [4, 6]},
      "chapters": [{
        "id": "shop-and-chest",
        "title": "Clear pack then open chest",
        "source": "synthetic",
        "random_battle_policy": "attack_all",
        "objectives": [
          {"do": "sell", "item": "OLD-CLUB", "all": true, "face": "up"},
          {"do": "buy", "item": "TONIC", "count": 2, "face": "up"},
          {"do": "open_chest", "chest": 0, "expendables": ["OLD-CLUB", "IRON BLADE"]},
          {"do": "expect", "items_held": ["TONIC", "RELIC"], "items_absent": ["OLD-CLUB"]}
        ],
        "closing": [{"map": 16}]
      }]
    }"#;
    let route = Route::parse(json).expect("route parses");
    let round_trip = Route::parse(&serde_json::to_string(&route).unwrap()).unwrap();
    assert_eq!(route, round_trip);

    let report = validate(&route, &pack.data, &pack.battle);
    assert!(report.is_ok(), "errors: {:?}", report.errors);

    // A valid item need not be disposable. Test the cartridge's two
    // guards independently, including an old pack without a price word.
    let mut battle = pack.battle;
    for (kind, price) in [(9, Some(40)), (1, Some(0)), (1, None)] {
        let equipment = battle
            .equipment
            .items
            .iter_mut()
            .find(|i| i.id == RELIC)
            .unwrap();
        equipment.kind.id = kind;
        equipment.meseta_cost = price;
        for value in [r#""RELIC""#, "141"] {
            let input = json.replace(
                r#""OLD-CLUB", "IRON BLADE""#,
                &format!(r#""OLD-CLUB", {value}"#),
            );
            let bad = Route::parse(&input).unwrap();
            let errors = validate(&bad, &pack.data, &battle).errors;
            assert!(
                errors.iter().any(|e| e.chapter == "shop-and-chest"
                    && e.objective == Some(2)
                    && e.reason.contains("expendables[1]")
                    && e.reason.contains("cannot be discarded")),
                "kind {kind}, price {price:?}, item {value}: {errors:?}"
            );
        }
    }

    // Negative control: typo in open_chest.expendables is rejected statically.
    let bad = json.replace("\"OLD-CLUB\", \"IRON BLADE\"", "\"NO-SUCH-ITEM\"");
    let bad_route = Route::parse(&bad).expect("bad route parses");
    let bad_report = validate(&bad_route, &pack.data, &battle);
    assert!(
        bad_report
            .errors
            .iter()
            .any(|e| e.chapter == "shop-and-chest"
                && e.objective == Some(2)
                && e.reason.contains("NO-SUCH-ITEM")),
        "{:?}",
        bad_report.errors
    );
}

#[test]
fn shop_cleanup_before_buy_and_chest_passes_and_removing_it_halts() {
    let pack = SyntheticPack::build("end-to-end");
    let mut full = vec![OLD_CLUB; INVENTORY_SLOTS - 1];
    full.push(RELIC);

    let route_json = r#"{
      "format": 1,
      "title": "Cleanup before buy and chest",
      "start": {"map": 16, "cell": [4, 6]},
      "chapters": [{
        "id": "cleanup",
        "title": "Sell all drops then buy and open chest",
        "source": "synthetic",
        "random_battle_policy": "attack_all",
        "objectives": [
          {"do": "sell", "item": "OLD-CLUB", "all": true, "face": "up"},
          {"do": "buy", "item": "TONIC", "count": 2, "face": "up"},
          {"do": "open_chest", "chest": 0},
          {"do": "expect", "items_held": ["TONIC", "RELIC"], "items_absent": ["OLD-CLUB"]}
        ],
        "closing": [{"map": 16}]
      }]
    }"#;
    let route = Route::parse(route_json).unwrap();
    let mut driver = pack.driver(4, 6, &full, 100);
    let mut memory = Memory::default();
    for step in &route.chapters[0].objectives {
        execute(&mut driver, &mut memory, &step.objective)
            .unwrap_or_else(|h| panic!("step {:?} halted: {h:?}", step.objective));
    }
    let after = inventory_ids(&driver);
    assert_eq!(after.iter().filter(|&&id| id == TONIC).count(), 3);
    assert_eq!(after.iter().filter(|&&id| id == RELIC).count(), 1);
    assert_eq!(after.len(), 4);

    // Negative mutation: drop the sell-all objective and the full pack halts on buy.
    let mut broken_driver = pack.driver(4, 6, &full, 100);
    let mut broken_memory = Memory::default();
    let halt = execute(
        &mut broken_driver,
        &mut broken_memory,
        &route.chapters[0].objectives[1].objective,
    )
    .expect_err("without cleanup, buy on a 40/40 pack must halt");
    assert_eq!(halt.kind, HaltKind::UnexpectedState, "{halt:?}");
    assert!(
        halt.detail.contains("You can't carry anything else."),
        "{}",
        halt.detail
    );
}
