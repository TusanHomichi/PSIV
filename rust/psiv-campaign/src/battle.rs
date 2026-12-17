//! The battle driver: pad presses that carry a [`Policy`]'s choices through the
//! session's own battle menus.
//!
//! Every press is an edge (the cartridge's menus read `Joypad_Pressed`), so a
//! press is always followed by a released frame. The menu is read from the
//! last [`psiv_runtime::BattleView`] the session produced; nothing here knows a
//! battle rule. Each window is steered with the buttons its cartridge routine
//! tests (`session/battle/menu/mod.rs` documents which window does what): the
//! main options wrap on Up/Down, the per-character strip on Left/Right, the
//! technique, skill and item windows show four rows a page (Up/Down wrap inside
//! the page, Left/Right flip pages), and the target lists step one row a press.

use psiv_runtime::{Button, CommandMenuView, MenuPage, MenuView, Pad, Runtime, TargetKind};

use crate::driver::Driver;
use crate::halt::Res;
use crate::policy::{Intent, Policy};

/// Fights the battle the session is in until the field takes the frame back.
///
/// # Errors
///
/// A [`crate::halt::Halt`] from the driver: a fault, an unsupported ability, a
/// defeat, or the budget.
pub fn fight(driver: &mut Driver, policy: &mut dyn Policy) -> Res {
    policy.battle_begins(driver.battles().last().is_some_and(|b| b.kind == "event"));
    let mut released = true;
    let mut idle_frames = 0_u32;
    while driver.session().battle_active() {
        let button = if released {
            wanted_button(driver, policy)
        } else {
            None
        };
        match button {
            Some(button) => {
                driver.tick(Pad::new(button))?;
                released = false;
                idle_frames = 0;
            }
            None => {
                driver.tick(Pad::NEUTRAL)?;
                released = true;
                idle_frames += 1;
            }
        }
        // A beat that waits for no press and a window that is not open: keep
        // the frames flowing, but never sit on a state nothing can change.
        if idle_frames > 2_000 {
            return Err(crate::halt::Halt::new(
                crate::halt::HaltKind::Stuck,
                "the battle made no progress for 2000 frames",
            ));
        }
    }
    policy.end_round();
    Ok(())
}

/// The button this frame's battle state asks for, or `None` to release.
fn wanted_button(driver: &Driver, policy: &mut dyn Policy) -> Option<Button> {
    let view = driver.battle_view()?;
    if !view.ready {
        policy.end_round();
        // A results page waits for a confirm; a beat times out by itself.
        return view
            .current
            .is_some_and(|beat| beat.waits_for_confirm)
            .then_some(Button::Speak);
    }
    let menu = view.menu.as_ref()?;
    if menu_settling(menu) {
        return None;
    }
    match menu {
        // The main options: row 0 is COMD (ATTAC when mounted).
        MenuView::Top { cursor, .. } => {
            let boss = driver.battles().last().is_some_and(|b| b.kind == "event");
            let row = if policy.runs(boss, &view.party, driver.runtime()) {
                2
            } else {
                0
            };
            if row == 2 && *cursor == 2 && crate::tracing() {
                let party: Vec<String> = view
                    .party
                    .iter()
                    .map(|m| format!("{} {}/{}", m.name, m.hp, m.max_hp))
                    .collect();
                eprintln!("  battle RUN | {}", party.join(" | "));
            }
            Some(toward_wrapping(*cursor, row, 3))
        }
        MenuView::VehicleSkills { slots, cursor, .. } => {
            let wanted = slots.iter().position(|slot| slot.current > 0)?;
            Some(toward(*cursor, wanted))
        }
        MenuView::Macros { .. } => Some(Button::Cancel),
        MenuView::Commands(menu) => command_button(menu, driver.runtime(), policy),
    }
}

/// A changing window reads no pad and must not advance the policy either.
fn menu_settling(menu: &MenuView) -> bool {
    match menu {
        MenuView::Top { width, .. } => width.is_some(),
        MenuView::Commands(menu) => menu.settling,
        MenuView::Macros { .. } | MenuView::VehicleSkills { .. } => false,
    }
}

/// Move one row without wrapping, or confirm the selected row.
#[must_use]
pub fn toward(current: usize, wanted: usize) -> Button {
    match current.cmp(&wanted) {
        std::cmp::Ordering::Less => Button::Down,
        std::cmp::Ordering::Greater => Button::Up,
        std::cmp::Ordering::Equal => Button::Speak,
    }
}

/// Move to an icon by the shorter route around the five-column
/// character strip, or confirm. Both indices refer to visible columns.
#[must_use]
pub fn toward_strip(current: usize, wanted: usize) -> Button {
    const ICONS: usize = 5;
    if current == wanted {
        return Button::Speak;
    }
    if (wanted % ICONS + ICONS - current % ICONS) % ICONS <= ICONS / 2 {
        Button::Right
    } else {
        Button::Left
    }
}

/// The technique, skill and item windows: four rows a page, `current` and
/// `wanted` counted across all pages. Left/Right flip a page; Up/Down wrap
/// inside the page, the shorter way round.
fn toward_list(current: usize, wanted: usize) -> Button {
    list_step(current, wanted, 4, toward_wrapping)
}

/// Flip between pages, then go directly up or down to the requested row.
/// The recorded camp fixtures use this cadence even when wrapping would
/// reach the same item sooner. Both indices count across pages.
#[must_use]
pub fn toward_list_row(current: usize, wanted: usize) -> Button {
    toward_paged_list_row(current, wanted, 4)
}

/// Flip between pages of `page_rows` rows, then go directly up or down to
/// the requested row. Both indices count across pages.
#[must_use]
pub fn toward_paged_list_row(current: usize, wanted: usize, page_rows: usize) -> Button {
    list_step(current, wanted, page_rows, |row, target, _| {
        toward(row, target)
    })
}

fn list_step(
    current: usize,
    wanted: usize,
    page_rows: usize,
    within_page: fn(usize, usize, usize) -> Button,
) -> Button {
    assert!(page_rows > 0);
    match (current / page_rows).cmp(&(wanted / page_rows)) {
        std::cmp::Ordering::Less => Button::Right,
        std::cmp::Ordering::Greater => Button::Left,
        std::cmp::Ordering::Equal => {
            within_page(current % page_rows, wanted % page_rows, page_rows)
        }
    }
}

/// Like [`toward`] on a window that wraps: the shorter way round.
fn toward_wrapping(current: usize, wanted: usize, rows: usize) -> Button {
    if current == wanted {
        return Button::Speak;
    }
    let down = (wanted + rows - current) % rows;
    if down <= rows - down {
        Button::Down
    } else {
        Button::Up
    }
}

/// The per-character window.
fn command_button(
    menu: &CommandMenuView,
    runtime: &Runtime,
    policy: &mut dyn Policy,
) -> Option<Button> {
    if menu.actor.is_none() {
        // Nobody can act: the order is the default, and an accept submits it.
        return Some(Button::Speak);
    }
    let intent = policy.choose(menu, runtime);
    match menu.page {
        MenuPage::Actions => {
            let row = match intent {
                Intent::Attack { .. } => 0,
                Intent::Technique { .. } => 1,
                Intent::Skill { .. } => 2,
                Intent::Item { .. } => 3,
                Intent::Defend => 4,
            };
            Some(toward_strip(menu.cursor, row))
        }
        MenuPage::Techniques => {
            let Intent::Technique { id, .. } = intent else {
                return Some(Button::Cancel);
            };
            match menu.techniques.iter().position(|entry| entry.id == id) {
                Some(row) if menu.rows.get(row).is_some_and(|r| r.enabled) => {
                    Some(toward_list(menu.cursor, row))
                }
                _ => {
                    policy.refuse();
                    Some(Button::Cancel)
                }
            }
        }
        MenuPage::Items => {
            let Intent::Item { name, .. } = intent else {
                return Some(Button::Cancel);
            };
            let row = menu
                .rows
                .iter()
                .position(|row| row.enabled && row.label == name);
            if let Some(row) = row {
                Some(toward_list(menu.cursor, row))
            } else {
                policy.refuse();
                Some(Button::Cancel)
            }
        }
        MenuPage::Skills => {
            let Intent::Skill { id, .. } = intent else {
                return Some(Button::Cancel);
            };
            match menu.skills.iter().position(|entry| entry.id == id) {
                Some(row) if menu.rows.get(row).is_some_and(|r| r.enabled) => {
                    Some(toward_list(menu.cursor, row))
                }
                _ => {
                    policy.refuse();
                    Some(Button::Cancel)
                }
            }
        }
        MenuPage::Targets(kind) => {
            let wanted = match (kind, &intent) {
                (TargetKind::Attack, Intent::Attack { target: Some(id) }) => Some(*id),
                (TargetKind::Attack, _) => menu.targets.first().copied(),
                (
                    _,
                    Intent::Technique { target, .. }
                    | Intent::Item { target, .. }
                    | Intent::Skill { target, .. },
                ) => *target,
                _ => None,
            };
            let row = wanted
                .and_then(|id| menu.targets.iter().position(|t| *t == id))
                .unwrap_or(0);
            Some(toward(menu.cursor, row))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_settling_command_page_waits_even_when_the_whole_window_is_visible() {
        for page in [
            MenuPage::Actions,
            MenuPage::Techniques,
            MenuPage::Skills,
            MenuPage::Items,
            MenuPage::Targets(TargetKind::Attack),
        ] {
            let mut menu = CommandMenuView {
                growing: None,
                settling: true,
                strip: None,
                list: None,
                title: String::new(),
                page,
                rows: vec![],
                cursor: 7,
                actor: Some(1),
                character: Some(0),
                party: vec![],
                enemies: vec![],
                techniques: vec![],
                skills: vec![],
                targets: vec![],
            };
            assert!(menu_settling(&MenuView::Commands(Box::new(menu.clone()))));
            menu.settling = false;
            assert!(!menu_settling(&MenuView::Commands(Box::new(menu))));
        }
        for width in [0, 2, 4, 6] {
            assert!(menu_settling(&MenuView::Top {
                cursor: 0,
                width: Some(width),
                full_width: 8
            }));
        }
        assert!(!menu_settling(&MenuView::Top {
            cursor: 0,
            width: None,
            full_width: 8
        }));
    }

    #[test]
    fn the_wrapping_main_options_take_the_short_way() {
        assert_eq!(toward_wrapping(0, 0, 3), Button::Speak);
        assert_eq!(toward_wrapping(2, 0, 3), Button::Down);
        assert_eq!(toward_wrapping(1, 0, 3), Button::Up);
        assert_eq!(toward_wrapping(0, 2, 3), Button::Up);
    }

    #[test]
    fn the_strip_takes_the_shorter_way_round_on_left_and_right() {
        assert_eq!(toward_strip(0, 0), Button::Speak);
        assert_eq!(toward_strip(0, 1), Button::Right);
        assert_eq!(toward_strip(0, 2), Button::Right);
        assert_eq!(toward_strip(0, 3), Button::Left);
        assert_eq!(toward_strip(0, 4), Button::Left);
        assert_eq!(toward_strip(4, 0), Button::Right);
    }

    #[test]
    fn a_paged_window_flips_pages_then_wraps_inside_the_page() {
        assert_eq!(toward_list(1, 6), Button::Right);
        assert_eq!(toward_list(6, 1), Button::Left);
        assert_eq!(toward_list(4, 7), Button::Up);
        assert_eq!(toward_list(5, 6), Button::Down);
        assert_eq!(toward_list(6, 6), Button::Speak);
    }

    #[test]
    fn recorded_battle_inputs_flip_pages_but_walk_rows_in_order() {
        assert_eq!(toward_list_row(1, 6), Button::Right);
        assert_eq!(toward_list_row(6, 1), Button::Left);
        assert_eq!(toward_list_row(4, 7), Button::Down);
        assert_eq!(toward_list_row(7, 4), Button::Up);
        assert_eq!(toward_list_row(6, 4), Button::Up);
        assert_eq!(toward_list_row(9, 9), Button::Speak);
    }

    #[test]
    fn a_paged_list_uses_the_page_rows_it_is_given() {
        assert_eq!(toward_paged_list_row(1, 8, 6), Button::Right);
        assert_eq!(toward_paged_list_row(8, 1, 6), Button::Left);
        assert_eq!(toward_paged_list_row(6, 9, 6), Button::Down);
        assert_eq!(toward_paged_list_row(9, 6, 6), Button::Up);
        assert_eq!(toward_paged_list_row(6, 6, 6), Button::Speak);
        assert_eq!(toward_paged_list_row(0, 5, 5), Button::Right);
        assert_eq!(toward_paged_list_row(5, 0, 5), Button::Left);
    }

    #[test]
    fn a_list_cursor_steps_one_row_toward_its_target() {
        assert_eq!(toward(0, 3), Button::Down);
        assert_eq!(toward(3, 1), Button::Up);
        assert_eq!(toward(2, 2), Button::Speak);
    }
}
