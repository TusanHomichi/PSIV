mod map_music_tests {
    use super::super::*;

    #[test]
    fn adjust_music_ids_hands_back_the_raw_id_when_already_playing() {
        let mut game = GameState::new();
        game.set(Flag::event(0x9E)).unwrap();
        // Dezolis after the second Dark Force: `DezorisField2` already saved
        // returns the raw byte with `d1` set, which the loader skips and
        // `Event_GettingOffVehicle` writes anyway.
        assert_eq!(adjust_music_ids(MapId(1), 0x88, &game, 0x9D), (0x88, true));
        assert_eq!(adjust_music_ids(MapId(1), 0x88, &game, 0x80), (0x9D, false));
        assert_eq!(adjusted_map_music(MapId(1), 0x88, &game, 0x9D), None);
        // An ordinary map answers its own byte, zero included.
        assert_eq!(adjust_music_ids(MapId(0), 0, &game, 0x8D), (0, false));
    }

    #[test]
    fn adjust_music_ids_retains_retail_priority_and_skip_cases() {
        let mut game = GameState::new();
        assert_eq!(adjusted_map_music(MapId(0), 0, &game, 0x8D), None);
        assert_eq!(adjusted_map_music(MapId(0), 0x84, &game, 0x84), None);
        assert_eq!(adjusted_map_music(MapId(0), 0x80, &game, 0x84), Some(0x80));

        game.set_vehicle_index(1);
        assert_eq!(adjusted_map_music(MapId(0), 0x80, &game, 0x84), Some(0x8D));
        game.set(Flag::event(0x9E)).unwrap();
        assert_eq!(adjusted_map_music(MapId(1), 0x81, &game, 0x84), Some(0x9D));
        assert_eq!(adjusted_map_music(MapId(1), 0x81, &game, 0x9D), None);

        game.set_vehicle_index(0);
        game.set(Flag::event(0x33)).unwrap();
        for map in [0x24, 0x25, 0x28, 0x29] {
            assert_eq!(adjusted_map_music(MapId(map), 0x80, &game, 0), Some(0x84));
            assert_eq!(adjusted_map_music(MapId(map), 0x80, &game, 0x84), None);
        }
        game.set(Flag::event(0x42)).unwrap();
        assert_eq!(adjusted_map_music(MapId(0x3F), 0x80, &game, 0), Some(0xA5));
        game.set(Flag::event(0x67)).unwrap();
        assert_eq!(adjusted_map_music(MapId(0x3F), 0x80, &game, 0), Some(0x80));
        for map in [0x8C, 0x171] {
            assert_eq!(adjusted_map_music(MapId(map), 0x80, &game, 0), Some(0xB1));
        }
    }
}

mod kept_load_redirects {
    use super::super::*;
    use psiv_core::StepFrames;
    use psiv_data::GameData;

    const RESHEL_1: u16 = 0x14D;

    /// A runtime on `Reshel1` at Dezolis warp 0's arrival, with Dark Force 2
    /// fought when `dark_force_2`.
    fn on_reshel(dark_force_2: bool) -> Option<Runtime> {
        let data = crate::test_pack::try_game_data("manifest.json")?;
        let mut rt = Runtime::new(
            data,
            RESHEL_1,
            Cell::new(30, 49),
            Direction::Up,
            StepFrames::default(),
        )
        .unwrap();
        if dark_force_2 {
            rt.game.set(Flag::event(0x9E)).unwrap();
        }
        Some(rt)
    }

    /// `AdjustReshelMap` runs on the battle return's load: with `$9E` set
    /// after the map loaded, `return_to_field` reads `Reshel1 + 1` and emits
    /// `MapChanged` alongside `MapRefreshed` (#152); without it (the negative
    /// control) the map stays and only `MapRefreshed` is emitted.
    #[test]
    fn the_battle_return_load_follows_the_redirects() {
        for (flag, want) in [(true, RESHEL_1 + 1), (false, RESHEL_1)] {
            let Some(mut rt) = on_reshel(flag) else {
                return;
            };
            rt.battle_field_refresh_pending = true;
            let events = rt.return_to_field();
            assert_eq!(rt.map_id(), MapId(want), "Dark Force 2 {flag}");
            assert!(
                events.contains(&RuntimeEvent::MapRefreshed),
                "battle return always emits MapRefreshed: {events:?}"
            );
            let changed: Vec<LoadedMap> = events
                .iter()
                .filter_map(|e| match e {
                    RuntimeEvent::MapChanged {
                        map,
                        trigger: WarpTrigger::NormalGround,
                    } => Some(*map),
                    _ => None,
                })
                .collect();
            if flag {
                assert_eq!(
                    changed.len(),
                    1,
                    "redirected battle return emits MapChanged"
                );
                assert_eq!(changed[0].id(), MapId(want));
                assert_eq!(changed[0].music_change(), None);
            } else {
                assert!(
                    changed.is_empty(),
                    "unredirected battle return must not emit MapChanged: {events:?}"
                );
            }
            // The retained party must be rebound to the loaded map so the
            // next walking tick does not trip FieldState::tick's map assert.
            assert_eq!(rt.state().map(), MapId(want));
            let _ = rt.tick(psiv_core::Input::Direction(Direction::Up));
        }
    }

    /// A kept load whose redirected map is not in the pack fails and leaves
    /// `Field_Map_Index_2` and the map as they were. On `GumbiousEntrance`
    /// after Dark Force 2 the redirect names `Gumbious_B2` and writes
    /// `Field_Map_Index_2` = Dezolis, so a write before the load would show;
    /// the pack is the real one with `Gumbious_B2` moved from `maps` to
    /// `skipped` in a copy of its manifest (every other entry a link).
    #[cfg(unix)]
    #[test]
    fn a_failed_kept_load_writes_nothing() {
        let Some(pack) = crate::test_pack::path("manifest.json") else {
            return;
        };
        let dir = psiv_testkit::scratch_dir("kept-load");
        for entry in std::fs::read_dir(&pack).unwrap() {
            let entry = entry.unwrap();
            if entry.file_name() != "manifest.json" {
                std::os::unix::fs::symlink(
                    entry.path().canonicalize().unwrap(),
                    dir.join(entry.file_name()),
                )
                .unwrap();
            }
        }
        let text = std::fs::read_to_string(pack.join("manifest.json")).unwrap();
        let mut manifest: serde_json::Value = serde_json::from_str(&text).unwrap();
        let b2 = 0x164_u16;
        let maps = manifest["maps"].as_array_mut().unwrap();
        maps.retain(|entry| entry["id"].as_u64() != Some(u64::from(b2)));
        manifest["skipped"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "id": b2, "id_hex": "0x164", "reason": "test", "symbol": "Gumbious_B2"
            }));
        std::fs::write(dir.join("manifest.json"), manifest.to_string()).unwrap();
        let data = GameData::load(&dir).expect("the pack without Gumbious_B2");
        let mut rt = Runtime::new(
            data,
            0x160,
            Cell::new(31, 39),
            Direction::Up,
            StepFrames::default(),
        )
        .unwrap();
        rt.game.set(Flag::event(0x9E)).unwrap();
        rt.saved_map_index_2 = 0x1234;
        assert!(matches!(
            rt.refresh_field_after_battle(),
            Err(BridgeError::NotPacked(id)) if id == b2
        ));
        assert_eq!(rt.saved_map_index_2, 0x1234, "Field_Map_Index_2 untouched");
        assert_eq!(rt.map_id(), MapId(0x160));
        assert!(rt.reload_field_after_cutscene().is_err());
        assert_eq!(rt.saved_map_index_2, 0x1234);
    }

    /// The same on the cutscene return's load: a redirected reload emits
    /// `MapChanged` before `FieldReload` (#152), while an unredirected reload
    /// emits only `FieldReload`.
    #[test]
    fn the_cutscene_return_load_follows_the_redirects() {
        for (flag, want) in [(true, RESHEL_1 + 1), (false, RESHEL_1)] {
            let Some(mut rt) = on_reshel(flag) else {
                return;
            };
            rt.scene_event = psiv_core::EventIndex(0x8000);
            rt.scene_returned = Some(0);
            let mut events = Vec::new();
            assert!(rt.begin_cutscene_return(&mut events));
            assert_eq!(rt.map_id(), MapId(want), "Dark Force 2 {flag}");
            let map_changed_pos = events.iter().position(|e| {
                matches!(
                    e,
                    RuntimeEvent::MapChanged {
                        map,
                        trigger: WarpTrigger::NormalGround,
                    } if map.id() == MapId(want)
                )
            });
            let field_reload_pos = events.iter().position(|e| {
                matches!(
                    e,
                    RuntimeEvent::ScenePresentation {
                        op: SceneOp::Presentation(psiv_core::PresentationOp::FieldReload { .. }),
                        ..
                    }
                )
            });
            assert!(
                field_reload_pos.is_some(),
                "expected FieldReload: {events:?}"
            );
            if flag {
                assert!(
                    map_changed_pos.is_some_and(|pos| pos < field_reload_pos.unwrap()),
                    "redirected cutscene return must emit MapChanged before FieldReload: {events:?}"
                );
            } else {
                assert!(
                    map_changed_pos.is_none(),
                    "unredirected cutscene return must not emit MapChanged: {events:?}"
                );
            }
            assert_eq!(rt.state().map(), MapId(want));
            rt.scene_tail = None;
            let _ = rt.tick(psiv_core::Input::Direction(Direction::Up));
        }
    }

    /// `RefreshMap` with `Map_Load_Flags` bit 3 set (`ps4.asm:121767`) keeps
    /// live party formation, NPC active states, and the active scene cast,
    /// as `Cutscene_ZioDefeated`'s Nurvus B4 refresh requires.
    #[test]
    fn refresh_map_bit_3_preserves_live_party_npcs_and_scene_cast_across_zio_defeated() {
        let Some(data) = crate::test_pack::try_game_data("manifest.json") else {
            return;
        };
        let party = [
            Some(psiv_core::CharId(0)),
            Some(psiv_core::CharId(4)),
            Some(psiv_core::CharId(5)),
            Some(psiv_core::CharId(6)),
            Some(psiv_core::CharId(3)),
        ];
        // 1) Direct RefreshMap bit-3 preservation vs clear-bit-3 negative control
        // on TonoeGryzHouse (0x43), which has active NPCs with no map gate hiding slot 0.
        {
            let mut kept = Runtime::new(
                data.clone(),
                0x43,
                Cell::new(0x1E, 0x1F),
                Direction::Up,
                StepFrames::default(),
            )
            .unwrap();
            assert!(kept.map().npcs()[0].active, "NPC 0 starts active on 0x43");
            kept.map.set_npc_active(0, false).unwrap();
            kept.map_load_flags = LOAD_FLAG_REFRESH_KEEP_OBJECTS;
            kept.change_map_refresh(MapId(0x43), Cell::new(0x1E, 0x20), Direction::Down, 0x43, 0)
                .unwrap();
            assert!(
                !kept.map().npcs()[0].active,
                "despawned NPC must stay inactive across bit-3 RefreshMap"
            );
            assert_eq!(
                kept.state().cell(),
                Cell::new(0x1E, 0x1F),
                "leader position must survive bit-3 RefreshMap"
            );

            // Negative control: clearing bit 3 resets NPCs and teleports party to start cell.
            kept.change_map_refresh(
                MapId(0x43),
                Cell::new(0x1E, 0x20),
                Direction::Down,
                0x43,
                LOAD_FLAG_REFRESH_KEEP_OBJECTS,
            )
            .unwrap();
            assert!(
                kept.map().npcs()[0].active,
                "clear bit 3 rebuilds NPCs fresh"
            );
            assert_eq!(kept.state().cell(), Cell::new(0x1E, 0x20));
        }

        // 2) Run Cutscene_ZioDefeated (0x800B) on Nurvus B4 Part 2 (0xD3) with a
        // 5-member party spread in formation through its bit-3 Nurvus refresh.
        let seed = Runtime::new_game(data.clone(), StepFrames::default()).unwrap();
        let mut game = GameState::from_snapshot(&seed.game().snapshot());
        game.set_party(party);
        // Retail state when Cutscene_ZioDefeated runs: Zio has just been fought ($65 set).
        game.set(Flag::event(0x65)).unwrap();
        let mut rt = Runtime::from_save(
            data,
            psiv_core::RetailSave {
                snapshot: game.snapshot(),
                location: psiv_core::RetailLocation {
                    world_index: 0,
                    map_index_2: 0xAC,
                    map_index: 0xD3,
                    char_x: 30 * 16,
                    char_y: 32 * 16,
                },
            },
            StepFrames::default(),
        )
        .unwrap();
        // Spread all 5 party members into a distinct non-stacked corridor formation
        // before Cutscene_ZioDefeated runs its bit-3 Nurvus refresh.
        rt.party.line_up(&rt.map, Direction::Down);
        let formation: Vec<Cell> = rt.members().iter().map(|m| m.cell).collect();
        assert_eq!(formation.len(), 5);
        assert_ne!(
            formation[0], formation[4],
            "party must be spread in formation before refresh"
        );

        assert!(rt.start_event(0x800B));
        let mut checked_nurvus_refresh = false;
        let mut saw_demi_placed = false;
        for _ in 0..20_000 {
            let events = rt.tick(psiv_core::Input::Neutral);
            for event in &events {
                if matches!(
                    event,
                    RuntimeEvent::SceneDialogue { .. } | RuntimeEvent::SceneDialogueResume
                ) {
                    rt.dialogue_closed();
                }
                if let RuntimeEvent::MapChanged { map, .. } = event
                    && map.id() == MapId(0xD3)
                {
                    let after_members: Vec<Cell> = rt.members().iter().map(|m| m.cell).collect();
                    assert_eq!(
                        after_members, formation,
                        "party formation must survive bit-3 RefreshMap"
                    );
                    for (slot, &want) in formation.iter().enumerate() {
                        if slot == 3 {
                            // Demi (slot 3) is repositioned right after LoadMap by PlaceActor.
                            continue;
                        }
                        assert_eq!(
                            rt.scene_party_actor(slot).map(|a| a.cell),
                            Some(want),
                            "scene cast slot {slot} must survive bit-3 RefreshMap"
                        );
                    }
                    checked_nurvus_refresh = true;
                }
            }
            if checked_nurvus_refresh
                && !saw_demi_placed
                && rt
                    .scene_party_actor(3)
                    .map(psiv_core::ScriptedActor::pixel_pos)
                    == Some(psiv_core::PixelPos { x: 0x1E8, y: 0x1C0 })
            {
                saw_demi_placed = true;
                // Confirm the other four characters are still in their formation.
                for (slot, &want) in formation.iter().enumerate() {
                    if slot != 3 {
                        assert_eq!(
                            rt.scene_party_actor(slot).map(|a| a.cell),
                            Some(want),
                            "slot {slot} stays in formation when Demi moves"
                        );
                    }
                }
            }
            if !rt.scene_active() {
                break;
            }
        }
        assert!(checked_nurvus_refresh, "saw Nurvus 0xD3 bit-3 refresh");
        assert!(saw_demi_placed, "saw Demi placed at (0x1E8, 0x1C0)");
        assert!(!rt.scene_active(), "Cutscene_ZioDefeated finished");
    }
}
