//! The certification fixtures' own tests.
//!
//! The state each fixture builds is retail's, assembled from the initializer
//! with explicit edits; these cases guard the two ways that has gone wrong
//! before: a fixture whose banks are blank replays a map-entry trigger, and a
//! fixture that does not arm the field is not the state the receipt recorded.

use std::path::Path;

use psiv_core::{CharId, Flag, GameState, RetailLocation, RetailSave, StepFrames};
use psiv_data::GameData;

use crate::pad::Pad;
use crate::{Runtime, Session};

const PACK: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../runtime-pack");

fn pack_present() -> bool {
    Path::new(PACK).join("manifest.json").is_file()
}

fn pack() -> GameData {
    GameData::load(Path::new(PACK)).expect("pack loads")
}

/// The first frames the shell spends entering a scene after a landing: does
/// the state hand the story control on its own?
fn a_scene_takes_over(session: &mut Session) -> bool {
    (0..3).any(|_| {
        session.frame(Pad::NEUTRAL);
        session.runtime().scene_active()
    })
}

/// #44: the camp fixture rotted because PiataChazAlone's map-entry trigger
/// fired on a state with `$15` clear. The fixture's post-opening state must
/// load Academy F1 quietly; the blank state beside it is the negative control
/// showing the trigger really does pre-empt.
#[test]
fn the_camp_fixture_does_not_replay_piata_chaz_alone() {
    if !pack_present() {
        eprintln!("runtime pack not present; skipping");
        return;
    }
    let data = pack();
    let blank = Runtime::from_save(
        data.clone(),
        RetailSave {
            snapshot: GameState::new().snapshot(),
            location: RetailLocation {
                world_index: 0,
                map_index_2: 0xFFFF,
                map_index: 0x13,
                char_x: 0x2F0,
                char_y: 0x140,
            },
        },
        StepFrames::default(),
    )
    .expect("the blank runtime builds");
    assert!(
        a_scene_takes_over(&mut Session::new(blank)),
        "negative control: with $15 clear the map-entry trigger must fire"
    );

    let mut fixture = crate::camp_fixture(data, StepFrames::default()).expect("the fixture builds");
    assert!(!a_scene_takes_over(&mut fixture));
    let runtime = fixture.runtime();
    assert!(runtime.game().is_set(Flag::event(21)));
    assert!(runtime.game().is_set(Flag::event(7)));
    assert_eq!(
        runtime.game().party_members(),
        vec![CharId(0)],
        "tape 22's camp frame has Chaz alone"
    );
    assert_eq!(runtime.game().money(), 500);
    assert_eq!(runtime.map_id().0, 0x13);
}

/// A session on the new-game field with battles armed, the way the shell
/// builds one before a `PSIV_DEBUG_BATTLE_WINDOW` fixture.
fn armed_session() -> Option<Session> {
    if !pack_present() {
        eprintln!("runtime pack not present; skipping");
        return None;
    }
    let files = psiv_data::BattleFiles::load(Path::new(PACK)).expect("battle files load");
    Some(
        Session::start(pack())
            .with_battles(files)
            .field()
            .expect("the pack boots"),
    )
}

fn battle_view(frame: &crate::BattleFrame) -> &crate::BattleView {
    frame.view.as_ref().expect("the fixture started a battle")
}

/// The strip and technique-window fixtures are the oracle receipts' state:
/// Alys opens first, every icon is there, her techniques read newest first
/// with the costs the receipt shows, and the technique window puts her pane
/// on the tech icon.
#[test]
fn the_window_fixtures_are_the_tape_07_state() {
    let Some(mut session) = armed_session() else {
        return;
    };
    let frame = session.debug_battle_window(0x8A, "strip,cursor=1");
    let view = battle_view(&frame);
    let Some(crate::MenuView::Commands(menu)) = view.menu.as_ref() else {
        panic!("the strip fixture opens a command window");
    };
    let strip = menu.strip.expect("a strip");
    assert_eq!(
        (strip.slot, strip.cursor, strip.present),
        (0, 1, [true; 5]),
        "Alys is slot 0 and has something under every icon"
    );
    assert_eq!(menu.actor, Some(1));
    assert!(menu.list.is_none());
    assert!(
        view.panes
            .iter()
            .all(|pane| pane.icon == 0 || pane.icon == 9)
    );

    let mut session = armed_session().unwrap();
    let frame = session.debug_battle_window(0x8A, "tech,cursor=0");
    let view = battle_view(&frame);
    let Some(crate::MenuView::Commands(menu)) = view.menu.as_ref() else {
        panic!("the technique fixture opens a command window");
    };
    let list = menu.list.as_ref().expect("a list window");
    let entries: Vec<_> = list
        .entries
        .iter()
        .map(|entry| (entry.name.as_str(), entry.value, entry.enabled))
        .collect();
    assert_eq!(
        entries,
        [
            ("SANER", Some(6), true),
            ("SHIFT", Some(7), true),
            ("FOI", Some(3), true)
        ]
    );
    assert_eq!((list.page, list.cursor), (0, 0));
    let alys = view.panes.iter().find(|pane| pane.fighter == 1).unwrap();
    assert_eq!(
        alys.icon, 2,
        "opening the technique window writes command byte 2"
    );
}

/// The sleep, paralysis and seal fixture: statuses reach the strip's panes
/// the way the retail routine reads them, and the seal alone draws nothing.
#[test]
fn status_fixtures_reach_the_panes() {
    let Some(mut session) = armed_session() else {
        return;
    };
    let frame = session.debug_battle_window(0x8A, "top,status=2/8,status=1/2,status=3/16");
    let view = battle_view(&frame);
    let panes: Vec<_> = view
        .panes
        .iter()
        .map(|pane| (pane.fighter, pane.icon, pane.ink_line))
        .collect();
    // Fighter 1 Alys paralyzed, 2 Chaz asleep, 3 Hahn sealed, 4 and 5 empty.
    assert_eq!(
        panes,
        [(1, 6, 1), (2, 7, 1), (3, 0, 3), (4, 9, 3), (5, 9, 3)]
    );
}

/// #64: the Fusion's pieces play the frames tape 33 shows (`battle/fusion.rs`):
/// the slugs' bodies give way to the two pieces, which slide together and
/// grow, and the MetaSlug is seated 80 frames after the pieces appear, under
/// the same FUSION window, which holds 16 frames more with no line of its own.
#[test]
fn a_fusion_plays_the_slide_and_seats_the_metaslug_at_retail_frames() {
    let Some(mut session) = armed_session() else {
        return;
    };
    session.debug_battle_window(0xD2, "top,round=defend");
    let mut seen: Vec<(u32, crate::BattleView)> = Vec::new();
    for tick in 0..4_000 {
        let frame = session.frame(Pad::NEUTRAL);
        let Some(view) = frame.battle.as_ref().and_then(|b| b.view.as_ref()) else {
            continue;
        };
        if view.ready {
            break;
        }
        seen.push((tick, view.clone()));
    }
    let first = seen
        .iter()
        .position(|(_, view)| !view.fusion.is_empty())
        .expect("the Fusion draws its pieces");
    let (start_tick, start) = &seen[first];
    eprintln!("fusion pieces from tick {start_tick}");
    let fusion = crate::Fusion::new(112, 208);
    assert_eq!(start.fusion, fusion.pieces(0));
    assert!(
        start.enemies.iter().all(|e| !e.visible),
        "the pieces replace both slugs"
    );
    for t in 0..80 {
        let (_, view) = &seen[first + t as usize];
        assert_eq!(view.fusion, fusion.pieces(t), "t={t}");
        assert_eq!(view.message, start.message, "t={t}");
    }
    let (_, seated) = &seen[first + 80];
    assert!(seated.fusion.is_empty());
    assert!(seated.enemies.iter().any(|e| e.visible && e.enemy_id == 36));
    assert_eq!(
        seated.message, start.message,
        "no line of its own for the MetaSlug"
    );
    for t in 80..96 {
        assert_eq!(seen[first + t].1.message, start.message, "t={t}");
    }
}

/// The Zol slugs' Fusion through the whole shell path: a defended round runs
/// the slugs' turn, the view's slot 1 becomes the MetaSlug at position `$14`,
/// and the options come back over it with every pane back to no command.
#[test]
fn a_fusion_round_leaves_a_metaslug_in_slot_one() {
    let Some(mut session) = armed_session() else {
        return;
    };
    let frame = session.debug_battle_window(0xD2, "top,round=defend");
    assert!(battle_view(&frame).enemies.iter().all(|e| e.enemy_id == 34));
    let mut idle = None;
    for tick in 0..4_000 {
        let frame = session.frame(Pad::NEUTRAL);
        let Some(view) = frame
            .battle
            .as_ref()
            .and_then(|battle| battle.view.as_ref())
        else {
            continue;
        };
        if view.ready {
            idle = Some((tick, view.clone()));
            break;
        }
    }
    let (tick, view) = idle.expect("the options come back");
    eprintln!("fusion round: options back after {tick} frames");
    let slot_one = view.enemies.iter().find(|e| e.fighter == 6).unwrap();
    assert_eq!(
        (slot_one.enemy_id, slot_one.position, slot_one.visible),
        (36, Some(0x14), true)
    );
    assert!(view.enemies.iter().filter(|e| e.visible).count() == 1);
    assert_eq!(slot_one.name, "META SLUG");
    assert!(
        view.panes
            .iter()
            .all(|pane| pane.icon == 0 || pane.icon == 9)
    );
}

/// #52: an enemy attack animation cue rides the first frame of its beat, once.
/// The runtime starts its object at age zero and first advances it on the
/// next frame (`ps4.asm:947-966`), so the cue frame is the start the layer's
/// sixteen frames are counted from. This pins the timeline: the cue is in
/// the view of the beat's first frame (`remaining == total`) and nowhere else,
/// and the beat that follows the defenders' three comes after the cartridge's
/// defend beats, not before them.
#[test]
fn an_attack_animation_cue_rides_the_first_frame_of_its_beat() {
    let Some(mut session) = armed_session() else {
        return;
    };
    let frame = session.debug_battle_window(0x8A, "top,timeline=attack");
    let mut view = battle_view(&frame).clone();
    let mut cues = Vec::new();
    let mut ages = Vec::new();
    for tick in 0..400 {
        if !view.animations.is_empty() {
            let beat = view.current.expect("a beat is playing");
            assert_eq!(
                beat.remaining, beat.total,
                "the cue is on the beat's first frame"
            );
            assert!(matches!(beat.beat, crate::BattleBeat::Attack(_)));
            cues.push(tick);
        }
        for attack in &view.attacks {
            assert_eq!(attack.event.actor.get(), 6);
            ages.push((tick, attack.id, attack.elapsed));
        }
        let frame = session.frame(Pad::NEUTRAL);
        view = frame
            .battle
            .and_then(|battle| battle.view)
            .expect("the battle runs");
        if view.ready {
            break;
        }
    }
    // Three defend beats of 36 frames, then the attack.
    assert_eq!(cues, [108]);
    assert_eq!(
        ages,
        (0..16)
            .map(|age| (108 + age, 0, age as u16))
            .collect::<Vec<_>>(),
        "the attack lives for exactly sixteen runtime frames, starting at age zero"
    );
}

/// Only the bodies that have acted are on the plane while a round plays, and
/// every body is back when the options reopen.
#[test]
fn party_bodies_return_as_their_owners_act() {
    let Some(mut session) = armed_session() else {
        return;
    };
    let frame = session.debug_battle_window(0x8A, "top,timeline=attack");
    let mut view = battle_view(&frame).clone();
    assert_eq!(view.shown, Some(vec![1]), "Alys defended first");
    for _ in 0..400 {
        let frame = session.frame(Pad::NEUTRAL);
        view = frame
            .battle
            .and_then(|battle| battle.view)
            .expect("the battle runs");
        if view.ready {
            break;
        }
    }
    assert!(view.ready);
    assert_eq!(view.shown, None, "the options draw all three bodies");
}

/// #644: the `$7D` fixture stands Chaz where tape 45's `$F406`/`$F408` patch
/// puts the leader object, (288, 704). The location is a standing row, so the
/// object's Y loads one cell high unless the fixture adds the row back; the
/// window-only certify pair cannot see that, so the position is pinned here,
/// with the camera latched on the same driver.
#[test]
fn the_fract_ooze_fixture_stands_chaz_at_tape_45s_object_position() {
    if !pack_present() {
        eprintln!("runtime pack not present; skipping");
        return;
    }
    let session = crate::scene_fixture(pack(), 0x7D, StepFrames::default())
        .expect("0x7D has a fixture")
        .expect("the fixture builds");
    let runtime = session.runtime();
    assert_eq!(runtime.map_id().0, 0x73);
    let cell = runtime.state().cell();
    assert_eq!((cell.x, cell.y), (18, 45), "the standing cell");
    let object = psiv_core::PixelPos::from_cell(cell);
    assert_eq!((object.x, object.y), (288, 704), "tape 45's leader object");
    assert_eq!(
        runtime.camera().driver_position(),
        (288 << 16, 704 << 16),
        "the camera starts from the same object"
    );
}

/// #593: the `$47` fixture stands Chaz where tape 46's `$F406`/`$F408` patch
/// puts the leader object, ($BA0, $F0) on Dezolis, below the Eclipse Torch
/// trigger's `y<=$E0`, with the trigger's `$9B` and the arrival's `$80` set.
#[test]
fn the_eclipse_torch_fixture_stands_chaz_at_tape_46s_object_position() {
    if !pack_present() {
        eprintln!("runtime pack not present; skipping");
        return;
    }
    let session = crate::scene_fixture(pack(), 0x47, StepFrames::default())
        .expect("0x47 has a fixture")
        .expect("the fixture builds");
    let runtime = session.runtime();
    assert_eq!(runtime.map_id().0, 0x001);
    let object = psiv_core::PixelPos::from_cell(runtime.state().cell());
    assert_eq!(
        (object.x, object.y),
        (0xBA0, 0xF0),
        "tape 46's leader object"
    );
    assert_eq!(
        runtime.camera().driver_position(),
        (0xBA0 << 16, 0xF0 << 16),
        "the camera starts from the same object"
    );
    for flag in [0x80, 0x9B] {
        assert!(runtime.game().is_set(psiv_core::Flag::event(flag)));
    }
    assert!(!runtime.game().is_set(psiv_core::Flag::event(0x9C)));
}

fn synthetic_dialogue_set() -> std::sync::Arc<psiv_data::DialogueSet> {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use psiv_data::{
        CellRegion, DialogueSet, DialogueTree, FontFile, Glyph, GlyphMetrics, OpenAnimation,
        PACK_FORMAT_VERSION, PixelRect, PortraitFile, PortraitGeometry, Role, RoleTile,
        ScrollArrow, TextWindow, TreeFile, TreeWindow, WindowFile, WindowGeometry, WindowPalette,
        WindowRecord,
    };

    let mut roles = BTreeMap::new();
    for (idx, role) in Role::ALL.iter().enumerate() {
        roles.insert(
            role.as_str().to_owned(),
            RoleTile {
                tile: idx as u32,
                x: (idx as i32) * 8,
                y: 0,
                width: 8,
                height: 8,
                flip_h: false,
                flip_v: false,
                priority: true,
            },
        );
    }
    Arc::new(DialogueSet {
        trees: TreeFile {
            format_version: PACK_FORMAT_VERSION,
            tree_count: 1,
            entry_count: 0,
            trees: vec![DialogueTree {
                tree: 1,
                label: "DialogueTree1".to_owned(),
                rom_offset: None,
                is_talk_tree: false,
                portrait_operand_bytes: 1,
                entry_count: 0,
                entries: Vec::new(),
            }],
            window: TreeWindow {
                chars_per_line: 32,
                lines_per_window: 2,
                glyph_width: 8,
                glyph_height: 16,
                rect: PixelRect {
                    x: 32,
                    y: 160,
                    width: 256,
                    height: 32,
                },
                scroll_arrow: ScrollArrow {
                    screen_x: 280,
                    screen_y: 184,
                    png: "dialogue/arrow.png".to_owned(),
                    width: 16,
                    height: 8,
                },
            },
            system_messages: None,
            world_interaction: None,
            talk_options: None,
        },
        font: FontFile {
            format_version: PACK_FORMAT_VERSION,
            png: "dialogue/font.png".to_owned(),
            by_char: BTreeMap::from([(' ', 0)]),
            glyphs: vec![Glyph {
                byte: 0,
                char: Some(' '),
                x: 0,
                y: 0,
                width: 8,
                height: 16,
                blank: true,
            }],
            glyph: GlyphMetrics {
                count: 1,
                width: 8,
                height: 16,
            },
            unmapped_glyphs: Vec::new(),
        },
        window: WindowFile {
            format_version: PACK_FORMAT_VERSION,
            png: "dialogue/window.png".to_owned(),
            geometry: WindowGeometry {
                border_cells: 1,
                cell_pixels: 8,
                shadow: false,
                open_animation: OpenAnimation {
                    axis: "horizontal".to_owned(),
                    from: "center".to_owned(),
                    step_cells: 2,
                    frames_per_step: 1,
                },
            },
            roles,
            text_window: TextWindow {
                window: 0,
                rect: PixelRect {
                    x: 24,
                    y: 152,
                    width: 272,
                    height: 48,
                },
                chars_per_line: 32,
                lines_per_window: 2,
                glyph_width: 8,
                glyph_height: 16,
                interior: CellRegion {
                    x_cell: 4,
                    y_cell: 20,
                    width_cells: 32,
                    height_cells: 4,
                },
            },
            portrait_window: psiv_data::PortraitWindow {
                window: 1,
                rect: PixelRect {
                    x: 40,
                    y: 104,
                    width: 48,
                    height: 48,
                },
            },
            windows: vec![WindowRecord {
                index: 0,
                name: "dialogue".to_owned(),
                rect: PixelRect {
                    x: 24,
                    y: 152,
                    width: 272,
                    height: 48,
                },
                width_cells: 34,
                height_cells: 6,
            }],
            menu_windows: Vec::new(),
            palette: WindowPalette {
                colors: vec![[0, 0, 0]; 16],
                fill_index: 14,
            },
        },
        portraits: PortraitFile {
            format_version: PACK_FORMAT_VERSION,
            count: 0,
            portraits: Vec::new(),
            geometry: PortraitGeometry {
                width: 48,
                height: 48,
                screen_x: 40,
                screen_y: 104,
                talk_slot_stride_tiles: 8,
            },
        },
    })
}

fn synthetic_runtime() -> Runtime {
    use psiv_core::{Cell, Direction};
    use psiv_data::{Manifest, MapRecord, PACK_FORMAT_VERSION};

    const DIGEST: &str = "0000000000000000000000000000000000000000000000000000000000000000";
    let map_json = format!(
        r#"{{
            "format_version": {PACK_FORMAT_VERSION},
            "id": 16, "id_hex": "0x010", "symbol": "Synthetic",
            "record_offset": "0x11C700", "png": "maps/010_Synthetic.png",
            "dimensions": {{
                "width_cells": 4, "height_cells": 4,
                "width_chunks": 2, "height_chunks": 2,
                "width_pixels": 64, "height_pixels": 64, "cell_pixels": 16
            }},
            "collision": {{
                "plane": "bg", "plane_byte": 1,
                "width_cells": 4, "height_cells": 4,
                "rows": [[0,0,0,0],[0,0,0,0],[0,0,0,0],[0,0,0,0]]
            }},
            "music": {{"id": 132, "symbol": "MotabiaTown", "changes_music": true}},
            "flags": {{"poison": 0, "random_battles": 0, "town_teleport": 1, "dungeon_teleport_index": 0}},
            "dialogue_tree": 1, "warps": [], "npcs": [], "treasure_chests": []
        }}"#
    );
    let manifest_json = format!(
        r#"{{
            "format_version": {PACK_FORMAT_VERSION},
            "generator": "psiv_tools.pack",
            "rom": {{"sha256": "{DIGEST}", "size_bytes": 3145728}},
            "collision": {{"cell_pixels": 16, "blocking_types": [8, 9, 10, 11, 12]}},
            "warps": {{
                "count": 0, "rect_units": "collision cells",
                "standing_cell_y_offset": 1, "without_map_change_cell": []
            }},
            "guild": {{"path": "guild/guild.json", "sha256": "x"}},
            "fifth": {{"path": "fifth/fifth.json", "sha256": "x"}},
            "map_count": 1,
            "maps": [{{
                "id": 16, "id_hex": "0x010", "symbol": "Synthetic",
                "json": "maps/010_Synthetic.json", "png": "maps/010_Synthetic.png",
                "json_sha256": "{DIGEST}", "png_sha256": "{DIGEST}",
                "width_cells": 4, "height_cells": 4,
                "width_pixels": 64, "height_pixels": 64
            }}],
            "skipped": [],
            "unpacked_warp_targets": [],
            "unloaded_patterns": [],
            "layout_blob_size_mismatches": []
        }}"#
    );
    let manifest: Manifest = serde_json::from_str(&manifest_json).expect("manifest parses");
    let map: MapRecord = serde_json::from_str(&map_json).expect("map parses");
    let mut data = GameData::from_parts(manifest, vec![map]).expect("synthetic pack validates");
    data.set_dialogue(synthetic_dialogue_set());
    Runtime::new(
        data,
        0x010,
        Cell::new(1, 1),
        Direction::Down,
        StepFrames::default(),
    )
    .expect("synthetic runtime builds")
}

#[test]
fn battle_close_blocks_held_speak_until_released_without_pack() {
    use crate::pad::Button;
    use psiv_core::Input;
    use psiv_core::battle::{BattleEvent, Outcome};

    let mut session = Session::new(synthetic_runtime());
    let mode = super::battle::BattleMode::begin(
        &session.runtime,
        crate::BattleTimeline {
            events: vec![BattleEvent::Ended {
                outcome: Outcome::Victory,
            }],
            sounds: Vec::new(),
            animations: Vec::new(),
        },
        super::BattleStart::Encounter(0),
    );
    session.mode = super::Mode::Battle(Box::new(mode));

    // Confirm the victory beat with Speak and keep Speak held across battle close.
    let _ = session.frame(Pad::NEUTRAL);
    let closing = session.frame(Pad::new(Button::Speak));
    assert!(
        closing
            .battle
            .as_ref()
            .and_then(|b| b.view.as_ref())
            .is_some_and(|v| v.close_ready),
        "confirming the terminal beat closes the battle"
    );
    assert!(!session.battle_active());

    // First field frame with Speak still held: must be swallowed to Neutral.
    let first_field = session.frame(Pad::new(Button::Speak));
    assert_eq!(
        first_field.field_input,
        Some(Input::Neutral),
        "held Speak across battle close must not leak Input::Action onto field frame 1"
    );

    // Releasing Speak unblocks the latch; a fresh Speak press reaches the field.
    let _ = session.frame(Pad::NEUTRAL);
    let fresh = session.frame(Pad::new(Button::Speak));
    assert_eq!(fresh.field_input, Some(Input::Action));
}

#[test]
fn round_commit_skips_same_frame_advance_without_pack() {
    use crate::pad::Button;

    let mut runtime = synthetic_runtime();
    let mut mode = super::battle::BattleMode::begin(
        &runtime,
        crate::BattleTimeline {
            events: Vec::new(),
            sounds: Vec::new(),
            animations: Vec::new(),
        },
        super::BattleStart::Encounter(0),
    );
    // Settle the Top options grow animation, select RUN (row 2), and confirm.
    for _ in 0..10 {
        mode.frame(&mut runtime, Pad::NEUTRAL);
    }
    mode.frame(&mut runtime, Pad::new(Button::Down));
    mode.frame(&mut runtime, Pad::NEUTRAL);
    mode.frame(&mut runtime, Pad::new(Button::Down));
    mode.frame(&mut runtime, Pad::NEUTRAL);
    mode.frame(&mut runtime, Pad::new(Button::Speak));

    // Tick until the Top options shrink completes and commits the RUN round.
    let mut saw_commit_fault = false;
    for _ in 0..16 {
        let frame = mode.frame(&mut runtime, Pad::NEUTRAL);
        if frame.fault.is_some() {
            let view = frame.view.expect("battle view");
            assert_eq!(
                view.message, "Battle error!",
                "advance must not run on the same frame run_round committed"
            );
            assert_eq!(view.message_kind, super::MessageKind::Wide);
            saw_commit_fault = true;
            break;
        }
    }
    assert!(saw_commit_fault, "RUN commit must execute run_round");
}
