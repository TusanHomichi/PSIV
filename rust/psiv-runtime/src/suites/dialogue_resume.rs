//! Scene dialogue returns to actor staging and waits for each resumed chunk.
use crate::{Runtime, RuntimeEvent};
use psiv_core::{CharId, Flag, GameState, Input, RetailLocation, RetailSave, StepFrames};
use std::path::Path;

#[test]
fn after_igglanova_waits_for_both_resumed_chunks_before_releasing_the_field() {
    let Some(data) = crate::test_pack::try_game_data("manifest.json") else {
        return;
    };
    let mut game = GameState::new();
    game.set_party([
        Some(CharId(1)),
        Some(CharId(0)),
        Some(CharId(2)),
        None,
        None,
    ]);
    // This fixture starts after victory, at the actual staging coordinates.
    game.set(Flag::event(7)).unwrap();
    game.set(Flag::event(11)).unwrap();
    game.set(Flag::event(13)).unwrap();
    game.set(Flag::event(14)).unwrap();
    let mut rt = Runtime::from_save(
        data,
        RetailSave {
            snapshot: game.snapshot(),
            location: RetailLocation {
                world_index: 0,
                map_index_2: 0,
                map_index: 0x17,
                char_x: 256,
                char_y: 288,
            },
        },
        StepFrames::default(),
    )
    .unwrap();
    if let Some(dir) = std::env::var_os("PSIV_DIALOGUE_SMOKE_SAVE_DIR") {
        rt.save_slot(Path::new(&dir), 0).unwrap();
        if let Some(shots) = std::env::var_os("PSIV_DIALOGUE_SHOTS") {
            write_dialogue_schedule(Path::new(&shots)).unwrap();
        }
    }
    assert!(rt.start_event(0x25));
    let mut opened = false;
    for _ in 0..100 {
        if rt
            .tick(Input::Neutral)
            .iter()
            .any(|e| matches!(e, RuntimeEvent::SceneDialogue { entry: 18 }))
        {
            opened = true;
            break;
        }
    }
    assert!(opened, "initial scene dialogue must be presented");
    for resume in 0..2 {
        rt.dialogue_closed();
        let mut saw_resume = false;
        for _ in 0..2000 {
            let events = rt.tick(Input::Neutral);
            assert!(
                !events
                    .iter()
                    .any(|e| matches!(e, RuntimeEvent::SceneFaulted { .. }))
            );
            if events
                .iter()
                .any(|e| matches!(e, RuntimeEvent::SceneDialogueResume))
            {
                saw_resume = true;
                break;
            }
        }
        assert!(saw_resume, "resume {resume} was never presented");
        let slot = if resume == 0 { 1 } else { 2 };
        let staged = rt.scene_party_actor(slot).unwrap().clone();
        for _ in 0..100 {
            let events = rt.tick(Input::Neutral);
            assert!(!events.iter().any(|e| matches!(
                e,
                RuntimeEvent::SceneDialogueResume | RuntimeEvent::SceneEnded
            )));
            assert!(rt.scene_active());
            assert!(!rt.game().is_set(Flag::event(15)));
            assert_eq!(rt.scene_party_actor(slot).unwrap(), &staged);
        }
    }
    rt.dialogue_closed();
    for _ in 0..2000 {
        rt.tick(Input::Neutral);
        if !rt.scene_active() {
            break;
        }
    }
    assert!(!rt.scene_active());
    assert!(rt.game().is_set(Flag::event(15)));
    assert_eq!(rt.game().party_members(), [CharId(1), CharId(0), CharId(2)]);
}

// The retired dialogue observer recorded the viewport at these shell ticks.
// The shared schedule also records state and never drives a page advance.
fn write_dialogue_schedule(dir: &Path) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind, Write};

    let dir = dir.canonicalize()?;
    if dir.read_dir()?.next().transpose()?.is_some() {
        return Err(Error::new(
            ErrorKind::AlreadyExists,
            "capture directory must be empty",
        ));
    }
    let name = |tick, ext| {
        dir.join(format!("page-{tick:04}.{ext}"))
            .into_os_string()
            .into_string()
            .map_err(|_| Error::new(ErrorKind::InvalidInput, "capture path is not UTF-8"))
    };
    let mut entries = Vec::new();
    for tick in [210, 450, 620, 1000, 1500, 2500, 3600] {
        let shot = name(tick, "png")?;
        let state = name(tick, "json")?;
        entries.push(psiv_data::capture::ShotScheduleEntry {
            tick,
            shot,
            state: Some(state),
        });
    }
    let bytes = serde_json::to_vec_pretty(&entries)?;
    std::fs::File::create_new(dir.join("schedule.json"))?.write_all(&bytes)
}

#[test]
fn dialogue_schedule_preserves_each_page_and_refuses_existing_evidence() {
    use std::io::ErrorKind;

    let scratch = psiv_testkit::scratch_dir("dialogue schedule");
    let dir = scratch.path().canonicalize().unwrap();
    let schedule = dir.join("schedule.json");
    let collision = dir.join("page-3600.json");
    std::fs::write(&collision, b"preserve").unwrap();
    assert_eq!(
        write_dialogue_schedule(&dir).unwrap_err().kind(),
        ErrorKind::AlreadyExists
    );
    assert!(!schedule.exists());
    assert_eq!(std::fs::read(&collision).unwrap(), b"preserve");
    std::fs::remove_file(collision).unwrap();

    write_dialogue_schedule(&dir).unwrap();
    let bytes = std::fs::read(&schedule).unwrap();
    let entries: Vec<psiv_data::capture::ShotScheduleEntry> =
        serde_json::from_slice(&bytes).unwrap();
    let expected = ["0210", "0450", "0620", "1000", "1500", "2500", "3600"];
    assert_eq!(entries.len(), expected.len());
    for (entry, label) in entries.iter().zip(expected) {
        assert_eq!(entry.tick, label.parse::<u64>().unwrap());
        assert_eq!(
            Path::new(&entry.shot),
            dir.join(format!("page-{label}.png"))
        );
        assert_eq!(
            Path::new(entry.state.as_deref().unwrap()),
            dir.join(format!("page-{label}.json"))
        );
    }
    assert_eq!(
        write_dialogue_schedule(&dir).unwrap_err().kind(),
        ErrorKind::AlreadyExists
    );
    assert_eq!(std::fs::read(schedule).unwrap(), bytes);
}
