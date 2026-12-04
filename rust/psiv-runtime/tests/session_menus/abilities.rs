//! Ability list cursor-audio checks through ordinary pad input.

use super::*;

/// An empty ability list (`count == 0`) accepts no cursor step or pick, so it
/// writes no `$F2`/`$F3`.
#[test]
fn an_empty_ability_list_takes_no_cursor_or_pick_sound() {
    if !pack_present() {
        eprintln!("runtime pack not present; skipping");
        return;
    }
    let mut player = Player::new(FIELD, &chaz_alone(0));
    player.press(Button::Camp);
    player.press(Button::Down); // TECH
    player.press(Button::Down); // SKILL
    assert_eq!(player.session.camp_view().unwrap().root_selection, 2);
    player.press(Button::Speak);
    assert_eq!(camp_page(&player), CampPage::AbilityCharacters);
    player.press(Button::Speak); // Chaz
    assert_eq!(camp_page(&player), CampPage::AbilityList);
    assert!(
        player
            .session
            .camp_view()
            .unwrap()
            .ability_options
            .is_empty()
    );
    assert_eq!(player.press(Button::Down).sound, None, "step down");
    assert_eq!(player.press(Button::Up).sound, None, "step up");
    assert_eq!(player.press(Button::Speak).sound, None, "pick");
}
