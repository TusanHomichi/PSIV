//! Exercise the same ordered list Godot consumes, starting with runtime
//! snapshots and synthetic names. Placements follow the capture records in
//! docs/battle/BATTLE_GEOMETRY.md and docs/battle/BATTLE_COMMAND_UI.md.
use std::collections::BTreeMap;

use psiv_core::battle::FighterId;
use psiv_frame::{
    Rect,
    battle::{Art, Blit, DrawList, FlippedWord, Layout, Pattern},
};
use psiv_runtime::{
    BattleView, CommandMenuView, DamageView, EnemyStatus, MenuPage, MenuView, StripView,
};

fn idle() -> BattleView {
    BattleView::command_idle(vec![], vec![])
}

fn draw(view: &BattleView, mounted: bool) -> DrawList {
    Layout::new(8, 128)
        .unwrap()
        .draw(view, mounted, &BTreeMap::new())
}

fn cell(art: Art, x: i32, y: i32) -> Blit {
    Blit {
        art,
        src: Rect::new(0, 0, 8, 8),
        dest: Rect::new(x, y, 8, 8),
    }
}

#[test]
fn the_first_upload_leaves_exact_scanlines_untouched() {
    let mut view = idle();
    view.menu = None;
    view.opening_name_width = Some(0);
    for mounted in [false, true] {
        assert!(draw(&view, mounted).blits.is_empty());
    }
    view.opening_name_width = Some(4);
    view.opening_first_upload = true;
    let first = draw(&view, false);
    view.opening_first_upload = false;
    let second = draw(&view, false);
    let whole: Vec<_> = second.blits.iter().filter(|b| b.dest.y < 32).collect();
    assert_eq!(whole.len(), 12);
    let mut expected = Vec::new();
    for b in whole {
        assert!(matches!(b.art, Art::Frame(_)));
        assert!((48..80).contains(&b.dest.x));
        for dy in 0..8 {
            let y = b.dest.y + dy;
            if ![8, 9, 16].contains(&y) {
                expected.push(Blit {
                    art: b.art,
                    src: Rect::new(0, dy, 8, 1),
                    dest: Rect::new(b.dest.x, y, 8, 1),
                });
            }
        }
    }
    let actual: Vec<_> = first.blits.into_iter().filter(|b| b.dest.y < 32).collect();
    assert_eq!(actual.len(), 4 * 21);
    assert_eq!(actual, expected);
}

#[test]
fn the_first_visible_enemy_supplies_the_name() {
    let enemy = |fighter, name: &str, visible| EnemyStatus {
        fighter,
        name: name.into(),
        enemy_id: 0,
        visible,
        position: None,
    };
    let view = BattleView::command_idle(
        vec![],
        vec![
            enemy(6, "A", false),
            enemy(7, "B", true),
            enemy(8, "C", true),
        ],
    );
    let list = draw(&view, false);
    let glyphs: Vec<_> = list
        .blits
        .iter()
        .filter(|b| b.dest.y == 16 && matches!(b.art, Art::Font(_)))
        .copied()
        .collect();
    assert_eq!(
        glyphs,
        [Blit {
            art: Art::Font(3),
            src: Rect::new(8, 0, 8, 8),
            dest: Rect::new(24, 16, 8, 8),
        }]
    );
}

#[test]
fn each_status_separator_replaces_an_entire_column_of_the_frame() {
    let list = draw(&idle(), false);
    for x in [72, 128, 184, 240] {
        let column: Vec<_> = list
            .blits
            .iter()
            .filter(|b| b.dest.x == x && b.dest.y >= 168)
            .copied()
            .collect();
        let top = Art::Window {
            line: 3,
            pattern: 0x6f4,
        };
        let middle = Art::Window {
            line: 3,
            pattern: 0x6f5,
        };
        let bottom = Art::Flipped(FlippedWord::SeparatorFoot);
        assert_eq!(
            column,
            [
                cell(top, x, 168),
                cell(middle, x, 176),
                cell(middle, x, 184),
                cell(middle, x, 192),
                cell(middle, x, 200),
                cell(bottom, x, 208),
            ]
        );
    }
}

fn actions(age: u32) -> BattleView {
    let mut view = idle();
    view.menu = Some(MenuView::Commands(Box::new(CommandMenuView {
        growing: None,
        settling: false,
        strip: Some(StripView {
            slot: 0,
            present: [false, false, true, false, false],
            cursor: 2,
            age,
        }),
        list: None,
        title: String::new(),
        page: MenuPage::Actions,
        rows: vec![],
        cursor: 2,
        actor: Some(1),
        character: Some(0),
        party: vec![],
        enemies: vec![],
        techniques: vec![],
        skills: vec![],
        targets: vec![],
    })));
    view.damage = Some(DamageView {
        target: FighterId::new(1).unwrap(),
        amount: 43,
    });
    view
}

#[test]
fn the_plane_icon_reads_across_and_the_delayed_cursor_reads_down_after_damage() {
    for (age, first) in [
        (0, None),
        (1, Some(0x17c)),
        (6, Some(0x17c)),
        (7, Some(0x180)),
        (12, Some(0x180)),
        (13, Some(0x17c)),
    ] {
        let list = draw(&actions(age), false);
        let mut commands: Vec<_> = list
            .blits
            .iter()
            .filter(|b| matches!(b.art, Art::Command(_)))
            .copied()
            .collect();
        let mut end = list.blits.len();
        if let Some(tile) = first {
            let cursor = [(0, 0, 0), (1, 0, 8), (2, 8, 0), (3, 8, 8)].map(|(i, x, y)| {
                cell(
                    Art::Command(Pattern {
                        tile: tile + i,
                        flip_h: false,
                        flip_v: false,
                    }),
                    80 + x,
                    156 + y,
                )
            });
            end -= 4;
            assert_eq!(list.blits[end..], cursor, "age {age}");
            assert_eq!(commands.split_off(24), cursor);
        }
        let icon = [
            (false, false, 80, 144),
            (true, false, 88, 144),
            (false, true, 80, 152),
            (true, true, 88, 152),
        ]
        .map(|(flip_h, flip_v, x, y)| {
            cell(
                Art::Command(Pattern {
                    tile: 0x162,
                    flip_h,
                    flip_v,
                }),
                x,
                y,
            )
        });
        assert_eq!(commands[..4], icon);
        // Empty panes also have a four-cell command icon. Their top row
        // is the vertically flipped half of the blank command pattern.
        let mut panes = Vec::new();
        for x in [56, 112, 168, 224, 280] {
            for y in [176, 184] {
                for dx in [0, 8] {
                    let blank = Pattern {
                        tile: 0x17b,
                        flip_h: dx == 8,
                        flip_v: y == 176,
                    };
                    panes.push(cell(Art::Command(blank), x + dx, y));
                }
            }
        }
        assert_eq!(commands[4..], panes);

        for (i, b) in (0..10).zip(&list.blits[end - 10..end]) {
            assert!(matches!(b.art, Art::Damage(_)));
            assert_eq!(b.dest, Rect::new(136 + i % 5 * 8, 144 + i / 5 * 8, 8, 8));
        }
    }
}

#[test]
fn enemy_damage_requires_a_formation_anchor_for_the_target() {
    let mut view = idle();
    view.damage = Some(DamageView {
        target: FighterId::new(8).unwrap(),
        amount: 4,
    });
    let layout = Layout::new(8, 128).unwrap();
    let mut anchors = BTreeMap::from([(6, 12)]);
    let damage = |positions: &BTreeMap<_, _>| {
        layout
            .draw(&view, false, positions)
            .blits
            .into_iter()
            .filter(|b| matches!(b.art, Art::Damage(_)))
            .collect::<Vec<_>>()
    };
    assert!(damage(&anchors).is_empty());
    anchors.insert(8, 0x80 | 19);
    let block = damage(&anchors);
    assert_eq!(block.len(), 10);
    assert_eq!(block[0].dest, Rect::new(128, 40, 8, 8));
    assert_eq!(block[9].dest, Rect::new(160, 48, 8, 8));
}

#[test]
fn mounted_plane_puts_the_panel_first_and_the_readout_above_the_windows() {
    let mut view = idle();
    view.vehicle_hp = Some(5);
    let list = draw(&view, true);
    assert_eq!(
        list.blits[0],
        Blit {
            art: Art::Panel,
            src: Rect::new(0, 0, 320, 104),
            dest: Rect::new(0, 120, 320, 104),
        }
    );
    let blank = Art::Window {
        line: 3,
        pattern: 0x680,
    };
    let font = Art::Font(3);
    for ((x, art), actual) in (48..)
        .step_by(8)
        .zip([font, font, font, blank, blank, font])
        .zip(&list.blits[list.blits.len() - 6..])
    {
        assert_eq!(actual.art, art);
        assert_eq!(actual.dest, Rect::new(x, 152, 8, 8));
    }
    assert!(list.unknown_skills.is_empty());
}
