use super::*;
use crate::controls::default_sandbox_pack;
use psiv_data::{BattleFiles, GameData};
use psiv_runtime::{Pad, Session};

#[test]
fn the_visited_list_changes_pages_before_choosing_the_row() {
    for (from, to, button) in [
        (4, 5, Button::Right),
        (5, 4, Button::Left),
        (7, 9, Button::Down),
        (9, 8, Button::Up),
        (7, 7, Button::Speak),
        (6, 11, Button::Right),
    ] {
        assert_eq!(select_town(from, to), Action::Press(button));
    }
}

#[test]
fn browsing_and_cancelling_are_free_and_mile_must_be_present() {
    let pack = default_sandbox_pack();
    let data = GameData::load(&pack).unwrap();
    let mut session = Session::start(data)
        .with_battles(BattleFiles::load(&pack).unwrap())
        .field()
        .unwrap();
    session.frame(Pad::new(Button::Camp));
    for _ in 0..24 {
        session.frame(Pad::NEUTRAL);
    }
    let rt = session.runtime();
    let mut camp = session.camp_view().unwrap().clone();
    let mut caster = camp.snapshot.party[0].clone();
    caster.id = 0;
    caster.current_tp = 46;
    camp.snapshot.party.push(caster);
    let mut route = Journey::new(Way::Techniques);
    route.step = Step::Browse;
    camp.page = CampPage::TravelTowns;
    let input = |route: &mut Journey, view: &CampView| route.next(rt, Some(view));
    assert_eq!(
        input(&mut route, &camp).unwrap(),
        Some(Action::Record("ryuka-browse".into(), 20))
    );
    assert_eq!(
        input(&mut route, &camp).unwrap(),
        Some(Action::Press(Button::Cancel))
    );
    camp.page = CampPage::AbilityList;
    camp.snapshot.party[1].current_tp = 38;
    assert!(input(&mut route, &camp).is_err());
    camp.snapshot.party[1].current_tp = 46;
    assert_eq!(
        input(&mut route, &camp).unwrap(),
        Some(Action::Record("ryuka-cancelled".into(), 15))
    );
    assert!(input(&mut route, &camp).unwrap_err().contains("technique"));
    camp.page = CampPage::TravelTowns;
    assert!(input(&mut route, &camp).unwrap_err().contains("MILE"));
    let mut pipes = Journey::new(Way::Pipes);
    assert!(input(&mut pipes, &camp).unwrap_err().contains("inventory"));
    pipes.step = Step::Arrive;
    assert!(pipes.next(rt, None).unwrap_err().contains("location"));
}
