//! The event census guard (`psiv_check::event_census`): every event the
//! cartridge can fire has a scene or a listed reason.
//!
//! The campaign runner kept halting on events the port never transcribed:
//! `$71` sandworm, the Garuberk doors, the penguin feed (#56), the Canceller
//! reminder, four `Event_GetAndRunDialogue2` callers (#71), then H28's
//! `$43 Event_OutsideRajaTemple`, which fires on every arrival outside Raja
//! Temple. Each was found by a halt. These tests find them without one.
//!
//! The tests that read no local input run everywhere: the generated issue and
//! ceiling block and counts, the allowlist, the labels reader, and the
//! verdicts on a census built by hand. The rest read the local ROM (and, for
//! the generated tables, the disassembly) and skip, saying so, without it;
//! the full local gate has both. The negative controls show each leg fails on
//! its own defect, the first being the brief's: unregister a scene and the
//! guard fails, naming it.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::OnceLock;

use psiv_check::citations::DISASM;
use psiv_check::event_census::allowlist::{
    ALLOWLIST_CEILING, ISSUE_DEZOLIS, ISSUE_DIALOGUE2, ISSUE_TRIGGERS, ISSUES, allowlist,
    is_tracked,
};
use psiv_check::event_census::generated::{
    CONSTS, COUNTS, DOC_ROWS, TABLE, between, compare, doc_rows, issue_counts, rust_consts,
    rust_rows,
};
use psiv_check::event_census::scan::{self, routine_for};
use psiv_check::event_census::{
    CORE_TEST, CallForm, Census, DOC, Disposition, Event, Kind, Mode, Paths, Registry, Shape,
    Source, compiled_registry, disposition, problems, read_labels, read_rom, registry, report, run,
};
use psiv_pack::Rom;
use psiv_pack::event_inputs::{self, EventInputs};

fn root() -> PathBuf {
    psiv_testkit::repo_root()
}

fn text(name: &str) -> String {
    fs::read_to_string(root().join(name)).unwrap_or_else(|error| panic!("{name}: {error}"))
}

// ---- no local input ---------------------------------------------------------

#[test]
fn the_core_test_shares_the_ceiling_and_the_issues() {
    assert_eq!(
        between(&text(CORE_TEST), CONSTS.begin, CONSTS.end),
        Some(rust_consts(ALLOWLIST_CEILING).as_str()),
        "regenerate with `psiv-check event-census --write`"
    );
}

#[test]
fn a_raised_ceiling_or_a_dropped_issue_is_a_different_block() {
    let core = text(CORE_TEST);
    let block = between(&core, CONSTS.begin, CONSTS.end).expect("the block's markers");
    assert_ne!(block, rust_consts(ALLOWLIST_CEILING + 1));
    let dropped = block.replace("[56, 71, 81, 82, 83]", "[56, 71, 81, 82]");
    assert_ne!(dropped, block);
    assert_ne!(dropped, rust_consts(ALLOWLIST_CEILING));
    assert!(
        compare(
            CONSTS,
            &core.replace(block, &dropped),
            &rust_consts(ALLOWLIST_CEILING)
        )
        .is_some()
    );
}

#[test]
fn the_document_counts_are_the_allowlists() {
    assert_eq!(
        between(&text(DOC), COUNTS.begin, COUNTS.end),
        Some(issue_counts(&allowlist()).as_str())
    );
}

#[test]
fn the_allowlist_names_a_tracked_issue_and_never_grows() {
    let list = allowlist();
    // The guard's own ceiling check, on a census that fires nothing.
    let nothing = Census {
        events: BTreeMap::new(),
        unreferenced_slots: Vec::new(),
        sites: Vec::new(),
    };
    let found = problems(&nothing, &Registry::new(), &list, ALLOWLIST_CEILING);
    assert!(
        !found.iter().any(|line| line.contains("over its ceiling")),
        "{found:?}"
    );
    for (event, (issue, reason)) in &list {
        assert!(is_tracked(*issue), "${event:04X}");
        assert!(!reason.trim().is_empty(), "${event:04X}");
    }
    // #56 and #71 keep exactly what is still untranscribed of their lists.
    for issue in [ISSUE_TRIGGERS, ISSUE_DIALOGUE2] {
        let events: Vec<u16> = list
            .iter()
            .filter(|(_, (number, _))| *number == issue)
            .map(|(&event, _)| event)
            .collect();
        assert_eq!(events, Vec::<u16>::new(), "#{issue}");
    }
    assert_eq!(ISSUES.len(), 5);
}

/// Entries are `dc.l` lines, indented or not; the line that opens a list
/// names no entry of it, as `ps4.asm` lays them out.
#[test]
fn the_labels_come_from_the_two_pointer_lists_only() {
    let disassembly = "\
EventPtrs:
\tdc.l\tEvent_NoEvent
\tdc.l Event_Second ; a comment
\tdc.l\t$1234
\tdc.lx\tNotAnEntry
FieldRoutine_Event:
\tdc.l\tAfterTheList
CutscenePtrs:\tdc.l\tEvent_NoEvent
\tdc.l\tCutscene_First
Cutscene_Next:
\tdc.l\tAfterTheCutscenes
";
    let labels = scan::labels(disassembly);
    let expected: BTreeMap<u16, String> = [
        (0x0000, "Event_NoEvent"),
        (0x0001, "Event_Second"),
        (0x8000, "Cutscene_First"),
    ]
    .into_iter()
    .map(|(index, label)| (index, label.to_owned()))
    .collect();
    assert_eq!(labels, expected);
}

/// A census built by hand: `$0010` fired by a trigger and registered,
/// `$0011` only called from inside `$8010`'s routine, `$8010` fired by a
/// trigger and registered, `$0020` fired from dialogue with no scene, and
/// the null `$0000`.
fn hand_census() -> (Census, Registry) {
    let trigger = Source::Trigger {
        slots: vec![0x31],
        maps: vec!["Dezolis"],
    };
    let event = |index: u16, null: bool, sources: Vec<Source>| {
        (
            index,
            Event {
                index,
                label: format!("Event_{index:04X}"),
                routine: 0x50000 + usize::from(index & 0xFF) * 0x10,
                null,
                sources,
            },
        )
    };
    let events = [
        event(
            0x0000,
            true,
            vec![Source::Dialogue {
                places: vec![(7, 40)],
            }],
        ),
        event(0x0010, false, vec![trigger.clone()]),
        event(
            0x0011,
            false,
            vec![Source::Chain {
                caller: 0x8010,
                site: 0x50105,
                form: CallForm::Absolute,
            }],
        ),
        event(
            0x0020,
            false,
            vec![Source::Dialogue {
                places: vec![(3, 1), (3, 2)],
            }],
        ),
        event(0x8010, false, vec![trigger]),
    ];
    let census = Census {
        events: events.into_iter().collect(),
        unreferenced_slots: Vec::new(),
        sites: Vec::new(),
    };
    (
        census,
        registry([(0x0010, "Event_0010"), (0x8010, "Event_8010")]),
    )
}

#[test]
fn a_hand_census_names_only_what_nothing_covers() {
    let (census, registry) = hand_census();
    let list = allowlist();
    let verdicts: Vec<Disposition> = census
        .events
        .keys()
        .map(|&index| disposition(&census, &registry, &list, index))
        .collect();
    assert_eq!(
        verdicts,
        [
            Disposition::Null,
            Disposition::Scene,
            Disposition::Chained(0x8010),
            Disposition::Missing,
            Disposition::Scene,
        ]
    );
    assert_eq!(
        problems(&census, &registry, &list, ALLOWLIST_CEILING),
        [
            "event $0020 Event_0020 is fired (dialogue) but has no registered scene and is not allowlisted"
        ]
    );
}

#[test]
fn a_hand_census_loses_a_chained_event_with_its_callers_scene() {
    let (census, mut registry) = hand_census();
    registry.remove(&0x8010);
    let found = problems(&census, &registry, &allowlist(), ALLOWLIST_CEILING);
    assert!(
        found
            .iter()
            .any(|line| line.starts_with("event $0011 Event_0011 is fired (chain)")),
        "{found:?}"
    );
    assert!(
        found
            .iter()
            .any(|line| line.starts_with("event $8010 Event_8010 is fired (trigger)")),
        "{found:?}"
    );
}

#[test]
fn a_hand_census_reports_every_stale_allowlist_entry() {
    let (census, registry) = hand_census();
    let list = [
        (0x0000, (ISSUE_DEZOLIS, "null")),
        (0x0010, (ISSUE_DEZOLIS, "stale")),
        (0x0020, (0, "no issue")),
        (0x0030, (ISSUE_DEZOLIS, "never fired")),
    ]
    .into_iter()
    .collect();
    assert_eq!(
        problems(&census, &registry, &list, 3),
        [
            "allowlist entry $0000 is a null routine and needs no entry",
            "allowlist entry $0010 Event_0010 is registered as Event_0010: remove it (the allowlist only shrinks)",
            "allowlist entry $0020 lacks a tracked issue or a reason",
            "allowlist entry $0030 is not an event the cartridge fires",
            "the allowlist holds 4 entries, over its ceiling of 3",
        ]
    );
    assert_eq!(
        disposition(&census, &registry, &list, 0x0020),
        Disposition::Allowlisted(0)
    );
}

fn output_tree() -> psiv_testkit::TempDir {
    let tree = psiv_testkit::scratch_dir("event-census");
    for name in [CORE_TEST, DOC] {
        let path = tree.join(name);
        fs::create_dir_all(path.parent().expect("a parent")).expect("mkdir");
        fs::write(&path, text(name)).expect("copy");
    }
    tree
}

#[test]
fn a_missing_document_marker_leaves_the_core_table_untouched() {
    let tree = output_tree();
    fs::write(tree.join(DOC), "no markers").unwrap();
    let sections = [
        (TABLE, "new rows".to_owned()),
        (DOC_ROWS, "new rows".to_owned()),
    ];
    assert!(psiv_check::event_census::generated::write(&tree, &sections).is_err());
    assert!(fs::read_to_string(tree.join(CORE_TEST)).unwrap() == text(CORE_TEST));
    assert_eq!(fs::read_to_string(tree.join(DOC)).unwrap(), "no markers");
}

#[test]
fn the_check_without_a_rom_still_checks_the_constants() {
    let tree = output_tree();
    let missing = Paths::new(&tree, None, None);
    let clean = report(&tree, &missing, true);
    assert_eq!(clean.problems, Vec::<String>::new());
    assert_eq!(
        clean.summary,
        ["event census: constants checked; coverage skipped (no Phantasy Star IV (USA).md)"]
    );
    // A tree whose core test raised the ceiling fails without any input.
    let core = tree.join(CORE_TEST);
    let raised = text(CORE_TEST).replace(
        &format!("const ALLOWLIST_CEILING: usize = {ALLOWLIST_CEILING};"),
        &format!(
            "const ALLOWLIST_CEILING: usize = {};",
            ALLOWLIST_CEILING + 1
        ),
    );
    fs::write(&core, raised).expect("raise");
    let stale = report(&tree, &missing, true);
    assert_eq!(stale.problems.len(), 1, "{:?}", stale.problems);
    assert!(stale.problems[0].starts_with(
        "rust/psiv-core/tests/event_census.rs: the issue and ceiling block is not the census's"
    ));
    // The generators refuse to run without the ROM.
    assert!(run(&tree, &missing, Mode::Write, true).is_err());
    assert!(run(&tree, &missing, Mode::Doc, true).is_err());
    // This repository requires the core test; another tree skips without it.
    fs::remove_file(&core).expect("remove");
    assert_eq!(report(&tree, &missing, true).problems.len(), 1);
    assert_eq!(report(&tree, &missing, false).problems.len(), 0);
}

// ---- the local ROM ----------------------------------------------------------

struct Retail {
    rom: Rom,
    inputs: EventInputs,
    labels: Option<BTreeMap<u16, String>>,
    census: Census,
    registry: Registry,
}

impl Retail {
    fn expected_scene(&self, event: u16, name: &str) -> String {
        let label = if self.labels.is_some() { name } else { "?" };
        format!("${event:04X} {label} ")
    }

    fn labels(&self) -> BTreeMap<u16, String> {
        self.labels.clone().unwrap_or_default()
    }

    /// The census of `rom` patched at `$7C000` (past every event body) with
    /// `bytes`, the map and dialogue inputs still the retail ROM's.
    fn patched(&self, bytes: &[u8]) -> Result<Census, String> {
        let mut rom = self.rom.bytes().to_vec();
        rom[0x7C000..0x7C000 + bytes.len()].copy_from_slice(bytes);
        scan::build(&rom, &self.inputs, &self.labels())
    }
}

/// The census of the local ROM, built once; None, saying so, without it.
fn retail(what: &str) -> Option<&'static Retail> {
    static RETAIL: OnceLock<Option<Retail>> = OnceLock::new();
    let found = RETAIL.get_or_init(|| {
        let path = root().join(psiv_check::event_census::ROM);
        let rom = read_rom(&path).unwrap_or_else(|error| panic!("{error}"))?;
        let inputs = event_inputs::extract(&rom).expect("the retail event inputs");
        let labels = read_labels(&root().join(DISASM)).expect("the disassembly");
        let census = scan::build(rom.bytes(), &inputs, &labels.clone().unwrap_or_default())
            .expect("the retail census");
        Some(Retail {
            rom,
            inputs,
            labels,
            census,
            registry: compiled_registry(),
        })
    });
    if found.is_none() {
        eprintln!("local retail ROM absent: {what} skipped");
    }
    found.as_ref()
}

/// The census with its labels, when the disassembly is there too.
fn labelled(what: &str) -> Option<&'static Retail> {
    let retail = retail(what)?;
    if retail.labels.is_none() {
        eprintln!("{DISASM} absent (labels are navigation only): {what} skipped");
        return None;
    }
    Some(retail)
}

#[test]
fn writing_requires_labels_for_every_fired_event() {
    if retail("incomplete disassembly").is_none() {
        return;
    }
    let tree = output_tree();
    let paths = Paths::new(
        &tree,
        Some(&root().join(psiv_check::event_census::ROM)),
        None,
    );
    fs::create_dir_all(paths.disasm.parent().unwrap()).unwrap();
    for contents in ["", "EventPtrs:\n dc.l OnlyOneLabel\n"] {
        fs::write(&paths.disasm, contents).unwrap();
        let result = run(&tree, &paths, Mode::Write, true);
        for name in [CORE_TEST, DOC] {
            assert!(
                fs::read_to_string(tree.join(name)).unwrap() == text(name),
                "{name} changed"
            );
        }
        assert!(result.unwrap_err().contains("missing label"));
    }
}

#[test]
fn the_check_passes_on_this_tree() {
    let Some(_) = retail("the check on this tree") else {
        return;
    };
    let found = report(&root(), &Paths::new(&root(), None, None), true);
    assert_eq!(found.problems, Vec::<String>::new());
}

#[test]
fn every_event_index_operand_is_classified() {
    let Some(retail) = retail("operand shapes") else {
        return;
    };
    // `build` fails on any unknown `$ECA8` shape; pin what it found.
    let count = |want: fn(&Shape) -> bool| {
        retail
            .census
            .sites
            .iter()
            .filter(|site| want(&site.shape))
            .count()
    };
    assert_eq!(
        count(|shape| *shape == Shape::Register),
        2,
        "Interaction_GetEvent and GetEventFromDialogue"
    );
    assert!(count(|shape| matches!(shape, Shape::Immediate(_))) >= 120);
    assert!(count(|shape| *shape == Shape::Read) >= 10);
}

#[test]
fn every_reachable_event_has_a_scene_or_a_listed_reason() {
    let Some(retail) = retail("coverage") else {
        return;
    };
    let found = problems(
        &retail.census,
        &retail.registry,
        &allowlist(),
        ALLOWLIST_CEILING,
    );
    assert_eq!(found, Vec::<String>::new());
}

#[test]
fn the_census_sees_every_source_kind() {
    let Some(retail) = retail("source kinds") else {
        return;
    };
    let kinds: Vec<Kind> = retail
        .census
        .events
        .values()
        .flat_map(Event::kinds)
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    assert_eq!(
        kinds,
        [
            Kind::Chain,
            Kind::Dialogue,
            Kind::Direct,
            Kind::Interaction,
            Kind::Other,
            Kind::Trigger
        ]
    );
}

#[test]
fn the_events_the_issues_name_are_in_the_census() {
    let Some(retail) = retail("the issues' events") else {
        return;
    };
    let events = &retail.census.events;
    for event in [0x71, 0x37, 0x38, 0x96, 0x2A, 0x62, 0x7D, 0x88, 0x8F, 0x43] {
        assert!(events.contains_key(&event), "${event:04X}");
    }
    let outside_raja = &events[&0x43];
    assert_eq!(
        outside_raja.kinds().into_iter().collect::<Vec<_>>(),
        [Kind::Trigger]
    );
    let Source::Trigger { maps, .. } = &outside_raja.sources[0] else {
        panic!("$0043 is fired by a trigger")
    };
    assert!(maps.iter().any(|map| map.contains("Dezolis")), "{maps:?}");
    for event in [0x62, 0x7D, 0x88, 0x8F] {
        assert_eq!(
            events[&event].kinds().into_iter().collect::<Vec<_>>(),
            [Kind::Dialogue],
            "${event:04X}"
        );
    }
}

#[test]
fn null_routines_are_read_from_the_image() {
    let Some(retail) = retail("null routines") else {
        return;
    };
    assert!(retail.census.events[&0].null);
    assert!(!retail.census.events[&0x43].null);
}

#[test]
fn chained_events_are_called_from_inside_a_registered_scene() {
    let Some(retail) = retail("chained events") else {
        return;
    };
    for (event, caller) in [(0x07, 0x800B), (0x11, 0x8010)] {
        assert_eq!(retail.census.events[&event].chain_callers(), [caller]);
        assert!(retail.registry.contains_key(&caller));
        assert_eq!(
            disposition(&retail.census, &retail.registry, &allowlist(), event),
            Disposition::Chained(caller)
        );
    }
}

#[test]
fn unreferenced_trigger_slots_fire_nothing() {
    let Some(retail) = retail("unreferenced slots") else {
        return;
    };
    // A slot no map lists cannot fire; `RunEvent_Null4D` is one of them.
    assert!(retail.census.unreferenced_slots.contains(&0x4D));
    assert!(retail.census.unreferenced_slots.contains(&0x01));
}

#[test]
fn the_rust_table_is_the_census() {
    let Some(retail) = labelled("the core test's table") else {
        return;
    };
    assert_eq!(
        between(&text(CORE_TEST), TABLE.begin, TABLE.end),
        Some(rust_rows(&retail.census, &retail.registry, &allowlist()).as_str()),
        "regenerate with `psiv-check event-census --write`"
    );
}

#[test]
fn the_document_is_the_census() {
    let Some(retail) = labelled("the document's table") else {
        return;
    };
    assert_eq!(
        between(&text(DOC), DOC_ROWS.begin, DOC_ROWS.end),
        Some(doc_rows(&retail.census, &retail.registry, &allowlist()).as_str()),
        "regenerate with `psiv-check event-census --write`"
    );
}

// ---- negative controls: each leg fails on its own defect ---------------------

#[test]
fn an_unregistered_scene_is_named() {
    let Some(retail) = retail("an unregistered scene") else {
        return;
    };
    let mut registry = retail.registry.clone();
    registry.remove(&0x43);
    let found = problems(&retail.census, &registry, &allowlist(), ALLOWLIST_CEILING);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].contains(&retail.expected_scene(0x43, "Event_OutsideRajaTemple")),
        "{found:?}"
    );
}

#[test]
fn every_registered_scene_is_named_when_unregistered() {
    let Some(retail) = retail("every unregistered scene") else {
        return;
    };
    // The class form of the control above: no scene's row passes without it.
    for (&event, &name) in &retail.registry {
        let mut registry = retail.registry.clone();
        registry.remove(&event);
        let found = problems(&retail.census, &registry, &allowlist(), ALLOWLIST_CEILING);
        let label = retail
            .census
            .events
            .get(&event)
            .map_or("?", Event::shown_label);
        assert!(
            found
                .iter()
                .any(|line| line.contains(&retail.expected_scene(event, name))),
            "${event:04X} ({label}): {found:?}"
        );
    }
}

#[test]
fn a_scene_compiled_under_another_event_is_named() {
    let Some(retail) = retail("a scene under another event") else {
        return;
    };
    let moved: Vec<_> = psiv_core::SCENE_METADATA
        .iter()
        .filter(|meta| meta.scene.event.0 == 0x43)
        .map(|meta| (meta.module, meta.symbol))
        .collect();
    assert_eq!(moved, [("dezolis_route", "OUTSIDE_RAJA_TEMPLE")]);
    let registry = registry(psiv_core::SCENE_METADATA.iter().map(|meta| {
        let event = meta.scene.event.0;
        (if event == 0x43 { 0x7FFF } else { event }, meta.scene.name)
    }));
    let found = problems(&retail.census, &registry, &allowlist(), ALLOWLIST_CEILING);
    assert!(
        found
            .iter()
            .any(|line| line.contains(&retail.expected_scene(0x43, "Event_OutsideRajaTemple"))),
        "{found:?}"
    );
}

#[test]
fn a_registered_scene_left_in_the_allowlist_is_reported() {
    let Some(retail) = retail("a stale allowlist entry") else {
        return;
    };
    let mut list = allowlist();
    list.insert(0x43, (ISSUE_DEZOLIS, "stale"));
    let found = problems(
        &retail.census,
        &retail.registry,
        &list,
        ALLOWLIST_CEILING + 1,
    );
    assert!(
        found
            .iter()
            .any(|line| line.contains("$0043") && line.contains("only shrinks")),
        "{found:?}"
    );
}

#[test]
fn a_longer_allowlist_is_reported() {
    let Some(retail) = retail("a longer allowlist") else {
        return;
    };
    let mut list = allowlist();
    list.insert(0x37, (ISSUE_TRIGGERS, "over the ceiling"));
    let found = problems(&retail.census, &retail.registry, &list, list.len() - 1);
    assert!(
        found.iter().any(|line| line.contains("over its ceiling")),
        "{found:?}"
    );
}

#[test]
fn an_entry_without_an_issue_is_reported() {
    let Some(retail) = retail("an entry without an issue") else {
        return;
    };
    let mut list = allowlist();
    list.insert(0x37, (0, "no issue"));
    let found = problems(&retail.census, &retail.registry, &list, list.len());
    assert!(
        found
            .iter()
            .any(|line| line.contains("$0037") && line.contains("tracked issue")),
        "{found:?}"
    );
}

#[test]
fn a_new_immediate_writer_in_the_image_is_reported() {
    let Some(retail) = retail("a new immediate writer") else {
        return;
    };
    // move.w #$AA, Event_Index.w
    let error = retail
        .patched(&[0x31, 0xFC, 0x00, 0xAA, 0xEC, 0xA8])
        .unwrap_err();
    assert_eq!(
        error,
        "$07C004: unclassified `Event_Index` immediate write 0XAA"
    );
}

#[test]
fn an_unknown_operand_shape_is_reported() {
    let Some(retail) = retail("an unknown operand shape") else {
        return;
    };
    // clr.w Event_Index.w
    let error = retail.patched(&[0x42, 0x78, 0xEC, 0xA8]).unwrap_err();
    assert!(
        error.starts_with("$07C002: an `Event_Index` operand"),
        "{error}"
    );
}

#[test]
fn a_new_direct_call_onto_an_event_is_reported() {
    let Some(retail) = retail("a new direct call") else {
        return;
    };
    let routine = routine_for(retail.rom.bytes(), 0x4C).expect("$4C's routine");
    let mut call = vec![0x4E, 0xB9]; // jsr (abs).l
    call.extend_from_slice(
        &u32::try_from(routine)
            .expect("a 24-bit address")
            .to_be_bytes(),
    );
    let error = retail.patched(&call).unwrap_err();
    assert!(
        error.starts_with("$07C000: an unclassified direct call"),
        "{error}"
    );
}

#[test]
fn a_stale_document_row_or_core_row_is_reported() {
    let Some(retail) = labelled("stale generated rows") else {
        return;
    };
    let list = allowlist();
    let doc = text(DOC);
    let broken = doc.replacen("| `$0043` |", "| `$0143` |", 1);
    assert_ne!(broken, doc);
    let rows = doc_rows(&retail.census, &retail.registry, &list);
    assert_eq!(compare(DOC_ROWS, &doc, &rows), None);
    assert!(compare(DOC_ROWS, &broken, &rows).is_some());
    let core = text(CORE_TEST);
    let broken = core.replacen(
        "(0x0043, \"Event_OutsideRajaTemple\", Disposition::Scene)",
        "(0x0043, \"Event_OutsideRajaTemple\", Disposition::Null)",
        1,
    );
    assert_ne!(broken, core);
    let rows = rust_rows(&retail.census, &retail.registry, &list);
    assert_eq!(compare(TABLE, &core, &rows), None);
    assert!(compare(TABLE, &broken, &rows).is_some());
}
