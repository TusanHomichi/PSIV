//! Every `(enemy, ability)` pair the pack's records can roll, held against the
//! enemy-turn dispatch (`psiv_core::battle::dispatch_owner`).
//!
//! An enemy record names eight regular ability ids and four conditional ones
//! (`EnemyAttack`'s roll, `ps4.asm:19146-19154`, and the instruction block's
//! replacements, `ps4.asm:19157-19168`). The ledger
//! (`docs/battle/ENEMY_ABILITIES.md`) keeps one status per *ability*, which
//! cannot show a carrier the dispatch does not route while another carrier of
//! the same ability is routed; this census is per pair, over every record in
//! the pack. A conditional slot whose arm is `EnemyAI_Nothing` (`$00` or `$13`,
//! `ps4.asm:19389`, a bare `rts`) never writes its ability, so it is not a
//! pair any turn can run (140 Zio2's `$53` NIGHTMARE is the one such slot).

use psiv_core::battle::{EnemyAiCondition, dispatch_owner};
use std::collections::BTreeSet;

#[test]
fn every_rollable_pair_has_a_resolver() {
    let Some(files) = crate::test_pack::try_battle_files("manifest.json") else {
        return;
    };
    let data = crate::battle_data(files).expect("the battle bridge");
    let mut unrouted = BTreeSet::new();
    let mut pairs = 0;
    for entry in &files.enemies.enemies {
        let record = data.enemy(entry.id).expect("bridged enemy");
        let conditional = record
            .condition_ids
            .iter()
            .zip(record.conditional_abilities.iter())
            .filter(|(condition, _)| {
                EnemyAiCondition::from_id(**condition) != Some(EnemyAiCondition::Nothing)
            })
            .map(|(_, ability)| *ability);
        let rollable: BTreeSet<u8> = record
            .regular_abilities
            .iter()
            .copied()
            .chain(conditional)
            .filter(|ability| *ability != 0)
            .collect();
        for ability in rollable {
            pairs += 1;
            if dispatch_owner(&data, record.id, ability).is_none() {
                unrouted.insert((record.id, ability));
            }
        }
    }
    let open: Vec<String> = unrouted
        .iter()
        .map(|(e, a)| {
            format!(
                "({e}, 0x{a:02X}) {} {}",
                data.enemy(*e).map_or("?", |r| r.name.as_str()),
                data.enemy_skill(*a).map_or("?", |s| s.name.as_str())
            )
        })
        .collect();
    assert!(pairs > 0, "the pack's records name no ability");
    assert!(open.is_empty(), "pairs no resolver runs: {open:#?}");
}
