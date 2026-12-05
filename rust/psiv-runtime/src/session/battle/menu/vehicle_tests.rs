//! The mounted skill window, without a pack: the rows a new game's machines
//! show, and the cursor, accept and sound of `Battle_VehSkills`
//! (`ps4.asm:7461`).

use psiv_core::battle::{Command, RoundOrders};
use psiv_core::{GameState, battle_member};

use super::{VehicleWindow, vehicle_rows};
use crate::pad::{Button, Pad};
use crate::session::battle::view::SkillSlotView;
use crate::session::cursor::{SFX_MOVING_CURSOR, SFX_SELECTION};

/// The rows a new game's `Vehicle_Index` draws, from the record the game
/// seeds and the battle member built from it.
fn new_game_rows(index: u16) -> Vec<SkillSlotView> {
    let record = GameState::new().vehicles()[usize::from(index) - 1];
    let member = battle_member(index, record).expect("a retail vehicle");
    vehicle_rows(&member.stats)
}

fn row(id: u8, uses: u8) -> SkillSlotView {
    SkillSlotView {
        id,
        current: uses,
        max: uses,
    }
}

/// One frame of the window at `cursor` with `pad` pressed from neutral.
fn press(cursor: usize, slots: &[SkillSlotView], pad: Pad) -> (usize, Option<u8>, Option<u8>) {
    let mut window = VehicleWindow::open(cursor);
    let (orders, sound) = window.input_over(slots, Pad::NEUTRAL, pad);
    let skill = orders.map(|orders| match orders {
        RoundOrders::Commands(commands) => match commands.as_slice() {
            [Command::VehicleSkill(id)] => *id,
            other => panic!("one vehicle skill command, not {other:?}"),
        },
        other => panic!("command orders, not {other:?}"),
    });
    (window.cursor, skill, sound)
}

/// A new game's records keep each machine's uses in use slots 0 and 1
/// (`ps4.asm:88707-88730`), and `Battle_VehOpenSkills` shows `$6A(a2)` for
/// the mask's first skill (`ps4.asm:7406`) and `$6C(a2)` for its second
/// (`ps4.asm:7429`): the Ice Digger's NAPALM 8 and N-SPHER 4, the
/// Hydrofoil's TH.GRID 8 and X-BURST 2. Negative: reading the uses at the
/// mask's bit positions shows the Ice Digger's `[4]` and `[6]`, both zero.
#[test]
fn a_new_game_machine_shows_the_uses_of_its_two_use_slots() {
    assert_eq!(new_game_rows(1), [row(1, 8), row(2, 8)], "Land Rover");
    assert_eq!(new_game_rows(2), [row(5, 8), row(7, 4)], "Ice Digger");
    assert_eq!(new_game_rows(3), [row(3, 8), row(4, 2)], "Hydrofoil");
}

/// `Battle_UpdateRedCursor` (`ps4.asm:1567`, `d1 = 1`): Up and Down step the
/// one column of two rows and wrap past either end, each writing `$F2`.
#[test]
fn up_and_down_step_the_two_rows_and_wrap_with_the_cursor_sound() {
    let slots = new_game_rows(2);
    let moving = Some(SFX_MOVING_CURSOR);
    assert_eq!(press(0, &slots, Pad::new(Button::Down)), (1, None, moving));
    assert_eq!(
        press(1, &slots, Pad::new(Button::Down)),
        (0, None, moving),
        "Down past the last row wraps to the first"
    );
    assert_eq!(
        press(0, &slots, Pad::new(Button::Up)),
        (1, None, moving),
        "Up past the first row wraps to the last"
    );
    assert_eq!(press(1, &slots, Pad::new(Button::Up)), (0, None, moving));
    assert_eq!(
        press(0, &slots, Pad::of(&[Button::Up, Button::Down])),
        (1, None, moving),
        "Up is tested first, and Down is not tested after it"
    );
}

/// Left and Right are not the cursor's: no step and no sound. A held
/// direction is not a press.
#[test]
fn left_right_and_a_held_direction_neither_step_nor_sound() {
    let slots = new_game_rows(2);
    for button in [Button::Left, Button::Right] {
        assert_eq!(
            press(0, &slots, Pad::new(button)),
            (0, None, None),
            "{button}"
        );
        assert_eq!(
            press(1, &slots, Pad::new(button)),
            (1, None, None),
            "{button}"
        );
    }
    let mut window = VehicleWindow::open(0);
    let held = Pad::new(Button::Down);
    assert_eq!(window.input_over(&slots, held, held), (None, None));
    assert_eq!(window.cursor, 0);
}

/// The accept (`ButtonSpeak|ButtonCamp`, `ps4.asm:7468`) orders the row's
/// skill id and writes `$F3` (`ps4.asm:7476`); it reads the row the same
/// frame's step left (`ps4.asm:7470`). A row with no uses left is refused
/// (`ps4.asm:7472-7474`) and writes no `$F3`.
#[test]
fn accept_orders_the_row_s_skill_and_refuses_a_spent_row() {
    let slots = new_game_rows(2);
    let selection = Some(SFX_SELECTION);
    for button in [Button::Speak, Button::Camp] {
        assert_eq!(press(0, &slots, Pad::new(button)), (0, Some(5), selection));
        assert_eq!(press(1, &slots, Pad::new(button)), (1, Some(7), selection));
    }
    assert_eq!(
        press(0, &slots, Pad::of(&[Button::Down, Button::Speak])),
        (1, Some(7), selection),
        "the step comes first; the pick's sound replaces the step's"
    );
    let spent = [
        row(5, 8),
        SkillSlotView {
            current: 0,
            ..row(7, 4)
        },
    ];
    assert_eq!(press(1, &spent, Pad::new(Button::Speak)), (1, None, None));
    assert_eq!(
        press(0, &spent, Pad::of(&[Button::Down, Button::Speak])),
        (1, None, Some(SFX_MOVING_CURSOR)),
        "a refused pick leaves the step's sound"
    );
}

/// `Battle_VehOpenSkills` (`ps4.asm:7386`) seeds both rows with `$E6E7`,
/// and `Battle_UpdateRedCursor` (`ps4.asm:1567`) writes `$E196` to the row
/// the cursor stands on every frame: the opening row is visited at once, a
/// row the cursor leaves stays visited, and the next opening starts again.
/// The opening row is `Battle_Char_Comd_Index`'s two-row index.
/// Negative: marking only the rows above the cursor leaves row 1 unvisited
/// after row 0, row 1, row 0.
#[test]
fn the_window_marks_each_row_the_cursor_has_stood_on_since_it_opened() {
    let slots = new_game_rows(2);
    let frame = |window: &mut VehicleWindow, button| {
        window.input_over(&slots, Pad::NEUTRAL, Pad::new(button));
        (window.cursor(), window.visited)
    };
    let mut window = VehicleWindow::open(0);
    assert_eq!((window.cursor(), window.visited), (0, [true, false]));
    assert_eq!(frame(&mut window, Button::Down), (1, [true, true]));
    assert_eq!(
        frame(&mut window, Button::Up),
        (0, [true, true]),
        "row 1 keeps $E196 once the cursor has been there"
    );
    let reopened = VehicleWindow::open(window.cursor());
    assert_eq!((reopened.cursor(), reopened.visited), (0, [true, false]));
    let reopened = VehicleWindow::open(1);
    assert_eq!(
        (reopened.cursor(), reopened.visited),
        (1, [false, true]),
        "reopened on row 1, row 0 is seeded again"
    );
    assert_eq!(VehicleWindow::open(5).cursor(), 1, "two rows, `d1 = 1`");
}
