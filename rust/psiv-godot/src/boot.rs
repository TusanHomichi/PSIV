//! Retail/sandbox boot tests for Godot's shared [`psiv_frame::harness`] boot
//! path (`psiv_runtime::BootSessionConfig`, `psiv_frame::harness::boot_session`).

#[cfg(test)]
mod new_game_tests {
    use std::collections::BTreeMap;

    use psiv_core::{BattleRngMode, CharId, Flag};
    use psiv_data::GameData;
    use psiv_runtime::{BootSessionConfig, SaveStore, Session};

    /// The retail title initializer: the session's own `new_game` — the call
    /// the title's START makes — copies the money and flag banks `loc_44414`
    /// writes before the opening runs. Debug scene fixtures deliberately
    /// construct their own state, so this is the only place the shipped START
    /// state is pinned.
    #[test]
    fn title_start_preserves_the_retail_initial_state() {
        let Some(data) = crate::test_support::retail_game_data() else {
            return;
        };
        let session = Session::start(data.clone())
            .new_game()
            .expect("new game starts");
        let runtime = session.runtime();
        // Retail loc_44414, verified by the Rust game-start extractor's opcode pins.
        assert_eq!(
            runtime.game().money(),
            500,
            "START must keep the starting meseta"
        );
        assert_eq!(runtime.game().party_members(), vec![CharId(0), CharId(1)]);
        for id in [
            0x127, 0x128, 0x12A, 0x134, 0x138, 0x150, 0x15B, 0x15D, 0x16B, 0x178, 0x1A7,
        ] {
            assert!(
                runtime.game().is_set(Flag::event(id)),
                "initial flag {id:#x}"
            );
        }
        for id in [0, 16, 25] {
            assert!(runtime.game().is_set(Flag::town(id)), "initial town {id}");
        }
        for id in [7, 21] {
            assert!(
                runtime.game().is_clear(Flag::event(id)),
                "opening must earn flag {id}"
            );
        }
    }

    #[test]
    fn continue_requested_slot_registers_mod_scenes() {
        let (scratch, _install, pack_dir, _mods_dir) =
            psiv_shell::test_support::sandbox_with_mods("boot-slot-mod-scenes", &[]);
        let data = GameData::load(&pack_dir).expect("sandbox pack loads");
        let store = SaveStore::new(scratch.join("saves"));

        let initial = Session::start(data.clone())
            .with_saves(store.clone())
            .new_game()
            .expect("sandbox new game starts");
        initial.save_slot(0).expect("save slot 0");

        let script = r#"
            scene 0x7F01
            name "Saved Slot Mod Scene"
            set_flag event:0x05
            end
        "#;
        let compiled = psiv_data::parse_scene_script(script).expect("compile script");
        let mut mod_scenes = BTreeMap::new();
        mod_scenes.insert(compiled.event_id, compiled);

        let empty_scenes = BTreeMap::new();
        let no_mods_config = BootSessionConfig {
            store: Some(&store),
            mod_scenes: Some(&empty_scenes),
            battle_rng: BattleRngMode::RetailFeel,
            ..BootSessionConfig::default()
        };
        let mut without_mods = Session::start(data.clone())
            .with_config(&no_mods_config)
            .continue_slot(0)
            .expect("load without mods");
        assert!(!without_mods.debug_start_event(0x7F01));

        let with_mods_config = BootSessionConfig {
            store: Some(&store),
            mod_scenes: Some(&mod_scenes),
            battle_rng: BattleRngMode::Fair,
            ..BootSessionConfig::default()
        };
        let mut with_mods = Session::start(data)
            .with_config(&with_mods_config)
            .continue_slot(0)
            .expect("load with mods");
        assert!(!with_mods.runtime().game().is_set(Flag::event(0x05)));
        assert!(with_mods.debug_start_event(0x7F01));
        assert_eq!(
            with_mods.runtime().scene_event(),
            Some(psiv_core::EventIndex(0x7F01))
        );
        for _ in 0..4 {
            let _ = with_mods.frame(psiv_runtime::Pad::default());
        }
        assert!(with_mods.runtime().game().is_set(Flag::event(0x05)));
    }
}
