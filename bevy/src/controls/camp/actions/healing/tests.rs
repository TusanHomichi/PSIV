use super::*;
use crate::controls::default_sandbox_pack;
use psiv_data::{BattleFiles, GameData};
use psiv_runtime::{CampAbility, CampAbilityKind, Pad, Session};

fn sandbox_camp() -> CampView {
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
    let mut camp = session.camp_view().unwrap().clone();
    let base = camp.snapshot.party[0].clone();
    let member = |party_slot, id, current_hp, max_hp, current_tp, status| {
        let mut ch = base.clone();
        ch.party_slot = party_slot;
        ch.id = id;
        ch.current_hp = current_hp;
        ch.max_hp = max_hp;
        ch.current_tp = current_tp;
        ch.max_tp = current_tp;
        ch.status = status;
        ch
    };
    camp.snapshot.party = vec![
        member(0, 0, 30, 50, 10, 0),
        member(1, 2, 40, 40, 20, 0),
        member(2, 6, 0, 60, 0, 0x40),
    ];
    camp
}

fn ability(kind: CampAbilityKind, id: u8, remaining: u16) -> CampAbility {
    CampAbility {
        kind,
        id,
        name: String::new(),
        cost: if kind == CampAbilityKind::Technique {
            3
        } else {
            1
        },
        remaining,
        targeting: 4,
        supported: true,
    }
}

fn assert_errs(healing: &mut Healing, base: &CampView, needle: &str, cases: &[fn(&mut CampView)]) {
    for &mutate in cases {
        let mut bad = base.clone();
        mutate(&mut bad);
        let err = healing.next(Some(&bad)).unwrap_err();
        assert!(err.contains(needle), "expected `{needle}` in `{err}`");
    }
}

#[test]
fn healing_refuses_bad_cancel_res_and_recover_states_and_accepts_valid_flow() {
    let mut camp = sandbox_camp();
    let mut healing = Healing::default();
    assert_eq!(
        healing.next(None).unwrap(),
        Some(Action::Press(Button::Camp))
    );

    // Initial party guard.
    assert_errs(
        &mut healing,
        &camp,
        "damaged Chaz",
        &[
            |v| v.snapshot.party[0].current_hp = 50,
            |v| v.snapshot.party[2].current_hp = 1,
            |v| v.snapshot.party[2].status = 0,
            |v| v.snapshot.party[1].id = 1,
        ],
    );
    assert_eq!(healing.next(Some(&camp)).unwrap(), Some(Action::Wait));

    // Navigate to RES target and cancel; refuse any party change on cancel.
    camp.page = CampPage::Root;
    camp.root_selection = 0;
    assert_eq!(
        healing.next(Some(&camp)).unwrap(),
        Some(Action::Press(Button::Down))
    );
    camp.page = CampPage::AbilityCharacters;
    camp.ability_character_selection = 0;
    assert_eq!(
        healing.next(Some(&camp)).unwrap(),
        Some(Action::Press(Button::Speak))
    );
    camp.page = CampPage::AbilityList;
    camp.ability_selection = 0;
    camp.ability_options.clear();
    assert_errs(&mut healing, &camp, "missing technique 24", &[|_| {}]);
    camp.ability_options = vec![ability(CampAbilityKind::Technique, RES, 10)];
    assert_eq!(
        healing.next(Some(&camp)).unwrap(),
        Some(Action::Press(Button::Speak))
    );
    camp.page = CampPage::AbilityTarget;
    assert_eq!(
        healing.next(Some(&camp)).unwrap(),
        Some(Action::Record("target-before-cancel".into(), 15))
    );
    assert_eq!(
        healing.next(Some(&camp)).unwrap(),
        Some(Action::Press(Button::Cancel))
    );
    camp.page = CampPage::AbilityList;
    assert_errs(
        &mut healing,
        &camp,
        "cancelling RES changed the party",
        &[
            |v| v.snapshot.party[0].current_tp = 7,
            |v| v.snapshot.party[0].current_hp = 35,
            |v| v.snapshot.party[2].status = 0,
        ],
    );
    assert_eq!(
        healing.next(Some(&camp)).unwrap(),
        Some(Action::Record("cancelled".into(), 15))
    );

    // Cast RES on Chaz; refuse wrong TP charge or no HP gain.
    assert_eq!(
        healing.next(Some(&camp)).unwrap(),
        Some(Action::Press(Button::Speak))
    );
    camp.page = CampPage::AbilityTarget;
    camp.target_selection = 0;
    assert_eq!(
        healing.next(Some(&camp)).unwrap(),
        Some(Action::Press(Button::Speak))
    );
    camp.page = CampPage::AbilityResult;
    camp.snapshot.party[0].current_hp = 45;
    camp.snapshot.party[0].current_tp = 7;
    assert_errs(
        &mut healing,
        &camp,
        "missing Chaz",
        &[|v| v.snapshot.party[0].id = 1],
    );
    assert_errs(
        &mut healing,
        &camp,
        "exactly 3 TP",
        &[
            |v| v.snapshot.party[0].current_hp = 30,
            |v| v.snapshot.party[0].current_tp = 10,
            |v| v.snapshot.party[0].current_tp = 8,
            |v| v.snapshot.party[0].current_tp = 6,
            |v| v.snapshot.party[0].current_tp = u16::MAX,
        ],
    );
    assert_eq!(
        healing.next(Some(&camp)).unwrap(),
        Some(Action::Record("res-used".into(), 15))
    );

    // Close to Root, then repair Demi with RECOVER; refuse still-broken Demi or wrong deduction.
    assert_eq!(
        healing.next(Some(&camp)).unwrap(),
        Some(Action::Press(Button::Cancel))
    );
    camp.page = CampPage::Root;
    assert_eq!(healing.next(Some(&camp)).unwrap(), Some(Action::Wait));
    camp.root_selection = 1;
    assert_eq!(
        healing.next(Some(&camp)).unwrap(),
        Some(Action::Press(Button::Down))
    );
    camp.page = CampPage::AbilityCharacters;
    camp.ability_character_selection = 2;
    assert_eq!(
        healing.next(Some(&camp)).unwrap(),
        Some(Action::Press(Button::Speak))
    );
    camp.page = CampPage::AbilityList;
    camp.ability_selection = 0;
    camp.ability_options = vec![ability(CampAbilityKind::Skill, RECOVER, 3)];
    assert_errs(
        &mut healing,
        &camp,
        "three uses",
        &[
            |v| v.ability_options[0].remaining = 2,
            |v| v.ability_options[0].id = 41,
        ],
    );
    assert_eq!(
        healing.next(Some(&camp)).unwrap(),
        Some(Action::Press(Button::Speak))
    );
    camp.page = CampPage::AbilityResult;
    camp.snapshot.party[2].current_hp = 60;
    camp.snapshot.party[2].status = 0;
    camp.ability_options[0].remaining = 2;
    assert_errs(
        &mut healing,
        &camp,
        "did not repair Demi",
        &[
            |v| v.snapshot.party[2].current_hp = 0,
            |v| v.snapshot.party[2].status = 0x40,
            |v| v.snapshot.party[2].id = 5,
            |v| v.ability_options[0].remaining = 3,
            |v| v.ability_options[0].remaining = 1,
            |v| v.ability_options[0].id = 41,
        ],
    );
    assert_eq!(
        healing.next(Some(&camp)).unwrap(),
        Some(Action::Record("recover-used".into(), 15))
    );

    // Return to Root and hand off to Save.
    assert_eq!(
        healing.next(Some(&camp)).unwrap(),
        Some(Action::Press(Button::Cancel))
    );
    camp.page = CampPage::Root;
    assert_eq!(healing.next(Some(&camp)).unwrap(), Some(Action::Wait));
    assert_eq!(healing.next(Some(&camp)).unwrap(), None);
}
