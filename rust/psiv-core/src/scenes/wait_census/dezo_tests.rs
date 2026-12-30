//! Helper-loop byte proofs and negative controls for `dezo_endgame.rs`'s
//! wait census (#470, #573).

use super::Claim::{Recorded, Wait, Within};
use super::Retail::{Facing, Main, Map, MoveStatic, Step};
use super::*;

/// The two fixed-frame helpers are what [`Retail::Step`] and
/// [`Retail::Facing`] say, read from the US bytes: `Event_StepObject`'s
/// loop (from past its two step stores) runs map updates and no object
/// update; `Event_UpdateObjFacing` reaches its `rts` through one
/// `VInt_Prepare` and neither update.
#[test]
fn the_shared_helpers_wait_as_their_rows_say() {
    let Some(rom) = rom() else {
        return;
    };
    let step = STEP_OBJECT as usize + 8;
    let end = loop_end(rom, step).expect("Event_StepObject's dbf");
    assert!(calls_in(rom, step, end, RUN_MAP_UPDATES));
    assert!(!calls_in(rom, step, end, UPDATE_OBJECTS));
    assert_eq!(calls(rom, step, end, VINT_PREPARE), 1);
    assert_eq!(rom[end..end + 2], [0x51, 0xCA], "dbf d2");

    let facing = UPDATE_OBJ_FACING as usize;
    let rts = (facing..facing + 0x100)
        .step_by(2)
        .find(|&p| rom[p..p + 2] == [0x4E, 0x75])
        .expect("Event_UpdateObjFacing's rts");
    assert_eq!(calls(rom, facing, rts, VINT_PREPARE), 1);
    assert!(!calls_in(rom, facing, rts, RUN_MAP_UPDATES));
    assert!(!calls_in(rom, facing, rts, UPDATE_OBJECTS));
    assert_eq!(loop_end(rom, facing), None, "no loop");

    let frames = VINT_LOOP as usize;
    let end = loop_end(rom, frames).expect("VInt_PrepareLoop's dbf");
    assert_eq!(calls(rom, frames, end, VINT_PREPARE), 1);
    assert!(!calls_in(rom, frames, end, RUN_MAP_UPDATES));
    assert!(!calls_in(rom, frames, end, UPDATE_OBJECTS));
    assert_eq!(rom[end..end + 2], [0x51, 0xC8], "dbf d0");
    assert_eq!(rom[end + 4..end + 6], [0x4E, 0x75], "rts");

    // `Event_MoveObjectStatic` (`$05AA46`): writes `dest_x_pos`/`dest_y_pos`
    // (`$38`/`$3A`), runs a do-while loop calling `Field_UpdateObjects`,
    // `RunMapUpdates`, and `VInt_Prepare` until `curr_x_pos`/`curr_y_pos`
    // (`$30`/`$34`) match (conditional `bne.s`, not a fixed `dbf`), then clears
    // `x_step_constant`/`y_step_constant` (`$20`/`$24`) before `rts`.
    let word_at = |at: usize| u16::from_be_bytes([rom[at], rom[at + 1]]);
    let mv = MOVE_OBJECT_STATIC as usize;
    assert_eq!(word_at(mv) & 0xFFF8, 0x3940, "move.w dN,disp(a4)");
    assert_eq!(word_at(mv + 2), 0x0038, "dest_x_pos");
    assert_eq!(word_at(mv + 4) & 0xFFF8, 0x3940, "move.w dN,disp(a4)");
    assert_eq!(word_at(mv + 6), 0x003A, "dest_y_pos");
    let body = mv + 8;
    let end = loop_end(rom, body).expect("Event_MoveObjectStatic's bne.s");
    assert_eq!(own_ticks(rom, body, end), None, "arrival-gated, not a dbf");
    assert_eq!(calls(rom, body, end, UPDATE_OBJECTS), 1);
    assert_eq!(calls(rom, body, end, RUN_MAP_UPDATES), 1);
    assert_eq!(calls(rom, body, end, VINT_PREPARE), 1);
    for (at, field_offset) in [(end - 10, 0x0030u16), (end - 4, 0x0034u16)] {
        assert_eq!(word_at(at) & 0xF1FF, 0xB06C, "cmp.w disp(a4),dN");
        assert_eq!(word_at(at + 2), field_offset);
        assert_eq!(rom[at + 4], 0x66, "bne.s");
        let branch_target = (at + 4) as isize + 2 + (rom[at + 5] as i8) as isize;
        assert_eq!(branch_target, body as isize, "bne.s loops back to body");
    }
    let rts = (end + 2..end + 0x20)
        .step_by(2)
        .find(|&p| word_at(p) == 0x4E75)
        .expect("Event_MoveObjectStatic's rts");
    assert_eq!(
        word_at(end + 2),
        0x7000,
        "moveq #0,d0 before clearing steps"
    );
    assert!(
        (end + 4..rts)
            .step_by(2)
            .any(|p| word_at(p) == 0x2940 && word_at(p + 2) == 0x0020),
        "clears x_step_constant ($20)"
    );
    assert!(
        (end + 4..rts)
            .step_by(2)
            .any(|p| word_at(p) == 0x2940 && word_at(p + 2) == 0x0024),
        "clears y_step_constant ($24)"
    );
}

/// The checks reject what they exist to catch: an omitted claim or call, a
/// wrong retail count, a recorded count without its defect, and policy
/// mismatches on `WaitMainUpdates` or `StepFieldObject`.
#[test]
fn the_checks_reject_an_omission_and_a_wrong_count() {
    let without = |keep: &dyn Fn(&Row) -> bool| -> Vec<Row> {
        ROWS.iter().copied().filter(|row| keep(row)).collect()
    };
    let strength = "Event_StrengthTowerTop";
    let refaze = "Event_ReFaze";

    let omitted = without(&|row| !(row.scene == strength && row.claim == Wait(1)));
    assert_eq!(
        claim_problems(&omitted),
        [format!("{strength} op 1: a Wait with 0 claims")]
    );

    // A synthetic `Recorded` row on `Event_ReFaze` op 11 (`ObjectAnimation`,
    // 63 frames) without a defect must be rejected.
    let mut unflagged = ROWS.to_vec();
    unflagged.push(row(refaze, Main(0x07_160C), Recorded(11)));
    assert_eq!(
        claim_problems(&unflagged),
        [format!(
            "{refaze} op 11: Recorded without the defect that adds the wait"
        )]
    );

    // A VInt-only palette loop (`loc_71636`) claimed by a map-updating `Wait`
    // without a defect must be rejected.
    let mut vint_as_wait = ROWS.to_vec();
    for row in &mut vint_as_wait {
        if row.scene == refaze && row.claim == Wait(14) {
            row.retail = own(0x07_1636, false, false);
        }
    }
    assert_eq!(
        claim_problems(&vint_as_wait),
        [format!(
            "{refaze} op 14: a Wait for a loop with no map updates, without a defect"
        )]
    );

    // `WaitMainUpdates` may not claim a `DoMapUpdateLoop` wait without a defect.
    let mut wrong_policy = ROWS.to_vec();
    for row in &mut wrong_policy {
        if row.scene == strength && row.claim == Wait(1) {
            row.retail = Map(0x07_0E60);
        }
    }
    assert_eq!(
        claim_problems(&wrong_policy),
        [format!(
            "{strength} op 1: WaitMainUpdates for a loop without object and map updates"
        )]
    );

    // A `Step` row claimed `Within` a non-step op (e.g. `WaitMainUpdates`) fails.
    let mut non_step = ROWS.to_vec();
    for row in &mut non_step {
        if row.scene == strength && row.claim == Within(18) {
            row.claim = Within(20);
        }
    }
    assert_eq!(
        claim_problems(&non_step),
        [
            format!(
                "{strength} op 20: Within names an op that waits no loop, Some(WaitMainUpdates(20))"
            ),
            format!("{strength} op 20: Step claimed Within non-step op Some(WaitMainUpdates(20))"),
        ]
    );

    // A `MoveStatic` row claimed `Within` a non-static-move op (e.g. `SetActorDest`
    // or a fixed `Wait`) fails.
    let reunion = "Cutscene_Reunion";
    let mut non_static = ROWS.to_vec();
    for row in &mut non_static {
        if row.scene == reunion && row.retail == MoveStatic(0x07_8AAA) {
            row.claim = Within(1);
        }
    }
    assert_eq!(
        claim_problems(&non_static),
        [format!(
            "{reunion} op 1: MoveStatic claimed Within non-static-move op Some(SetActorDest {{ actor: Npc(0), x: 480, y: 432 }})"
        )]
    );

    let Some(rom) = rom() else {
        return;
    };
    // `Wait(1)` (60 frames) moved to the 15-frame call after it,
    // a synthetic `Recorded(11)` (63) pointed at the 39-frame call, and
    // `Step(0x07_0F44)` (8) moved to `Event_AngerTowerAlys`'s 16-frame step.
    let mut miscounted = ROWS.to_vec();
    for row in &mut miscounted {
        if row.scene == strength && row.claim == Wait(1) {
            row.retail = Main(0x07_0E7C);
        }
        if row.scene == strength && row.claim == Within(18) {
            row.retail = Step(0x07_1502);
        }
        if row.scene == "Event_AngerTowerAlys" && row.claim == Within(2) {
            row.retail = Step(0x07_1502);
        }
    }
    miscounted.push(Row {
        defect: Some(DEZO),
        ..row(refaze, Main(0x07_0F04), Recorded(11))
    });
    assert_eq!(
        retail_problems(rom, &miscounted),
        [
            format!("{strength} $070E7C: claims 60 frames, the loop runs 15"),
            format!("{strength} $071502: claims 8 frames, the loop runs 16"),
            "Event_AngerTowerAlys $071502: claims 8 frames, the loop runs 16".to_owned(),
            format!("{refaze} $070F04: records 63 frames, the loop runs 39"),
        ]
    );

    for (scene, retail) in [
        (strength, Main(0x07_0F16)),
        (strength, Step(0x07_0F44)),
        ("Event_CourageTowerTop", Main(0x07_122A)),
        (refaze, Facing(0x07_1590)),
        (reunion, MoveStatic(0x07_8AAA)),
    ] {
        let omitted = without(&|row| !(row.scene == scene && row.retail == retail));
        assert_eq!(
            coverage_problems(rom, &omitted),
            [format!(
                "{scene} ${:06X}: {retail:?} has no row",
                retail_at(retail)
            )]
        );
    }

    // A `MoveStatic` row pointing at a non-`Event_MoveObjectStatic` call fails.
    let mut wrong_static_call = ROWS.to_vec();
    for row in &mut wrong_static_call {
        if row.scene == reunion && row.retail == MoveStatic(0x07_8AAA) {
            row.retail = MoveStatic(0x07_8AB2);
        }
    }
    assert_eq!(
        retail_problems(rom, &wrong_static_call),
        [format!("{reunion} $078AB2: not a jsr to $05AA46")]
    );

    // `Cutscene_ProfoundDarkness` `loc_78ECE` (`$078ED4`): `own_ticks` skips
    // `moveq #$10, d6` to verify `move.w #$257, d7` == 600 passes directly
    // against the US ROM, and rejects a mismatched loop length.
    let pd = "Cutscene_ProfoundDarkness";
    let pd_end = loop_end(rom, 0x07_8ED4).expect("loc_78ECE dbf");
    assert_eq!(own_ticks(rom, 0x07_8ED4, pd_end), Some(600));
    let mut wrong_pd = ROWS.to_vec();
    for row in &mut wrong_pd {
        if row.scene == pd && row.claim == Within(12) {
            row.retail = own(0x07_1636, false, false);
        }
    }
    assert_eq!(
        retail_problems(rom, &wrong_pd),
        [format!("{pd} $071636: claims 600 frames, the loop runs 64")]
    );
}
