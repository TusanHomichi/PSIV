use super::SceneVisuals;

mod meeting;

/// $0748E8..$07492F: Pal_FadeIn separates the object creation and
/// destination write. The original slot 7 stays active through both.
#[test]
fn meeting_rika_holt_waits_then_walks_in_the_field_object_layer() {
    use psiv_core::{Direction, EventIndex, SceneOp, scene_for};
    use psiv_runtime::Activity;
    let ops = scene_for(EventIndex(0x8007)).unwrap().ops;
    let [load, create, SceneOp::FadeIn, walk, ..] = &ops[ops
        .iter()
        .position(|op| {
            matches!(
                op,
                SceneOp::LoadArt {
                    rom_addr: 0x1289FA,
                    tile: 0x4A5
                }
            )
        })
        .unwrap()..]
    else {
        panic!("Holt's art and object must precede the fade and the walk");
    };

    let mut visuals = SceneVisuals::default();
    visuals.observe_scene_op(load);
    visuals.observe_scene_op(create);
    visuals.tick(Some(Activity::Scene));
    assert!(
        visuals.has_active_temporary(7),
        "Holt expired before his walk"
    );
    let actor = &visuals.temporary_draws()[&7];
    assert_eq!((actor.object_id, actor.art_tile), (0x194, 0x4A5));
    assert_eq!(actor.destination, Some((0x1F0, 0xA0)));
    assert!(!actor.is_walking());

    visuals.observe_scene_op(walk);
    for tick in 0..=60 {
        let actor = &visuals.temporary_draws()[&7];
        assert!(visuals.has_active_temporary(7));
        assert_eq!(
            actor.destination,
            Some((0x1F0, 0xA0 + 2 * tick.min(40))),
            "tick {tick}"
        );
        assert_eq!(actor.is_walking(), tick < 40, "tick {tick}");
        if tick > 0 {
            assert_eq!(actor.walk_dir, Some(Direction::Down));
        }
        visuals.tick(Some(Activity::Scene));
    }
    visuals.reload_field_objects();
    assert!(!visuals.temporary_draws().contains_key(&7));
}

#[test]
fn field_object_keeps_its_identity_and_fractional_position_until_despawn() {
    let mut state = SceneVisuals::default();
    state.create_field_object(7, 0x188, 0x3A5, 480, 160);
    for _ in 0..500 {
        state.advance_objects();
    }
    assert_eq!(state.temporary_objects[&7].destination, Some((480, 160)));
    assert!(state.temporary_objects[&7].frames_left > 0);
    state.step_field_object(7, 0, 0x8000, 64);
    for _ in 0..63 {
        state.advance_objects();
    }
    assert_eq!(state.temporary_objects[&7].destination, Some((480, 191)));
    state.advance_objects();
    assert_eq!(state.temporary_objects[&7].destination, Some((480, 192)));
    for _ in 0..100 {
        state.advance_objects();
    }
    assert_eq!(state.temporary_objects[&7].destination, Some((480, 192)));
    assert_eq!(state.temporary_objects[&7].object_id, 0x188);
    state.step_field_object(7, -0x8000, 0, 1);
    state.advance_objects();
    assert_eq!(state.temporary_objects[&7].destination, Some((479, 192)));
    state.step_field_object(7, 0x8000, 0, 1);
    state.advance_objects();
    assert_eq!(
        state.temporary_objects[&7].destination,
        Some((480, 192)),
        "successive calls preserve the fraction"
    );
    state.despawn_objects(0, 7);
    assert_eq!(state.temporary_objects.len(), 1);
    state.despawn_objects(7, 1);
    assert!(state.temporary_objects.is_empty());
}

#[test]
fn every_scene_dialogue_tree_resolves_from_the_original_pack() {
    let Some(pack) = psiv_testkit::runtime_pack("manifest.json") else {
        return;
    };
    let set = psiv_data::DialogueSet::load(&pack).expect("original dialogue pack");
    let mut state = SceneVisuals::default();
    state.configure_dialogue_trees(&set);
    assert_eq!(state.dialogue_trees.len(), 43);
    assert_eq!(state.scene_dialogue_tree(4), Some(4));
    for scene in psiv_core::SCENES {
        for op in scene.ops {
            if let psiv_core::SceneOp::SetDialogueTree(rom_addr) = op {
                state.current_dialogue_tree = Some(*rom_addr);
                assert!(
                    state.scene_dialogue_tree(4).is_some(),
                    "{}: {rom_addr:#x}",
                    scene.name
                );
            }
        }
    }
    // Alshline explicitly switches away from Zema's map tree. Its first
    // conversation pauses and resumes; the map-tree entries are empty.
    state.current_dialogue_tree = Some(0x1E0BA0);
    assert_eq!(state.scene_dialogue_tree(4), Some(3));
    for entry in [0x67, 0x68, 0x69] {
        assert!(!set.entry(3, entry).unwrap().text.is_empty());
        assert!(set.entry(4, entry).unwrap().text.is_empty());
    }
    state.current_dialogue_tree = Some(0x123456);
    assert_eq!(
        state.scene_dialogue_tree(4),
        None,
        "unknown addresses must not silently use town text"
    );
    state.reset_scene();
    assert_eq!(state.scene_dialogue_tree(4), Some(4));
    assert_eq!(
        state.dialogue_trees.len(),
        43,
        "scene reset retains pack metadata"
    );
}

#[test]
fn the_panel_byte_hides_sprites_only_in_a_scene_and_a_blank_vram_hides_them_too() {
    let mut state = SceneVisuals::default();
    let cutscene = Some(psiv_core::EventIndex(0x8005));
    assert!(state.sprites_visible(cutscene, false));
    assert!(!state.sprites_visible(cutscene, true));
    assert!(state.sprites_visible(None, true));
    state.set_vram_blanked(true);
    assert!(!state.sprites_visible(cutscene, false));
    state.set_vram_blanked(false);
    assert!(state.sprites_visible(cutscene, false));
}

/// `FieldObj_GetAutoInput`'s order: the X gap closes first, then Y, two
/// pixels a frame, and the object stays where it stops.
#[test]
fn a_walking_object_closes_x_then_y_at_two_pixels_a_frame() {
    let mut state = SceneVisuals::default();
    state.create_field_object(1, 0x344, 0x3BA, 0x160, 0x190);
    state.walk_object(1, 0x220, 0x210, false);
    for _ in 0..96 {
        state.advance_objects();
    }
    assert_eq!(
        state.temporary_objects[&1].destination,
        Some((0x220, 0x190))
    );
    state.advance_objects();
    assert_eq!(
        state.temporary_objects[&1].destination,
        Some((0x220, 0x192))
    );
    for _ in 0..63 {
        state.advance_objects();
    }
    assert_eq!(
        state.temporary_objects[&1].destination,
        Some((0x220, 0x210))
    );
    for _ in 0..10 {
        state.advance_objects();
    }
    assert_eq!(
        state.temporary_objects[&1].destination,
        Some((0x220, 0x210))
    );
}

/// Under `Char_Move_Flags` bit 1 the Y gap closes first: Monsen's second
/// villager leaves `($2E0,$230)` up a cell before it walks left to
/// `($230,$220)`, and stays there.
#[test]
fn a_walking_object_closes_y_then_x_when_bit_1_is_set() {
    let mut state = SceneVisuals::default();
    state.create_field_object(9, 0x194, 0x3E3, 0x2E0, 0x230);
    state.walk_object(9, 0x230, 0x220, true);
    for _ in 0..8 {
        state.advance_objects();
    }
    assert_eq!(
        state.temporary_objects[&9].destination,
        Some((0x2E0, 0x220))
    );
    state.advance_objects();
    assert_eq!(
        state.temporary_objects[&9].destination,
        Some((0x2DE, 0x220))
    );
    for _ in 0..87 {
        state.advance_objects();
    }
    assert_eq!(
        state.temporary_objects[&9].destination,
        Some((0x230, 0x220))
    );
    for _ in 0..10 {
        state.advance_objects();
    }
    assert_eq!(
        state.temporary_objects[&9].destination,
        Some((0x230, 0x220))
    );
}

/// A Y-first walk with no Y gap is an X walk.
#[test]
fn a_y_first_walk_on_one_row_closes_x() {
    let mut state = SceneVisuals::default();
    state.create_field_object(10, 0x194, 0x42B, 0x310, 0x210);
    state.walk_object(10, 0x3D0, 0x210, true);
    state.advance_objects();
    assert_eq!(
        state.temporary_objects[&10].destination,
        Some((0x312, 0x210))
    );
}

#[test]
fn reset_scene_retains_persistent_field_objects_and_loaded_art_until_reload() {
    let mut state = SceneVisuals::default();
    state.load_art(0x14A1CC, 0x372);
    state.object_animation(4, 0x214, 0x179, 20);
    state.create_field_object(1, 0x35C, 0x3BA, 0x220, 0x210);
    state.set_object_facing_word(1, 0x10);
    assert_eq!(state.temporary_objects[&1].facing_word, Some(0x10));

    state.reset_scene();
    assert!(!state.temporary_objects.contains_key(&4));
    assert!(state.temporary_objects.contains_key(&1));
    assert!(state.art_loaded(0x14A1CC, 0x372));

    // Replacing the routine clears any earlier facing_word override.
    state.create_field_object(1, 0x35C, 0x3BA, 0x220, 0x210);
    assert_eq!(state.temporary_objects[&1].facing_word, None);

    state.reload_field_objects();
    assert!(state.temporary_objects.is_empty());
    assert!(!state.art_loaded(0x14A1CC, 0x372));
}

#[test]
fn completed_walk_retains_last_facing_for_idle_pose() {
    let mut state = SceneVisuals::default();
    state.create_field_object(9, 0x194, 0x202, 0x3E0, 0x130);
    state.walk_object(9, 0x3E0, 0x120, false);
    for _ in 0..7 {
        state.advance_objects();
        assert!(state.temporary_objects[&9].is_walking());
        assert_eq!(
            state.temporary_objects[&9].walk_dir,
            Some(psiv_core::Direction::Up)
        );
    }
    state.advance_objects();
    assert_eq!(
        state.temporary_objects[&9].destination,
        Some((0x3E0, 0x120))
    );
    assert!(!state.temporary_objects[&9].is_walking());
    assert_eq!(
        state.temporary_objects[&9].walk_dir,
        Some(psiv_core::Direction::Up)
    );
}

#[test]
fn spawn_cast_object_follows_cast_until_despawn_and_rewritten_starts_track_identity() {
    use std::collections::BTreeSet;

    let mut state = SceneVisuals::default();
    state.spawn_cast_object(2, 0x368, 0x342);
    let obj = state.temporary_objects[&2];
    assert_eq!((obj.object_id, obj.art_tile), (0x368, 0x342));
    assert_eq!(obj.destination, None);
    assert!(obj.persistent);
    state.reset_scene();
    assert!(state.temporary_objects.contains_key(&2));
    state.despawn_objects(2, 1);
    assert!(!state.temporary_objects.contains_key(&2));

    let empty = BTreeSet::new();
    state.sync_rewritten_starts(&[(9, 0x180, 0x372)], &empty, 100);
    assert_eq!(state.rewritten_start(9), Some(100));
    assert_eq!(state.rewritten_start_for(9, 0x180, 0x372), Some(100));
    assert_eq!(state.rewritten_start_for(9, 0x34C, 0x372), None);
    assert_eq!(state.rewritten_start_for(9, 0x180, 0x24D), None);

    // Subsequent observations of the same identity keep the original start.
    state.sync_rewritten_starts(&[(9, 0x180, 0x372)], &empty, 145);
    assert_eq!(state.rewritten_start(9), Some(100));

    // Shadowing by a temporary object with the same live identity keeps the start.
    let shadowed = BTreeSet::from([(9, 0x180, 0x372)]);
    state.sync_rewritten_starts(&[], &shadowed, 160);
    assert_eq!(state.rewritten_start(9), Some(100));

    // SceneEnded preserves rewritten starts; SetArtTile to another tile clears it.
    state.reset_scene();
    assert_eq!(state.rewritten_start(9), Some(100));
    state.set_npc_art_tile(9, 0x24D);
    assert_eq!(state.rewritten_start(9), None);

    // Re-entry latches at the new tick, despawn clears, reload clears.
    state.sync_rewritten_starts(&[(9, 0x180, 0x24D)], &empty, 180);
    assert_eq!(state.rewritten_start(9), Some(180));
    state.despawn_objects(9, 1);
    assert_eq!(state.rewritten_start(9), None);

    state.sync_rewritten_starts(&[(9, 0x180, 0x24D)], &empty, 190);
    assert_eq!(state.rewritten_start(9), Some(190));
    state.reload_field_objects();
    assert_eq!(state.rewritten_start(9), None);
    state.sync_rewritten_starts(&[(9, 0x180, 0x24D)], &empty, 200);
    assert_eq!(state.rewritten_start(9), Some(200));
}

#[test]
fn observe_event_tracks_creations_invisible_spawns_despawns_reloads_and_resets() {
    use psiv_core::{ActorRef, CharId, ObjectOp, PresentationOp, SceneOp};
    use psiv_runtime::RuntimeEvent;

    let mut state = SceneVisuals::default();
    let present = |op| RuntimeEvent::ScenePresentation {
        op,
        panel_dialogue_mode: false,
    };

    state.observe_event(
        &present(SceneOp::ObjectAnimation {
            slot: 3,
            object_id: 0x214,
            art_tile: 0x179,
            frames: 1,
        }),
        false,
    );
    assert!(state.has_active_temporary(3));
    assert!(!state.temporary_draws()[&3].is_persistent());
    assert_eq!(state.scene_creations_seen(), 0);
    assert_eq!(state.temporary_ops_seen(), 1);
    state.advance_objects();
    assert!(!state.has_active_temporary(3));

    state.observe_event(
        &present(SceneOp::CreateFieldObject {
            slot: 1,
            object_id: 0x35C,
            art_tile: 0x3BA,
            x: 64,
            y: 80,
        }),
        false,
    );
    state.observe_event(
        &present(SceneOp::Object(ObjectOp::Spawn {
            slot: 10,
            routine: 0,
            art_tile: 0,
            x: 32,
            y: 32,
            solid: true,
        })),
        false,
    );
    state.observe_event(
        &present(SceneOp::SetArtTile {
            actor: ActorRef::Npc(0),
            tile: 0x372,
        }),
        false,
    );
    state.observe_event(
        &present(SceneOp::Presentation(PresentationOp::SetCharacterVisible {
            who: CharId(0),
            visible: false,
        })),
        false,
    );
    assert_eq!(state.scene_creations_seen(), 2);
    assert_eq!(state.temporary_ops_seen(), 3);
    assert!(!state.temporary_draws().contains_key(&10));
    assert!(!state.character_visible(0));

    // Normal SceneEnded resets non-persistent objects and hides, keeping slot 1.
    state.observe_event(&RuntimeEvent::SceneEnded, true);
    assert_eq!(state.resets_seen(), 1);
    assert!(!state.temporary_draws().contains_key(&3));
    assert!(state.has_active_temporary(1));
    assert!(state.character_visible(0));

    // Saturated despawn range does not panic and clears matching slots.
    state.observe_event(
        &RuntimeEvent::NpcsDespawned {
            first: 1,
            count: usize::MAX,
        },
        false,
    );
    assert!(state.temporary_draws().is_empty());
    assert_eq!(state.temporary_ops_seen(), 4);

    // FieldReload clears all temporary state and counts one reset after reload.
    state.observe_event(
        &present(SceneOp::CreateFieldObject {
            slot: 2,
            object_id: 0x124,
            art_tile: 0,
            x: 48,
            y: 48,
        }),
        false,
    );
    state.observe_event(
        &present(SceneOp::Presentation(PresentationOp::FieldReload {
            setup: 1,
            fade: 0,
        })),
        true,
    );
    assert!(state.temporary_draws().is_empty());
    assert_eq!(state.npc_art_tile(0), None);
    assert_eq!(state.scene_creations_seen(), 0);
    assert_eq!(state.temporary_ops_seen(), 0);
    assert_eq!(state.resets_seen(), 1);

    // Zero-return SceneEnded (`rebuild == false`) does not increment resets.
    state.observe_event(&RuntimeEvent::SceneEnded, false);
    assert_eq!(state.resets_seen(), 1);
}

#[test]
fn map_blanking_tracks_clear_planes_init_vram_picture_dma_reloads_and_fault_retention() {
    use psiv_core::{EventIndex, PresentationOp, SceneOp};
    use psiv_runtime::RuntimeEvent;

    let cutscene = Some(EventIndex(0x8005));
    let present = |op| RuntimeEvent::ScenePresentation {
        op,
        panel_dialogue_mode: false,
    };
    let mut state = SceneVisuals::default();
    assert!(state.map_visible());
    assert!(!state.map_blanked());
    assert!(!state.vram_blanked());

    // ClearPlanes hides the map while keeping scene sprites visible.
    state.observe_event(
        &present(SceneOp::Presentation(PresentationOp::ClearPlanes)),
        false,
    );
    assert!(!state.map_visible());
    assert!(state.map_blanked());
    assert!(!state.vram_blanked());
    assert!(state.sprites_visible(cutscene, false));

    // ReloadMapChunks restores map visibility.
    state.observe_event(
        &present(SceneOp::Presentation(PresentationOp::ReloadMapChunks)),
        true,
    );
    assert!(state.map_visible());

    // InitVramAndCram blanks both map and scene sprites.
    state.observe_event(&present(SceneOp::InitVramAndCram), false);
    assert!(!state.map_visible());
    assert!(state.vram_blanked());
    assert!(!state.sprites_visible(cutscene, false));

    // A scene fault leaves the blanked planes retained until a reload/reset.
    state.observe_event(
        &RuntimeEvent::SceneFaulted {
            fault: psiv_core::SceneFault::BadWrite,
        },
        false,
    );
    assert!(!state.map_visible());
    assert!(state.vram_blanked());

    // MapRefreshed clears both blanking flags.
    state.observe_event(&RuntimeEvent::MapRefreshed, true);
    assert!(state.map_visible());
    assert!(!state.vram_blanked());
    assert!(!state.map_blanked());

    // Picture DMA blanking is retained until reset/reload.
    state.set_map_blanked(true);
    assert!(!state.map_visible());
    state.observe_event(&RuntimeEvent::SceneEnded, true);
    assert!(state.map_visible());
}
