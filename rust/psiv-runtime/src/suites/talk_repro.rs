use crate::{Runtime, RuntimeEvent};
use psiv_core::{Cell, Direction, Input, StepFrames};

#[test]
fn talking_to_an_aligned_npc_in_piata_works() {
    let Some(data) = crate::test_pack::try_game_data("manifest.json") else {
        return;
    };
    // NPC 5 sits at cell (28,22), cell-aligned. Stand below, face up, press.
    let mut rt = Runtime::new(
        data,
        0x010,
        Cell::new(28, 23),
        Direction::Up,
        StepFrames::default(),
    )
    .unwrap();
    let events = rt.tick(Input::Action);
    eprintln!("events: {events:?}");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, RuntimeEvent::Interact { .. })),
        "expected Interact, got {events:?}"
    );
}
