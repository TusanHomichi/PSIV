//! The ranch owner at Mile (#81) on the pack, on hand-built saves. Skips
//! without the local pack.

mod common;

use common::{Scenario, event_flag as flag};
use psiv_campaign::driver::Driver;
use psiv_core::Cell;
use psiv_runtime::Session;

const MILE: u16 = 0x01D;
const OWNER: usize = 0;

fn party_at(x: u16, y: u16, flags: &[u16]) -> Option<Session> {
    Scenario::new(MILE, x, y)
        .party(&[0, 1])
        .flags(flags)
        .build()
}

/// Whether a movement controller (a walker or a bespoke routine) runs him.
fn drives_owner(driver: &Driver) -> bool {
    let runtime = driver.runtime();
    runtime
        .bespoke_actors()
        .iter()
        .any(|a| a.npc_index() == OWNER)
        || runtime.wanderers().iter().any(|w| w.npc_index() == OWNER)
}

/// Tree 3 entry `$11`: `$19` (the guild's job) set reaches `$F6 $70`. He ends
/// at (`$110,$2D0`), the two blocks gone, and `$1A` is set. A fresh load with
/// `$1A` set places him there too, through `MapDataMan_RanchOwner`.
#[test]
fn the_owner_stands_aside_and_stays_there_on_a_reload() {
    let Some(session) = party_at(19, 48, &[0x19]) else {
        return;
    };
    let mut driver = Driver::new(session, None);
    let map = driver.runtime().map();
    assert_eq!(map.npcs()[OWNER].cell, Cell::new(19, 45));
    assert!(drives_owner(&driver), "the record's NPCType7 before $1A");
    assert!(map.npcs()[8].active && map.npcs()[9].active);
    driver.talk(OWNER).expect("he speaks");
    assert!(flag(&driver, 0x1A), "Event_RanchOwner");
    let map = driver.runtime().map();
    assert_eq!(map.npcs()[OWNER].cell, Cell::new(0x11, 0x2E));
    assert!(!map.npcs()[8].active && !map.npcs()[9].active);

    let Some(session) = party_at(19, 48, &[0x19, 0x1A]) else {
        return;
    };
    let mut driver = Driver::new(session, None);
    let map = driver.runtime().map();
    assert_eq!(map.npcs()[OWNER].cell, Cell::new(0x11, 0x2E));
    assert_eq!(map.npcs()[OWNER].id.0, 0x38);
    assert!(!map.npcs()[8].active && !map.npcs()[9].active);
    // `$38` is `NPCType1`, which stands: no `NPCType7` follow from the record.
    assert!(!drives_owner(&driver));
    driver.neutral(120).expect("the field runs");
    assert_eq!(
        driver.runtime().map().npcs()[OWNER].cell,
        Cell::new(0x11, 0x2E)
    );

    // Negative control: no job, no scene, and he stays.
    let Some(session) = party_at(19, 48, &[]) else {
        return;
    };
    let mut driver = Driver::new(session, None);
    driver.talk(OWNER).expect("he speaks");
    assert!(!flag(&driver, 0x1A));
    assert!(driver.runtime().map().npcs()[8].active);
}

/// With the worm dead (`$1B`) and `$1C` clear: `$F6 $72`.
#[test]
fn after_the_worm_he_thanks_the_party() {
    let Some(session) = party_at(17, 48, &[0x19, 0x1A, 0x1B]) else {
        return;
    };
    let mut driver = Driver::new(session, None);
    driver.talk(OWNER).expect("he speaks");
    assert!(flag(&driver, 0x1C), "Event_RanchOwnerAfterBattle");
}
