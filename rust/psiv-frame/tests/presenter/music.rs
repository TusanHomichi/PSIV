use super::*;

#[test]
fn scene_music_retention_resets_after_scene_end_and_field_reload_does_not_double_restore() {
    let (_overlay, _assets, session, _renderer, mut state) = sandbox_setup(false, BTreeMap::new());

    let retained = state.observe_events(
        &session,
        &[RuntimeEvent::SceneMusicRetained, RuntimeEvent::SceneEnded],
    );
    assert_eq!(retained.audio, vec![HostAudio::SceneMusicRetained]);

    let next_unretained = state.observe_events(&session, &[RuntimeEvent::SceneEnded]);
    assert_eq!(
        next_unretained.audio,
        vec![HostAudio::RestoreSceneMusic(MusicRestore::Play(0x81))]
    );

    let reload_retained = state.observe_events(
        &session,
        &[
            RuntimeEvent::SceneMusicRetained,
            RuntimeEvent::ScenePresentation {
                op: SceneOp::Presentation(PresentationOp::FieldReload { setup: 0, fade: 0 }),
                panel_dialogue_mode: false,
            },
            RuntimeEvent::SceneEnded,
        ],
    );
    assert_eq!(reload_retained.audio, vec![HostAudio::SceneMusicRetained]);

    let reload_unretained = state.observe_events(
        &session,
        &[
            RuntimeEvent::ScenePresentation {
                op: SceneOp::Presentation(PresentationOp::FieldReload { setup: 0, fade: 0 }),
                panel_dialogue_mode: false,
            },
            RuntimeEvent::SceneEnded,
        ],
    );
    assert_eq!(
        reload_unretained.audio,
        vec![HostAudio::RestoreSceneMusic(MusicRestore::Play(0x81))]
    );
}

#[test]
fn field_entry_and_reload_choose_map_music_before_the_host_draws() {
    let (overlay, _, session, _, mut state) = sandbox_setup(false, BTreeMap::new());
    let initial = state.enter_field(&session);
    assert_eq!(initial.audio, [HostAudio::PlayMapMusic(0x81)]);
    let reloaded = state.reload_pack(&session, false, &overlay, Stage::default());
    assert_eq!(reloaded.audio, [HostAudio::PlayMapMusic(0x81)]);
}

fn accept_title(
    session: &mut Session,
    assets: &SandboxPictures,
    state: &mut PresentationState,
) -> psiv_frame::presenter::HostEffects {
    assert!(session.title().is_some());
    let boot = state.enter_field(session);
    assert_eq!(boot.audio, [HostAudio::PlayMapMusic(0x81)]);
    for tick in 0..1800 {
        let pad = if tick % 2 == 0 {
            Pad::new(Button::Speak)
        } else {
            Pad::NEUTRAL
        };
        let effects = state.step(session, pad, assets);
        if effects.title_entered.is_some() {
            return effects;
        }
    }
    panic!("sandbox title did not open the field");
}

#[test]
fn direct_start_selects_map_music_at_the_title_handoff() {
    let (_, assets, mut session, _, mut state) = sandbox_setup(false, BTreeMap::new());
    session.start_title();
    let effects = accept_title(&mut session, &assets, &mut state);
    assert_eq!(
        effects.title_entered,
        Some(psiv_runtime::TitleEntry::StartedDirectly)
    );
    assert_eq!(
        effects.audio,
        [HostAudio::TitleSound(0xF3), HostAudio::PlayMapMusic(0x81)]
    );
    assert_eq!(session.runtime().saved_sound_index(), 0);
    let restored = state.observe_events(&session, &[RuntimeEvent::SceneEnded]);
    assert_eq!(
        restored.audio,
        [HostAudio::RestoreSceneMusic(MusicRestore::Keep)]
    );
}

#[test]
fn continue_requests_the_loaded_track_after_the_slot_sound() {
    let saves = psiv_testkit::scratch_dir("presenter-music-continue");
    let (overlay, assets, mut writer, _, mut state) = sandbox_setup(true, BTreeMap::new());
    writer.set_save_store(psiv_runtime::SaveStore::new(saves.path()));
    writer.save_slot(0).expect("write the sandbox slot");
    let mut session = Session::start(GameData::load(&psiv_testkit::sandbox_pack()).unwrap())
        .with_saves(psiv_runtime::SaveStore::new(saves.path()))
        .power_on()
        .unwrap();
    let reload = state.reload_pack(&session, true, &overlay, Stage::default());
    assert!(reload.audio.is_empty());
    let effects = accept_title(&mut session, &assets, &mut state);
    assert_eq!(
        effects.title_entered,
        Some(psiv_runtime::TitleEntry::Continued { slot: 0 })
    );
    assert_eq!(
        effects.audio,
        [HostAudio::TitleSound(0xF3), HostAudio::PlayMapMusic(0x81)]
    );
}

#[test]
fn dismount_only_requests_a_nonzero_enabled_track_when_the_scene_leaves_music_alone() {
    for (enabled, id) in [(true, 0x85), (false, 0x85), (true, 0)] {
        let pack = psiv_testkit::scratch_dir("presenter-map-music");
        copy_dir(&psiv_testkit::sandbox_pack(), pack.path());
        let path = pack.join("maps/010_SandboxTown.json");
        let mut map: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        map["music"]["changes_music"] = json!(enabled);
        map["music"]["id"] = json!(id);
        std::fs::write(&path, serde_json::to_vec(&map).unwrap()).unwrap();
        let session = Session::start(GameData::load(&pack).unwrap())
            .field()
            .unwrap();
        let mut state = PresentationState::default();
        let expected = if enabled && id != 0 {
            vec![HostAudio::PlayMapMusic(id)]
        } else {
            vec![]
        };
        assert_eq!(state.enter_field(&session).audio, expected);
        for (index, scene_sets_music) in [(0, false), (0, true), (1, false)] {
            let frame = state.observe_events(
                &session,
                &[RuntimeEvent::VehicleChanged {
                    index,
                    scene_sets_music,
                }],
            );
            if index == 0 && !scene_sets_music {
                assert_eq!(frame.audio, expected);
            } else {
                assert!(frame.audio.is_empty());
            }
        }
    }
}

#[test]
fn a_failed_opening_is_distinct_from_a_deliberate_direct_entry() {
    let pack = psiv_testkit::scratch_dir("presenter-missing-event");
    copy_dir(&psiv_testkit::sandbox_pack(), pack.path());
    let path = pack.join("game_start.json");
    let mut start: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    start["title_handoff"]["event_index"]["value"] = json!(0x7fff);
    std::fs::write(&path, serde_json::to_vec(&start).unwrap()).unwrap();
    let assets = SandboxPictures::new(PackOverlay::base(&pack));
    for direct in [false, true] {
        let mut session = Session::start(GameData::load(&pack).unwrap())
            .with_entry_override(direct.then_some((0x10, 0)))
            .power_on()
            .unwrap();
        let effects = accept_title(&mut session, &assets, &mut PresentationState::default());
        if direct {
            assert_eq!(
                effects.title_entered,
                Some(psiv_runtime::TitleEntry::StartedDirectly)
            );
            assert_eq!(
                effects.audio,
                [HostAudio::TitleSound(0xF3), HostAudio::PlayMapMusic(0x81)]
            );
        } else {
            assert_eq!(
                effects.title_entered,
                Some(psiv_runtime::TitleEntry::Started {
                    event_started: false
                })
            );
            assert_eq!(effects.audio, [HostAudio::TitleSound(0xF3)]);
        }
    }
}

#[test]
fn the_opening_scene_owns_the_music_after_start() {
    let pack = psiv_testkit::scratch_dir("presenter-music-opening");
    copy_dir(&psiv_testkit::sandbox_pack(), pack.path());
    let path = pack.join("game_start.json");
    let mut start: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    start["title_handoff"]["event_index"]["value"] = json!(0x9001);
    std::fs::write(&path, serde_json::to_vec(&start).unwrap()).unwrap();
    let script = parse_scene_script("scene 0x9001\nwait 10\nend\n").unwrap();
    let mut session = Session::start(GameData::load(&pack).unwrap())
        .with_mod_scenes(BTreeMap::from([(0x9001, script)]))
        .power_on()
        .unwrap();
    let assets = SandboxPictures::new(PackOverlay::base(&pack));
    let effects = accept_title(&mut session, &assets, &mut PresentationState::default());
    assert_eq!(
        effects.title_entered,
        Some(psiv_runtime::TitleEntry::Started {
            event_started: true
        })
    );
    assert!(session.runtime().scene_active() && effects.letterbox);
    assert_eq!(effects.audio, [HostAudio::TitleSound(0xF3)]);
}

#[test]
fn closing_a_battle_with_no_saved_track_keeps_the_current_music() {
    let (_, assets, mut session, _, mut state) = sandbox_setup(true, BTreeMap::new());
    session.start_title();
    let _ = accept_title(&mut session, &assets, &mut state);
    let frame = session.debug_battle(0);
    let start = state.observe_battle_frame(&assets, &session, frame);
    assert!(start.errors.is_empty(), "{:?}", start.errors);
    assert!(state.battle_active() && session.battle_active());
    session.abort_battle();
    assert_eq!(session.runtime().saved_sound_index(), 0);
    let close = state.step(&mut session, Pad::NEUTRAL, &assets);
    assert!(close.battle.closed);
    assert_eq!(
        close.audio,
        [HostAudio::RestorePostBattleMusic(MusicRestore::Keep)]
    );
    assert!(
        state
            .step(&mut session, Pad::NEUTRAL, &assets)
            .audio
            .is_empty()
    );
}
