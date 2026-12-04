//! The route validator: it accepts the shipped route and rejects mutated
//! copies (negative controls), naming chapter, objective index and reason.

mod common;

use common::{MAIN_ROUTE, pack};
use psiv_campaign::route::Route;
use psiv_campaign::validate::{Report, validate};

fn main_text() -> String {
    std::fs::read_to_string(MAIN_ROUTE).expect("routes/main.json is committed")
}

fn run(text: &str) -> Option<Report> {
    let pack = pack()?;
    let route = Route::parse(text).expect("route parses");
    Some(validate(&route, &pack.data, &pack.battle))
}

/// Replaces exactly one occurrence, so a mutation that stops matching the
/// file fails loudly instead of silently testing the unmodified route.
fn mutate(text: &str, from: &str, to: &str) -> String {
    assert_eq!(
        text.matches(from).count(),
        1,
        "mutation anchor {from:?} must occur exactly once"
    );
    text.replace(from, to)
}

#[test]
fn the_shipped_route_parses_and_has_its_chapters_in_order() {
    let route = Route::parse(&main_text()).expect("main.json parses");
    let ids: Vec<&str> = route.chapters.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids.first(), Some(&"academy"));
    assert_eq!(ids.last(), Some(&"profound-darkness"));
    assert_eq!(
        ids[ids.len() - 37..],
        [
            "esper-inner-sanctuary",
            "gumbious-torch-stolen",
            "air-castle-arrival",
            "air-castle-xe-athoul-room",
            "air-castle-recovery-tile",
            "air-castle-xe-athoul",
            "jut-outfit",
            "air-castle-training",
            "air-castle-inner",
            "air-castle-lashiec",
            "jut-inn",
            "dezolis-eclipse-torch",
            "garuberk-tower-first-eye",
            "garuberk-tower-second-eye",
            "garuberk-dark-force-2",
            "meese-supplies",
            "gumbious-bishop",
            "mota-training",
            "seth-island",
            "island-cave",
            "soldiers-temple",
            "aero-prism-dark-force-3",
            "le-roof-meeting",
            "strength-tower-top",
            "de-vars",
            "courage-tower-top",
            "sa-lews",
            "le-roof-again",
            "before-elsydeon-cave",
            "elsydeon",
            "reunion",
            "anger-tower-top",
            "alys-illusion",
            "rykros-departure",
            "edge-training",
            "the-edge",
            "profound-darkness"
        ][..]
    );
    assert!(ids.contains(&"nurvus-zio"));
    assert!(ids.contains(&"aiedo"));
    assert!(ids.contains(&"north-bank"));
    for chapter in &route.chapters {
        assert!(!chapter.source.is_empty(), "{} cites no source", chapter.id);
        assert!(!chapter.closing.is_empty(), "{} has no closing", chapter.id);
    }
}

#[test]
fn the_validator_accepts_the_shipped_route() {
    let Some(report) = run(&main_text()) else {
        return;
    };
    assert!(
        report.is_ok(),
        "errors: {:#?}",
        report
            .errors
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
    );
    assert!(report.objectives > 150);
    assert!(report.planned_warps > 80);
}

/// The grave's stairs are blocked by the objects the scene moves aside, so the
/// walk down them is only plannable because the `interact` that starts the scene
/// declares the cells it opens. Drop the declaration and the stairs walk is
/// rejected in its chapter, naming the warp.
#[test]
fn the_grave_stairs_are_plannable_only_through_the_interacts_opens() {
    let text = mutate(
        &main_text(),
        "\"opens\": [[20, 24], [21, 24], [20, 25], [21, 25]], \"note\": \"Speak at the grave's middle blocks",
        "\"note\": \"Speak at the grave's middle blocks",
    );
    let Some(report) = run(&text) else { return };
    let error = report
        .errors
        .iter()
        .find(|e| e.chapter == "dezolis-tyler-grave")
        .expect("the stairs walk is rejected in its chapter");
    assert!(error.reason.contains("via_warp 7"), "{}", error.reason);
}

const GRAVE_INTERACT: &str = "{\"do\": \"interact\", \"cell\": [20, 26], \"face\": \"up\", \"opens\": [[20, 24], [21, 24], [20, 25], [21, 25]], \"note\": \"Speak at the grave's middle blocks";
const GRAVE_EXPECT: &str = "{\"do\": \"expect\", \"map\": 288, \"party\": [\"Chaz\", \"Rika\", \"Rune\", \"Wren\", \"Raja\"], \"flags_set\": [\"event:0x81\", \"event:0x84\"], \"note\": \"the scene ran";

/// Opens add up: cells a `wait` opened stay open when the `interact` after
/// it on the same map opens another (here the cell the party stands on, which
/// frees nothing), so the stairs walk is still plannable.
#[test]
fn an_interact_adds_to_the_cells_already_open_on_its_map() {
    let text = mutate(
        &main_text(),
        GRAVE_INTERACT,
        "{\"do\": \"wait\", \"frames\": 1, \"opens\": [[20, 24], [21, 24], [20, 25], [21, 25]]},\n        \
         {\"do\": \"interact\", \"cell\": [20, 26], \"face\": \"up\", \"opens\": [[20, 26]], \"note\": \"Speak at the grave's middle blocks",
    );
    let Some(report) = run(&text) else { return };
    assert!(
        report.is_ok(),
        "errors: {:#?}",
        report
            .errors
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
    );
}

/// Losing track of the party closes what was open: after an `expect` that
/// names another map and no cell, a later `expect` back on the grave's map
/// does not bring the scene's opened cells back, so the stairs walk is
/// rejected again.
#[test]
fn an_unknown_position_closes_the_cells_an_interact_opened() {
    let text = mutate(
        &main_text(),
        GRAVE_EXPECT,
        &format!(
            "{{\"do\": \"expect\", \"map\": 1}},\n        {}",
            GRAVE_EXPECT.replace("\"map\": 288,", "\"map\": 288, \"cell\": [20, 26],")
        ),
    );
    let Some(report) = run(&text) else { return };
    let error = report
        .errors
        .iter()
        .find(|e| e.chapter == "dezolis-tyler-grave")
        .expect("the stairs walk is rejected in its chapter");
    assert!(error.reason.contains("via_warp 7"), "{}", error.reason);
}

/// An item is the same item by name, in another case, or by number: held
/// and absent at once is rejected however the two claims spell it.
#[test]
fn an_item_held_and_absent_under_another_spelling_is_rejected() {
    const SUPPLIES: &str = "\"items_held\": [\"SOL-DEW\", \"MOON-DEW\", \"STAR-DEW\"], \"items_absent\": [\"HUNT-KNIFE\", \"LTHR-CLOTH\"], \"note\": \"the supplies in the pack\"";
    let Some(pack) = pack() else { return };
    let sol_dew = pack
        .battle
        .equipment
        .items
        .iter()
        .find(|i| i.display_name.as_deref() == Some("SOL-DEW"))
        .expect("the pack names SOL-DEW")
        .id;
    for absent in [format!("{sol_dew}"), "\"sol-dew\"".to_owned()] {
        let text = mutate(
            &main_text(),
            SUPPLIES,
            &SUPPLIES.replace("\"LTHR-CLOTH\"]", &format!("\"LTHR-CLOTH\", {absent}]")),
        );
        let report = run(&text).unwrap();
        let error = report
            .errors
            .iter()
            .find(|e| e.reason.contains("both held and absent"))
            .unwrap_or_else(|| panic!("{absent}: {:?}", report.errors));
        assert_eq!(error.chapter, "meese-supplies");
        assert!(error.reason.contains("SOL-DEW"), "{}", error.reason);
    }
}

#[test]
fn a_wrong_item_id_is_rejected_with_its_location() {
    let text = mutate(
        &main_text(),
        "\"item\": \"STEL-SWORD\", \"count\": 1",
        "\"item\": \"NO-SUCH-ITEM\", \"count\": 1",
    );
    let Some(report) = run(&text) else { return };
    let error = report
        .errors
        .iter()
        .find(|e| e.reason.contains("NO-SUCH-ITEM"))
        .expect("the bad item is reported");
    assert_eq!(error.chapter, "zema-outfit");
    assert!(error.objective.is_some());
    assert!(error.to_string().contains("zema-outfit"));
    // A numeric id past the table is rejected the same way.
    let numeric = mutate(
        &main_text(),
        "\"item\": \"CIRCLET\", \"count\": 1",
        "\"item\": 250, \"count\": 1",
    );
    let report = run(&numeric).unwrap();
    assert!(report.errors.iter().any(|e| e.reason.contains("item #250")));
}

/// An `expect`'s inventory claims name real items, and no item is both held
/// and absent; `status_clear` parses as a claim of its own.
#[test]
fn an_inventory_claim_names_a_real_item_once() {
    const LASHIEC: &str = "\"items_held\": [\"ECLPSTORCH\"], \"flags_set\": [\"event:0xa6\", \"event:0x9b\", \"chest:0x0c\"]";
    let unknown = mutate(
        &main_text(),
        LASHIEC,
        "\"items_held\": [\"NO-SUCH-TORCH\"], \"flags_set\": [\"event:0xa6\", \"event:0x9b\", \"chest:0x0c\"]",
    );
    let Some(report) = run(&unknown) else { return };
    let error = report
        .errors
        .iter()
        .find(|e| e.reason.contains("NO-SUCH-TORCH"))
        .expect("the unknown item is reported");
    assert_eq!(error.chapter, "air-castle-lashiec");
    let both = mutate(
        &main_text(),
        LASHIEC,
        "\"items_held\": [\"ECLPSTORCH\"], \"items_absent\": [\"ECLPSTORCH\"], \"flags_set\": [\"event:0xa6\", \"event:0x9b\", \"chest:0x0c\"]",
    );
    let report = run(&both).unwrap();
    assert!(
        report
            .errors
            .iter()
            .any(|e| e.reason.contains("both held and absent")),
        "{:?}",
        report.errors
    );
    let route = Route::parse(&main_text()).unwrap();
    assert!(
        route
            .chapters
            .iter()
            .flat_map(|c| &c.closing)
            .any(|claim| claim.status_clear),
        "the recovery chapters claim a clear status"
    );
}

#[test]
fn an_unreachable_go_to_is_rejected() {
    // (0,0) is not a walkable cell of Motavia.
    let text = mutate(&main_text(), "\"cell\": [84, 68]", "\"cell\": [0, 0]");
    let Some(report) = run(&text) else { return };
    let error = report
        .errors
        .iter()
        .find(|e| e.chapter == "north-bank")
        .expect("the bad go_to is reported in its chapter");
    assert!(error.objective.is_some());
    assert!(
        error.reason.contains("no walkable chain"),
        "{}",
        error.reason
    );
}

/// The Rika bridge opens on flag $35. Remove the chapter's claim and the
/// crossing is no longer statically walkable: the validator uses the flags
/// the route claims, not an open world.
#[test]
fn a_walk_that_needs_an_unclaimed_flag_is_rejected() {
    let text = mutate(
        &main_text(),
        "{\"do\": \"expect\", \"flags_set\": [\"event:0x34\", \"event:0x35\"]",
        "{\"do\": \"expect\", \"flags_set\": [\"event:0x34\"]",
    );
    let text = text.replace(
        "\"closing\": [\n        {\"flags_set\": [\"event:0x34\", \"event:0x35\"]",
        "\"closing\": [\n        {\"flags_set\": [\"event:0x34\"]",
    );
    let Some(report) = run(&text) else { return };
    assert!(
        report.errors.iter().any(|e| e.chapter == "north-bank"),
        "the crossing must fail without $35: {:?}",
        report.errors
    );
}

#[test]
fn bad_object_chest_flag_and_slot_ids_are_rejected() {
    let base = main_text();
    for (from, to, needle) in [
        (
            "{\"do\": \"open_chest\", \"chest\": 0, \"note\": \"native leg walks to (40,33)",
            "{\"do\": \"open_chest\", \"chest\": 90, \"note\": \"native leg walks to (40,33)",
            "chest",
        ),
        (
            "\"slot\": 0, \"note\": \"native saved-map-0AA\"",
            "\"slot\": 9, \"note\": \"native saved-map-0AA\"",
            "slot 9",
        ),
        (
            "{\"do\": \"expect\", \"flags_set\": [\"event:0x35\"], \"map\": 0, \"cell\": [84, 64]",
            "{\"do\": \"expect\", \"flags_set\": [\"event:0x9999\"], \"map\": 0, \"cell\": [84, 64]",
            "flag",
        ),
    ] {
        let text = mutate(&base, from, to);
        let Some(report) = run(&text) else { return };
        assert!(
            report.errors.iter().any(|e| e.reason.contains(needle)),
            "{needle}: {:?}",
            report.errors
        );
    }
}

#[test]
fn the_route_visits_mile_before_zema_and_again_for_the_inn() {
    // RunEvent_MileSandWorm is transcribed (#54): Mile is on the route again,
    // once in `holt` and once in `rune-dorin` for the inn.
    let route = Route::parse(&main_text()).expect("main.json parses");
    let visits = |chapter: &str| {
        route
            .chapters
            .iter()
            .find(|c| c.id == chapter)
            .expect("chapter exists")
            .objectives
            .iter()
            .filter(|s| {
                matches!(
                    s.objective,
                    psiv_campaign::route::Objective::GoToMap { map: 29, .. }
                )
            })
            .count()
    };
    assert!(visits("holt") >= 1, "holt visits Mile");
    assert!(visits("rune-dorin") >= 1, "rune-dorin visits Mile");
}

#[test]
fn a_patrol_refuge_that_ends_on_another_map_is_rejected() {
    let Some(report) = run(&mutate(
        &main_text(),
        "{\"do\": \"go_to_map\", \"map\": 65, \"via_warp\": 0},\n          {\"do\": \"go_to_map\", \"map\": 0, \"via_warp\": 3}\n        ], \"note\"",
        "{\"do\": \"go_to_map\", \"map\": 65, \"via_warp\": 0},\n          {\"do\": \"go_to_map\", \"map\": 70, \"via_warp\": 8}\n        ], \"note\"",
    )) else {
        return;
    };
    assert!(!report.is_ok(), "a refuge must return to the patrol's map");
}

/// The Ladea Tower's corridors are closed to the Land Rover, and the tower's
/// own map load is what parks it: `GameMode_LoadFieldMap` clears
/// `Vehicle_Index` unless `Map_Load_Flags` bit 0 or 2 is set
/// (`ps4.asm:107507-107517`). The route asserts the parked selector before it
/// walks the corridors; drop that assertion and the walk is statically
/// impossible for a mounted party.
const TOWER_PARKED: &str = "        {\"do\": \"expect\", \"map\": 140, \"vehicle\": 0, \"note\": \"the tower's map load parks the Land Rover (GameMode_LoadFieldMap, ps4.asm:107517): no dismount press is needed, and the tower's one-cell corridors are on foot\"},\n";

#[test]
fn the_tower_walk_needs_the_vehicle_parked() {
    let text = mutate(&main_text(), TOWER_PARKED, "");
    let Some(report) = run(&text) else { return };
    assert!(
        report
            .errors
            .iter()
            .any(|e| e.chapter == "ladea-tower-rune"),
        "a mounted party cannot walk the tower: {:?}",
        report.errors
    );
}

#[test]
fn dismounting_on_foot_and_a_bad_vehicle_are_rejected() {
    // A dismount press after the tower's load has already parked the machine.
    let on_foot = mutate(
        &main_text(),
        TOWER_PARKED,
        &format!("{TOWER_PARKED}        {{\"do\": \"dismount\"}},\n"),
    );
    let Some(report) = run(&on_foot) else { return };
    assert!(
        report
            .errors
            .iter()
            .any(|e| e.reason.contains("the party on foot")),
        "{:?}",
        report.errors
    );
    let bad = mutate(
        &main_text(),
        "\"vehicle\": 1, \"flags_set\": [\"event:0x44\"], \"note\"",
        "\"vehicle\": 9, \"flags_set\": [\"event:0x44\"], \"note\"",
    );
    let report = run(&bad).unwrap();
    assert!(
        report.errors.iter().any(|e| e.reason.contains("vehicle 9")),
        "{:?}",
        report.errors
    );
}

#[test]
fn a_boarding_objective_must_name_a_world() {
    // A destination that is not a World_Index is rejected with its location.
    let bad = mutate(
        &main_text(),
        "{\"do\": \"board\", \"step\": \"up\", \"to\": 3,",
        "{\"do\": \"board\", \"step\": \"up\", \"to\": 9,",
    );
    let Some(report) = run(&bad) else { return };
    let error = report
        .errors
        .iter()
        .find(|e| e.reason.contains("not a World_Index"))
        .expect("the bad world is reported");
    assert_eq!(error.chapter, "mota-spaceport");
    // A name nothing carries is rejected too, whether or not the local pack has
    // the destination screen to resolve names against.
    let unknown = mutate(
        &main_text(),
        "{\"do\": \"board\", \"step\": \"up\", \"to\": 3,",
        "{\"do\": \"board\", \"step\": \"up\", \"to\": \"Atlantis\",",
    );
    let report = run(&unknown).unwrap();
    assert!(
        report.errors.iter().any(|e| e.reason.contains("Atlantis")),
        "{:?}",
        report.errors
    );
}

#[test]
fn the_zelan_chapters_reject_a_bad_boarding_and_a_missing_object() {
    // The sabotage's boarding names Kuran; any other number is rejected with the
    // chapter that holds it.
    let bad_world = mutate(
        &main_text(),
        "{\"do\": \"board\", \"step\": \"down\", \"to\": 4,",
        "{\"do\": \"board\", \"step\": \"down\", \"to\": 9,",
    );
    let Some(report) = run(&bad_world) else {
        return;
    };
    let error = report
        .errors
        .iter()
        .find(|e| e.reason.contains("not a World_Index"))
        .expect("the bad world is reported");
    assert_eq!(error.chapter, "zelan-sabotage");
    // Zelan F1 has two objects (Wren and the elevator): a seventh does not exist.
    let bad_npc = mutate(
        &main_text(),
        "{\"do\": \"talk\", \"npc\": 0, \"note\": \"Wren,",
        "{\"do\": \"talk\", \"npc\": 7, \"note\": \"Wren,",
    );
    let report = run(&bad_npc).unwrap();
    let error = report
        .errors
        .iter()
        .find(|e| e.reason.contains("object 7 does not exist"))
        .expect("the missing object is reported");
    assert_eq!(error.chapter, "zelan-wren-canceller");
}

/// `step_onto` names a cell a trigger starts a scene on: a warp footprint a step
/// fires, or any open cell a walk reaches (the carnivorous trees' corridor). A
/// wall nothing reaches is rejected, and a map the party is not on is rejected
/// with its chapter.
#[test]
fn step_onto_names_a_reachable_cell_on_the_map_the_party_is_on() {
    let plain = mutate(
        &main_text(),
        "{\"do\": \"step_onto\", \"map\": 351, \"cell\": [26, 83],",
        "{\"do\": \"step_onto\", \"map\": 351, \"cell\": [26, 70],",
    );
    let Some(report) = run(&plain) else { return };
    assert!(
        !report.errors.iter().any(|e| e.chapter == "dezolis-landale"),
        "open ground the party can walk to is a trigger cell too: {:?}",
        report.errors
    );
    let wall = mutate(
        &main_text(),
        "{\"do\": \"step_onto\", \"map\": 351, \"cell\": [26, 83],",
        "{\"do\": \"step_onto\", \"map\": 351, \"cell\": [0, 0],",
    );
    let report = run(&wall).unwrap();
    let error = report
        .errors
        .iter()
        .find(|e| e.chapter == "dezolis-landale" && e.reason.contains("ends in a step onto"))
        .unwrap_or_else(|| panic!("the unreachable cell is reported: {:?}", report.errors));
    assert!(error.reason.contains("(0,0)"), "{}", error.reason);
    // Dezolis `$001` is a map of the pack, but the party is in the Hangar.
    let elsewhere = mutate(
        &main_text(),
        "{\"do\": \"step_onto\", \"map\": 351, \"cell\": [26, 83],",
        "{\"do\": \"step_onto\", \"map\": 1, \"cell\": [26, 83],",
    );
    let report = run(&elsewhere).unwrap();
    assert!(
        report
            .errors
            .iter()
            .any(|e| e.chapter == "dezolis-landale" && e.reason.contains("has the party on map")),
        "{:?}",
        report.errors
    );
}

/// Kuran's maze joins its regions only through the elevator doors the route
/// opens: drop one `opens` and the chapter that needs it is rejected, naming
/// the warp; a flight to a world that is not one is rejected in its chapter.
#[test]
fn the_kuran_chapters_reject_a_missing_door_and_a_bad_world() {
    let shut = mutate(&main_text(), "\"opens\": [[30, 33], [31, 33]], ", "");
    let Some(report) = run(&shut) else { return };
    let error = report
        .errors
        .iter()
        .find(|e| e.chapter == "kuran-elevators")
        .expect("the shut door is rejected in its chapter");
    assert!(error.reason.contains("via_warp 0"), "{}", error.reason);
    let bad_world = mutate(
        &main_text(),
        "{\"do\": \"board\", \"step\": \"up\", \"to\": 4,",
        "{\"do\": \"board\", \"step\": \"up\", \"to\": 9,",
    );
    let report = run(&bad_world).unwrap();
    let error = report
        .errors
        .iter()
        .find(|e| e.reason.contains("not a World_Index"))
        .expect("the bad world is reported");
    assert_eq!(error.chapter, "kuran-arrival");
}

/// The Esper Mansion's door guards stand on the door row until the
/// conversation sends them away: drop the `talk`'s `opens` and the chapter that
/// walks through is rejected naming the hall; the inner guards likewise, and
/// on the second visit the `wait` that lets them step aside.
#[test]
fn the_esper_chapter_rejects_a_door_the_talk_does_not_open() {
    let shut = mutate(
        &main_text(),
        "\"opens\": [[32, 36], [33, 36]], \"note\": \"object 0",
        "\"note\": \"object 0",
    );
    let Some(report) = run(&shut) else { return };
    let error = report
        .errors
        .iter()
        .find(|e| e.chapter == "esper-mansion")
        .unwrap_or_else(|| panic!("the shut door is rejected: {:?}", report.errors));
    assert!(error.reason.contains("0x167"), "{}", error.reason);
    let inner = mutate(
        &main_text(),
        "\"npc\": 3, \"opens\": [[47, 20], [48, 20]], ",
        "\"npc\": 3, ",
    );
    let report = run(&inner).unwrap();
    assert!(
        report.errors.iter().any(|e| e.chapter == "esper-mansion"),
        "{:?}",
        report.errors
    );
}

/// `wait` is 1 to 600 frames (the Esper guards' wait), and a `board` with no
/// step is the menu a scene opens (the Air Castle's), so it validates like the
/// stepped one.
#[test]
fn wait_is_bounded_and_a_scene_menu_board_validates() {
    let long = mutate(
        &main_text(),
        "{\"do\": \"wait\", \"frames\": 90, \"note\": \"FieldObj_EsperGuard walks",
        "{\"do\": \"wait\", \"frames\": 601, \"note\": \"FieldObj_EsperGuard walks",
    );
    let Some(report) = run(&long) else { return };
    assert!(
        report
            .errors
            .iter()
            .any(|e| e.chapter == "esper-mansion" && e.reason.contains("601")),
        "{:?}",
        report.errors
    );
    let zero = mutate(
        &main_text(),
        "{\"do\": \"wait\", \"frames\": 90, \"note\": \"FieldObj_EsperGuard walks",
        "{\"do\": \"wait\", \"frames\": 0, \"note\": \"FieldObj_EsperGuard walks",
    );
    let report = run(&zero).unwrap();
    assert!(
        report.errors.iter().any(|e| e.chapter == "esper-mansion"),
        "{:?}",
        report.errors
    );
    let shipped = run(&main_text()).unwrap();
    assert!(shipped.errors.is_empty(), "{:?}", shipped.errors);
}

/// `arrival_scene` leaves the position unknown: the scene the load starts
/// moves the party, so a walk after it needs an `expect` that pins the map.
/// The Gumbious B2 arrival marked so, with its `expect` keeping only the
/// parked vehicle (no map, no cell), is rejected at the next walk; unmarked it
/// validates (the negative control).
#[test]
fn an_arrival_scene_needs_an_expect_before_the_next_walk() {
    let pin = "{\"do\": \"expect\", \"map\": 356, \"cell\": [30, 35], \"vehicle\": 0, \"note\": \"the map load parked the Ice Digger\"},";
    let unpinned = mutate(&main_text(), pin, "{\"do\": \"expect\", \"vehicle\": 0},");
    let Some(report) = run(&unpinned) else { return };
    assert!(
        !report.errors.iter().any(|e| e.chapter == "gumbious-bishop"),
        "a plain arrival keeps the position: {:?}",
        report.errors
    );
    let marked = mutate(
        &unpinned,
        "{\"do\": \"go_to_map\", \"map\": 356, ",
        "{\"do\": \"go_to_map\", \"map\": 356, \"arrival_scene\": true, ",
    );
    let report = run(&marked).unwrap();
    let error = report
        .errors
        .iter()
        .find(|e| e.chapter == "gumbious-bishop")
        .unwrap_or_else(|| panic!("the walk after the scene is rejected: {:?}", report.errors));
    assert_eq!(error.objective, Some(4), "{error}");
    assert!(
        error.reason.contains("needs a known map"),
        "{}",
        error.reason
    );
}

/// The flight's landing is the runtime's: `board` to the Air Castle lands on
/// (63,54) (`psiv_runtime::start_cell` of the landing row's start words, the
/// cell jut-outfit's expect names after its flight), so a `step_onto` of
/// that very cell is the cell the party stands on, and rejected.
#[test]
fn the_flight_lands_where_the_runtime_lands() {
    let board = "{\"do\": \"board\", \"step\": \"up\", \"to\": 5, \"note\": \"row 19 fires Cutscene_InsideSpaceship; the Air Castle is World_Index 5 ($DC mask with $99 set)\"},";
    let text = mutate(
        &main_text(),
        board,
        &format!("{board}\n        {{\"do\": \"step_onto\", \"map\": 369, \"cell\": [63, 54]}},"),
    );
    let Some(report) = run(&text) else { return };
    assert!(
        report.errors.iter().any(|e| e.chapter == "jut-outfit"
            && e.reason.contains("ends in a step onto (63,54)")
            && e.reason.contains("where the party stands")),
        "{:?}",
        report.errors
    );
}

/// A scene's map load keeps the vehicle only when the scene set
/// `Map_Load_Flags` bit 3, which a route cannot see, so after an
/// `arrival_scene` (the reunion's load of the Dezo Spaceport, ridden in on the
/// Ice Digger) the next walk needs an `expect` that names `vehicle`; it used to
/// plan with the vehicle the route had last claimed.
#[test]
fn after_an_arrival_scene_the_next_walk_needs_the_vehicle_claimed() {
    let pin = "{\"do\": \"expect\", \"map\": 191, \"cell\": [30, 28], \"vehicle\": 0, ";
    let Some(report) = run(&main_text()) else {
        return;
    };
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let unpinned = mutate(
        &main_text(),
        pin,
        "{\"do\": \"expect\", \"map\": 191, \"cell\": [30, 28], ",
    );
    let report = run(&unpinned).unwrap();
    let error = report
        .errors
        .iter()
        .find(|e| e.chapter == "anger-tower-top")
        .unwrap_or_else(|| {
            panic!(
                "the walk after the reunion is rejected: {:?}",
                report.errors
            )
        });
    assert_eq!(error.objective, Some(1), "{error}");
    assert!(
        error.reason.contains("expect that names vehicle"),
        "{}",
        error.reason
    );
}
