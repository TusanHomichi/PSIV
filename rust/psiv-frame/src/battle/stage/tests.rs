use super::*;
use crate::battle::{attack::playback, party::test_party, setup::command_idle_fixture};

fn strip(colours: &[u8]) -> Sheet {
    let bytes = colours
        .iter()
        .flat_map(|&r| [r, 0, 0, if r == 0 { 0 } else { 255 }])
        .collect();
    Sheet::from_rgba(colours.len() as i32, 1, bytes).unwrap()
}

fn enemy(fighter: u8) -> Enemy {
    let mut entry = playback::entry();
    entry.origin_pixels = Some([1, -2]); // Cancel the test motion's first offset.
    let sheets = AttackSheets::load(&entry, |path| {
        Ok(match path {
            "1" => strip(&[40, 41, 42, 0]),
            "2" => strip(&[0, 0, 99, 0]),
            _ => strip(&[0; 4]),
        })
    })
    .unwrap();
    let body = EnemyBody::load(strip(&[fighter; 4]), None, 0, |_| unreachable!()).unwrap();
    Enemy {
        fighter: FighterId::new(fighter).unwrap(),
        id: 42,
        at: [135, 120],
        visible: true,
        body,
        sheets,
        attack: None,
    }
}

#[test]
fn attack_children_straddle_the_party_and_hide_with_their_parent() {
    let mut enemies = [enemy(6), enemy(7)];
    let (_, mut view) = command_idle_fixture(None);
    view.shown = Some(vec![1]);
    let mut party = test_party();
    party.select(&view, &view.fusion, Err).unwrap();
    let row = |enemies: &[Enemy]| {
        let mut target = Surface::default();
        paint_sprites(&mut target, enemies, &party).unwrap();
        std::array::from_fn::<_, 4, _>(|x| target.pixels_mut()[120 * crate::WIDTH + 135 + x][0])
    };
    enemies[0].attack = Some(playback::view());
    // Low over both enemies, party over low, high over party, second
    // body over the first in the last column through two clear texels.
    assert_eq!(row(&enemies), [40, 10, 99, 7]);
    enemies[0].visible = false;
    assert_eq!(row(&enemies), [7, 10, 11, 7]);
    enemies[0].visible = true;
    enemies[0].attack = None;
    enemies[1].visible = false;
    assert_eq!(row(&enemies), [6, 10, 11, 6]);
}

#[test]
fn a_flash_only_tint_preserves_alpha_and_restores_the_original_body() {
    let mut actor = enemy(6);
    actor.body = EnemyBody::load(
        Sheet::from_rgba(2, 1, vec![35, 255, 128, 255, 210, 210, 210, 0]).unwrap(),
        None,
        0,
        |_| unreachable!(),
    )
    .unwrap();
    let mut attack = playback::view();
    attack.event.sprite_sheet_proven = false;
    actor.attack = Some(attack);
    let sample = |actor: &Enemy| {
        let mut target = Surface::default();
        paint_sprites(
            &mut target,
            std::slice::from_ref(actor),
            &PartyPlane::default(),
        )
        .unwrap();
        let i = 120 * crate::WIDTH + 135;
        [target.pixels_mut()[i], target.pixels_mut()[i + 1]]
    };
    assert_eq!(sample(&actor), [[35, 224, 112, 255], [0; 4]]);
    actor.attack = None;
    assert_eq!(sample(&actor), [[35, 255, 128, 255], [0; 4]]);
}

#[test]
fn a_record_change_requires_the_new_position_and_preserves_fighter_identity() {
    let (_, mut view) = command_idle_fixture(None);
    let id = FighterId::new(6).unwrap();
    let first = &mut view.enemies[0];
    assert_eq!(first.fighter, 6);
    first.enemy_id = 77;
    first.position = None;
    first.visible = false;
    view.attacks = vec![playback::view()];
    let cue = enemy_cue(&view, id, 42);
    assert_eq!(cue.replacement, None);
    assert_eq!(cue.visible, Some(false));
    assert_eq!(cue.attack, view.attacks.first());
    view.enemies[0].position = Some(16);
    assert_eq!(enemy_cue(&view, id, 42).replacement, Some((77, 16)));
    assert_eq!(enemy_cue(&view, id, 77).replacement, None);
    let other = enemy_cue(&view, FighterId::new(9).unwrap(), 42);
    assert_eq!(
        (other.replacement, other.visible, other.attack),
        (None, None, None)
    );
}
