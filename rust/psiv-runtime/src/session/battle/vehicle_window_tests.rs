//! The mounted skill window inside a battle, against the real pack: where it
//! reopens, which rows keep their seed, and the HP the panel prints.

use super::player_tests::runtime;
use super::*;
use crate::session::cursor::SFX_MOVING_CURSOR;

/// Runs neutral frames until `wanted` says the view has arrived.
fn until(
    battle: &mut BattleMode,
    runtime: &mut Runtime,
    what: &str,
    wanted: impl Fn(&BattleView) -> bool,
) -> BattleView {
    for _ in 0..40 {
        if let Some(view) = battle.frame(runtime, Pad::NEUTRAL).view
            && wanted(&view)
        {
            return view;
        }
    }
    panic!("no {what} within 40 frames");
}

/// One press of `buttons` from neutral, and the view it leaves.
fn press(battle: &mut BattleMode, runtime: &mut Runtime, buttons: &[Button]) -> BattleView {
    battle.frame(runtime, Pad::NEUTRAL);
    battle
        .frame(runtime, Pad::of(buttons))
        .view
        .expect("a battle frame draws")
}

fn whole_options(view: &BattleView) -> bool {
    view.ready && matches!(view.menu, Some(MenuView::Top { width: None, .. }))
}

fn skills(view: &BattleView) -> Option<(usize, [bool; 2])> {
    match view.menu {
        Some(MenuView::VehicleSkills {
            cursor, visited, ..
        }) => Some((cursor, visited)),
        _ => None,
    }
}

/// OPTIN from the whole main options: `Battle_VehMainOptions` (`ps4.asm:2036`)
/// keeps its own row in `Battle_Main_Option_Index`, so the cursor stays on
/// OPTIN once it has been there.
fn open_skills(battle: &mut BattleMode, runtime: &mut Runtime, step: bool) -> (usize, [bool; 2]) {
    until(battle, runtime, "whole main options", whole_options);
    if step {
        press(battle, runtime, &[Button::Down]);
    }
    press(battle, runtime, &[Button::Speak]);
    let view = until(battle, runtime, "mounted skill window", |view| {
        skills(view).is_some()
    });
    skills(&view).expect("the skill window")
}

/// `Battle_VehOpenSkills` (`ps4.asm:7386`) seeds both rows' cursor cells
/// with `$E6E7` at every opening, and `Battle_UpdateRedCursor`
/// (`ps4.asm:1567`) stamps `$E196` on the row the cursor stands on each
/// frame, so a row keeps the seed only until the cursor first reaches it.
/// `Battle_VehSkills` keeps the row in `Battle_Char_Comd_Index`
/// (`ps4.asm:7464`), which nothing clears inside a battle, so B and OPTIN
/// reopen the window on the row it left, with the other row seeded again;
/// it steps before it tests B, so Down pressed with B moves that row.
/// Negatives: a window that marks only the rows above the cursor shows row 1
/// unvisited after row 0, row 1, row 0; one that reopens at row 0 shows
/// `(0, [true, false])` after the cancel; testing B first leaves the row at
/// 0 and plays no cursor sound.
#[test]
fn the_mounted_skill_window_marks_the_rows_it_visits_and_reopens_where_it_left() {
    let Some(mut runtime) = runtime() else { return };
    runtime.set_vehicle_index(1).unwrap();
    runtime.start_battle(0x8A, runtime.battle_party()).unwrap();
    let mut battle = BattleMode::begin(
        &runtime,
        BattleTimeline {
            events: Vec::new(),
            sounds: Vec::new(),
            animations: Vec::new(),
        },
        BattleStart::Encounter(0x8A),
    );
    assert_eq!(
        open_skills(&mut battle, &mut runtime, true),
        (0, [true, false]),
        "a fresh battle opens on row 0 with row 1 seeded"
    );
    let down = press(&mut battle, &mut runtime, &[Button::Down]);
    assert_eq!(skills(&down), Some((1, [true, true])));
    let up = press(&mut battle, &mut runtime, &[Button::Up]);
    assert_eq!(
        skills(&up),
        Some((0, [true, true])),
        "row 1 keeps $E196 once the cursor has been there"
    );
    let closed = press(&mut battle, &mut runtime, &[Button::Down, Button::Cancel]);
    assert_eq!(skills(&closed), None, "B leaves the window");
    assert_eq!(closed.sounds, [SFX_MOVING_CURSOR], "the step sounds first");
    assert_eq!(
        open_skills(&mut battle, &mut runtime, false),
        (1, [false, true]),
        "the reopened window stands on row 1 and seeds row 0 again"
    );
    let closed = press(&mut battle, &mut runtime, &[Button::Cancel]);
    assert_eq!(skills(&closed), None);
    assert!(closed.sounds.is_empty(), "B alone writes no sound here");
    assert_eq!(
        open_skills(&mut battle, &mut runtime, false),
        (1, [false, true]),
        "B alone leaves the row where it was"
    );
}

/// The mounted panel's readout prints the machine's HP, the one fighter's;
/// on foot there is none.
#[test]
fn the_view_carries_the_machine_s_hp_only_when_mounted() {
    let Some(mut runtime) = runtime() else { return };
    let mut on_foot = player_tests::mode(&mut runtime);
    assert_eq!(on_foot.view(&runtime, false).vehicle_hp, None);
    runtime.set_vehicle_index(2).unwrap();
    let party = runtime.battle_party();
    let hp = party[0].stats.curr_hp;
    assert!(hp > 0, "the machine starts at its static HP");
    let mut mounted = player_tests::mode(&mut runtime);
    let view = mounted.view(&runtime, false);
    assert_eq!(view.vehicle_hp, Some(hp));
    assert_eq!(view.party.len(), 1, "the machine is the one fighter");
}
