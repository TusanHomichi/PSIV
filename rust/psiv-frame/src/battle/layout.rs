//! Plane-A layout helpers shared by the battle node and oracle assertions.

use super::status::append_pane_icon;
use super::{Composer, FlippedWord};
use crate::Rect;

use super::geometry::{
    BATTLE_CELL_PIXELS, STATUS_HP_Y, STATUS_NAME_Y, STATUS_PANE_START_CELLS, STATUS_RECT,
    STATUS_SEPARATOR_COLUMNS, STATUS_TP_Y,
};

use psiv_core::battle::FighterId;
use psiv_runtime::{BattleView, PartyStatus};

// Distinct global groups preserve VDP plane priority for every enemy,
// independently of the scene-tree order of their sibling bodies.
pub const ENEMY_PLANE_Z: i32 = -12;
pub(super) const LOW_ATTACK_Z: i32 = -11;
pub const PARTY_PLANE_Z: i32 = -10;
pub(super) const HIGH_ATTACK_Z: i32 = -9;

pub const fn attack_layer_offset(high_priority: bool) -> i32 {
    let layer = if high_priority {
        HIGH_ATTACK_Z
    } else {
        LOW_ATTACK_Z
    };
    layer - ENEMY_PLANE_Z
}

/// The column the transient narration uses when the beat names no fighter:
/// the shell's own default, which the runtime's view spells as `transient:
/// None` (`BattleView::transient`).
pub(super) const DEFAULT_TRANSIENT_COLUMN: i32 = 11;

/// How many rows higher the narration windows open with `Vehicle_Index` set,
/// clear of the machine's panel: each routine swaps its plane cell for one
/// six rows up, `$FFFF8514` for the wide window's `$FFFF8814`
/// (`Battle_OpenDefeatedMsg`'s `loc_4542`, `ps4.asm:6443`; `loc_4660`,
/// `ps4.asm:6522`) and `$FFFF8616` for the transient windows' `$FFFF8916`
/// (`loc_2AC0`, `ps4.asm:4263`; `Battle_OpenRunMessage`'s `loc_4708`,
/// `ps4.asm:6572`; `Battle_OpenRunFailMsg`'s `loc_4848`, `ps4.asm:6659`).
pub(super) const MOUNTED_MESSAGE_RISE: i32 = 6;

/// Where the battle opens the narration window `rect`: as given on foot, and
/// [`MOUNTED_MESSAGE_RISE`] rows higher when `mounted`.
pub(super) fn message_rect(rect: Rect, mounted: bool) -> Rect {
    if !mounted {
        return rect;
    }
    Rect {
        y: rect.y - (MOUNTED_MESSAGE_RISE * BATTLE_CELL_PIXELS),
        ..rect
    }
}

/// The same center-out seats used by the combat sprites, in screen order.
pub(super) const STATUS_FIGHTERS: [u8; 5] = [4, 2, 1, 3, 5];

pub(super) fn status_member(party: &[PartyStatus], pane: usize) -> Option<&PartyStatus> {
    let fighter = STATUS_FIGHTERS.get(pane)?;
    party.iter().find(|member| member.fighter == *fighter)
}

pub(super) fn transient_column(fighter: FighterId) -> i32 {
    match fighter.get() {
        1 => 5,
        2 | 5 => 17,
        3 | 4 => 11,
        _ => 11,
    }
}

pub(super) const fn tile_dest(x_cell: i32, y_cell: i32) -> Rect {
    Rect::new(
        x_cell * BATTLE_CELL_PIXELS,
        y_cell * BATTLE_CELL_PIXELS,
        BATTLE_CELL_PIXELS,
        BATTLE_CELL_PIXELS,
    )
}

pub(super) fn draw_status(out: &mut Composer, view: &BattleView) {
    let party_status = view.party.as_slice();
    let excluded: Vec<(i32, i32)> = STATUS_SEPARATOR_COLUMNS
        .iter()
        .flat_map(|column| {
            let local_column = *column - STATUS_RECT.x / BATTLE_CELL_PIXELS;
            (0..6).map(move |row| (local_column, row))
        })
        .collect();
    out.frame_excluding(STATUS_RECT, &excluded);

    for column in STATUS_SEPARATOR_COLUMNS {
        for row in 0..6 {
            let dest = tile_dest(column, 21 + row);
            match row {
                0 => out.window_word(0x6f4, dest),
                5 => out.flipped_word(FlippedWord::SeparatorFoot, dest),
                _ => out.window_word(0x6f5, dest),
            };
        }
    }

    for (pane, start) in STATUS_PANE_START_CELLS.iter().copied().enumerate() {
        let member = status_member(party_status, pane);
        let line = append_pane_icon(out, view, member, STATUS_FIGHTERS[pane], start);
        if let Some(member) = member {
            out.text_on(
                line,
                &member.name,
                Rect {
                    x: (start + 1) * BATTLE_CELL_PIXELS,
                    y: STATUS_NAME_Y,
                    width: 32,
                    height: 8,
                },
            );
            out.battle_number_on(
                line,
                &format!("{:>3}", member.hp),
                Rect {
                    x: (start + 4) * BATTLE_CELL_PIXELS,
                    y: STATUS_HP_Y,
                    width: 24,
                    height: 8,
                },
            );
            out.battle_number_on(
                line,
                &format!("{:>3}", member.tp),
                Rect {
                    x: (start + 4) * BATTLE_CELL_PIXELS,
                    y: STATUS_TP_Y,
                    width: 24,
                    height: 8,
                },
            );
        }

        // `oracle/layouts/battle_command_idle.json` tile runs rows 24/25:
        // HP is 0x6f8,0x6f9,0x7f3 and TP is 0x6fa,0x6f9,0x7f3 at pane+1.
        for (row, first) in [(24, 0x6f8), (25, 0x6fa)] {
            for (offset, pattern) in [(0, first), (1, 0x6f9)] {
                out.window_word_on(line, pattern, tile_dest(start + 1 + offset, row));
            }
            out.font_word_on(line, 0x7f3, tile_dest(start + 3, row));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::geometry::enemy_sprite_origin;
    use super::*;
    fn oracle(name: &str) -> Option<Value> {
        psiv_testkit::oracle_layout(name)
            .map(|text| serde_json::from_str(&text).expect("decoded layout JSON"))
    }
    use serde_json::Value;

    #[test]
    fn attack_layers_surround_all_enemy_and_party_planes() {
        let enemy_bodies = [ENEMY_PLANE_Z; 5];
        let party_bodies = [PARTY_PLANE_Z; 5];
        for parent in enemy_bodies {
            let low = parent + attack_layer_offset(false);
            let high = parent + attack_layer_offset(true);
            // Every enemy's attack covers every low-priority enemy body,
            // including siblings drawn later, while party pixels cover it.
            assert!(enemy_bodies.iter().all(|body| *body < low));
            assert!(party_bodies.iter().all(|body| low < *body && *body < high));
        }
    }

    #[test]
    fn status_panes_follow_fighter_seats_for_every_party_size() {
        // Deliberately reverse the input array: neither roster order nor
        // character ID sorting determines the pane occupied by a fighter.
        for count in 1..=5 {
            let party: Vec<_> = (1..=count)
                .rev()
                .map(|fighter| PartyStatus {
                    fighter,
                    name: format!("seat{fighter}").into(),
                    hp: 100 + u16::from(fighter),
                    max_hp: 100 + u16::from(fighter),
                    tp: 200 + u16::from(fighter),
                    status: 0,
                })
                .collect();
            let occupied: Vec<_> = (0..5)
                .filter_map(|pane| status_member(&party, pane).map(|m| (pane, m.fighter)))
                .collect();
            let expected: Vec<_> = [4, 2, 1, 3, 5]
                .into_iter()
                .enumerate()
                .filter(|(_, fighter)| *fighter <= count)
                .collect();
            assert_eq!(occupied, expected);
            assert_eq!(occupied.len(), usize::from(count));
        }
    }

    fn integer(value: &Value, field: &str) -> i32 {
        value[field].as_i64().expect("oracle layout integer") as i32
    }

    fn chrome_rect<'a>(doc: &'a Value, kind: &str) -> &'a Value {
        doc["planes"]["plane_a"]["chrome_rectangles"]
            .as_array()
            .expect("oracle chrome rectangles")
            .iter()
            .find(|rect| rect["kind"] == kind)
            .unwrap_or_else(|| panic!("missing decoded {kind} rectangle"))
    }

    fn assert_rect(doc: &Value, kind: &str, rect: Rect) {
        let decoded = chrome_rect(doc, kind);
        assert_eq!(integer(decoded, "x_cell"), rect.x / 8);
        assert_eq!(integer(decoded, "y_cell"), rect.y / 8);
        assert_eq!(integer(decoded, "width_cells"), rect.width / 8);
        assert_eq!(integer(decoded, "height_cells"), rect.height / 8);
        let pixels = &decoded["pixel_rect"];
        assert_eq!(integer(pixels, "x"), rect.x);
        assert_eq!(integer(pixels, "y"), rect.y);
        assert_eq!(integer(pixels, "width"), rect.width);
        assert_eq!(integer(pixels, "height"), rect.height);
    }

    fn assert_text(doc: &Value, text: &str, cell_x: i32, cell_y: i32, pixel_x: i32, pixel_y: i32) {
        let run = doc["planes"]["plane_a"]["text_runs"]
            .as_array()
            .expect("oracle text runs")
            .iter()
            .find(|run| run["text"] == text)
            .unwrap_or_else(|| panic!("missing decoded text run {text:?}"));
        assert_eq!(integer(run, "cell_x"), cell_x);
        assert_eq!(integer(run, "cell_y"), cell_y);
        assert_eq!(integer(run, "pixel_x"), pixel_x);
        assert_eq!(integer(run, "pixel_y"), pixel_y);
    }

    fn assert_tile_pattern(doc: &Value, cell_x: i32, cell_y: i32, pattern: i32) {
        let run = doc["planes"]["plane_a"]["tile_runs"]
            .as_array()
            .expect("oracle tile runs")
            .iter()
            .find(|run| integer(run, "cell_x") == cell_x && integer(run, "cell_y") == cell_y)
            .unwrap_or_else(|| panic!("missing decoded tile at ({cell_x},{cell_y})"));
        assert_eq!(integer(run, "pattern"), pattern);
    }

    fn assert_tile_row(doc: &Value, y: i32, x: i32, patterns: &[i32]) {
        for (offset, pattern) in patterns.iter().copied().enumerate() {
            assert_tile_pattern(doc, x + offset as i32, y, pattern);
        }
    }

    fn body_row_cells(doc: &Value, y: i32) -> Vec<i32> {
        let mut cells = Vec::new();
        for run in doc["planes"]["plane_a"]["tile_runs"]
            .as_array()
            .expect("oracle tile runs")
        {
            if integer(run, "cell_y") != y || integer(run, "palette_line") != 1 {
                continue;
            }
            let start = integer(run, "cell_x");
            let length = integer(run, "length_cells");
            cells.extend(start..start + length);
        }
        cells
    }

    #[test]
    fn scene_rects_and_text_origins_equal_decoded_layouts() {
        let Some(idle) = oracle("battle_command_idle.json") else {
            return;
        };
        assert_rect(
            &idle,
            "enemy_name_window",
            super::super::geometry::ENEMY_NAME_RECT,
        );
        assert_rect(
            &idle,
            "command_window",
            super::super::geometry::COMMAND_RECT,
        );
        assert_rect(&idle, "status_strip", STATUS_RECT);
        assert_text(&idle, "ZORAN BULT", 3, 2, 24, 16);
        assert_text(&idle, "COMD", 6, 6, 48, 48);
        assert_text(&idle, "MACR", 6, 8, 48, 64);
        assert_text(&idle, "RUN", 6, 10, 48, 80);
        assert_text(&idle, "Chaz", 10, 22, 80, 176);
        assert_text(&idle, "Alys", 17, 22, 136, 176);
        assert_text(&idle, "Hahn", 24, 22, 192, 176);

        // `oracle/layouts/battle_command_idle.json`: the two enemy body
        // tile-run blocks occupy x=11..16 and x=23..28 at rows 9..14. The
        // formation receipt carries positions 0x0E/0x1A and the generated
        // Zoran art record has half-width 3, giving origins (88,72)/(184,72).
        assert_eq!(
            body_row_cells(&idle, 9),
            (11..17).chain(23..29).collect::<Vec<_>>()
        );
        assert_eq!(enemy_sprite_origin(0x0E, 3, 6), (88, 72));
        assert_eq!(enemy_sprite_origin(0x1A, 3, 6), (184, 72));

        for name in [
            "battle_command_return.json",
            "battle_attack_effect.json",
            "battle_followup.json",
        ] {
            let Some(doc) = oracle(name) else {
                return;
            };
            assert_rect(&doc, "status_strip", STATUS_RECT);
            assert_text(&doc, "Chaz", 10, 22, 80, 176);
            assert_text(&doc, "Alys", 17, 22, 136, 176);
            assert_text(&doc, "Hahn", 24, 22, 192, 176);
        }

        let Some(victory) = oracle("battle_victory.json") else {
            return;
        };
        assert_rect(
            &victory,
            "victory_window",
            super::super::geometry::VICTORY_RECT,
        );
        assert_rect(&victory, "status_strip", STATUS_RECT);
        assert_text(&victory, "Victory!", 11, 17, 88, 136);

        let Some(rewards) = oracle("battle_victory_rewards.json") else {
            return;
        };
        assert_rect(
            &rewards,
            "victory_window",
            super::super::geometry::VICTORY_RECT,
        );
        assert_text(&rewards, "Each got", 11, 17, 88, 136);
        assert_text(&rewards, "EXP", 22, 17, 176, 136);
        assert_text(&rewards, "meseta!", 13, 19, 104, 152);
        assert_tile_pattern(&rewards, 20, 17, 0x7e2);
        assert_tile_pattern(&rewards, 11, 19, 0x7e0);

        let Some(damage) = oracle("battle_damage_effect.json") else {
            return;
        };
        assert_tile_row(&damage, 5, 11, &[0x5e4, 0x5e5, 0x5e7, 0x5e9, 0x5e4]);
        assert_tile_row(&damage, 6, 11, &[0x5e4, 0x5e5, 0x5e8, 0x5ea, 0x5e4]);
        assert_tile_row(&damage, 5, 23, &[0x5e4, 0x5e5, 0x5e7, 0x5e6, 0x5e4]);
        assert_tile_row(&damage, 6, 23, &[0x5e4, 0x5e5, 0x5e8, 0x5e6, 0x5e4]);
    }

    #[test]
    fn decoded_sprite_coordinates_are_the_scene_reference() {
        let expected: [(&str, &[(i32, i32)]); 4] = [
            ("battle_attack_effect.json", &[(-56, 80), (307, 109)]),
            (
                "battle_command_return.json",
                &[
                    (217, 81),
                    (241, 81),
                    (217, 97),
                    (214, 113),
                    (217, 97),
                    (214, 113),
                ],
            ),
            (
                "battle_followup.json",
                &[(90, 86), (116, 113), (113, 121), (116, 113), (113, 121)],
            ),
            ("battle_victory.json", &[(-56, 80), (307, 109)]),
        ];
        for (name, positions) in expected {
            let Some(doc) = oracle(name) else {
                return;
            };
            let actual: Vec<(i32, i32)> = doc["sprites"]["entries"]
                .as_array()
                .expect("oracle sprite entries")
                .iter()
                .filter(|entry| entry["visible"] == true)
                .map(|entry| (integer(entry, "screen_x"), integer(entry, "screen_y")))
                .collect();
            assert_eq!(actual.as_slice(), positions);
        }
    }

    #[test]
    fn enemy_position_byte_is_a_right_edge_half_width_anchor() {
        assert_eq!(enemy_sprite_origin(20, 10, 10), (80, 40));
        assert_eq!(enemy_sprite_origin(137, 3, 6), (48, 72));
        assert_eq!(enemy_sprite_origin(159, 3, 6), (224, 72));
        assert_eq!(enemy_sprite_origin(20 | 0x80, 10, 10), (80, 40));
    }
}
