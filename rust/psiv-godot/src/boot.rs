//! The debug selectors that bypass the front door.
//!
//! Both halves of a boot are the runtime's now: the fixtures
//! (`psiv-runtime/src/session/debug.rs`) and the shell's own field boot
//! (`Session::start(...).power_on()`/`field()`,
//! `psiv-runtime/src/session/start.rs`, the fallback spawn included), each of
//! which hands back a session. What stays here is the shell's own half: the
//! list of selectors that must not wait behind the retail front door.

use std::collections::BTreeMap;

use psiv_core::BattleRngMode;
use psiv_data::{DataSceneProgram, GameData};
use psiv_runtime::{SaveStore, Session, Start};

use crate::debug_config::{self, DebugVar};
use crate::input::requested_save_slot;

/// Shared configuration handed to `Session::start` by every non-fixture shell boot path
/// (`PSIV_LOAD_SLOT` continuation and normal `power_on`/`field` startup).
pub(crate) struct BootSessionConfig<'a> {
    pub(crate) store: Option<&'a SaveStore>,
    pub(crate) mod_scenes: &'a BTreeMap<u16, DataSceneProgram>,
    pub(crate) entry_override: Option<(u16, u16)>,
    pub(crate) battle_rng: BattleRngMode,
    pub(crate) title_autostart: bool,
    pub(crate) scene_dialogue_autoclose: bool,
}

pub(crate) fn configured_start(data: GameData, config: &BootSessionConfig<'_>) -> Start {
    let mut start = Session::start(data)
        .with_title_autostart(config.title_autostart)
        .with_scene_dialogue_autoclose(config.scene_dialogue_autoclose)
        .with_battle_rng(config.battle_rng)
        .with_mod_scenes(config.mod_scenes.clone())
        .with_entry_override(config.entry_override);
    if let Some(store) = config.store {
        start = start.with_saves(store.clone());
    }
    start
}

pub(crate) fn continue_requested_slot(
    data: &GameData,
    slot: usize,
    config: &BootSessionConfig<'_>,
) -> Result<Session, String> {
    configured_start(data.clone(), config).continue_slot(slot)
}

/// Title-screen bypasses used by save/debug fix loops. These are deliberately
/// checked before the title is started: a screenshot or a battle/camp/shop
/// selector must still reach the surface it was written to inspect.
/// `PSIV_DEBUG_CAMP`: `1` opens tape 22's camp root; `telepipe` opens tape
/// 36's TELEPIPE town list from the same receipt state (#128);
/// `telepipe-message` goes on to MILE's teleport message, and
/// `telepipe-close` acknowledges it, so the windows start to close.
pub(crate) fn debug_camp_fixture() -> bool {
    debug_config::is_one(DebugVar::Camp) || debug_camp_telepipe()
}

/// Whether the camp fixture is tape 36's TELEPIPE town list (or further).
pub(crate) fn debug_camp_telepipe() -> bool {
    debug_config::value(DebugVar::Camp).is_some_and(|value| {
        value == "telepipe" || value == "telepipe-message" || value == "telepipe-close"
    })
}

/// Whether the fixture continues to tape 36's teleport message.
pub(crate) fn debug_camp_telepipe_message() -> bool {
    debug_config::value(DebugVar::Camp)
        .is_some_and(|value| value == "telepipe-message" || value == "telepipe-close")
}

/// Whether the fixture acknowledges the message: tape 36's frame 8355.
pub(crate) fn debug_camp_telepipe_close() -> bool {
    debug_config::value(DebugVar::Camp) == Some("telepipe-close")
}

pub(crate) fn title_bypassed() -> bool {
    let present = debug_config::present;
    let title_shot = debug_config::is_one(DebugVar::TitleShot);
    requested_save_slot().is_some()
        || present(DebugVar::EncounterEntry)
        || present(DebugVar::Battle)
        || debug_config::battle_argument().is_some()
        || present(DebugVar::BattleWindow)
        || present(DebugVar::Vehicle)
        || present(DebugVar::VehicleBattle)
        || crate::boot::debug_camp_fixture()
        || present(DebugVar::Shop)
        || present(DebugVar::Event)
        || ((present(DebugVar::Shot) || present(DebugVar::ShotSchedule)) && !title_shot)
}

#[cfg(test)]
mod new_game_tests {
    use psiv_core::{CharId, Flag};
    use psiv_data::GameData;
    use psiv_runtime::Session;
    use std::path::Path;

    /// The retail title initializer: the session's own `new_game` — the call
    /// the title's START makes — copies the money and flag banks `loc_44414`
    /// writes before the opening runs. Debug scene fixtures deliberately
    /// construct their own state, so this is the only place the shipped START
    /// state is pinned.
    #[test]
    fn title_start_preserves_the_retail_initial_state() {
        let pack = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../runtime-pack"));
        if !pack.join("manifest.json").is_file() {
            eprintln!("runtime pack not present; skipping");
            return;
        }
        let data = GameData::load(pack).expect("pack loads");
        let session = Session::start(data).new_game().expect("new game starts");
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
        let scratch = psiv_testkit::scratch_dir("boot-slot-mod-scenes");
        let pack_dir = scratch.join("runtime-pack");
        psiv_pack::sandbox::build_sandbox_pack(&pack_dir).expect("sandbox pack builds");
        let data = GameData::load(&pack_dir).expect("sandbox pack loads");
        let store = crate::SaveStore::new(scratch.join("saves"));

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
        let mut mod_scenes = super::BTreeMap::new();
        mod_scenes.insert(compiled.event_id, compiled);

        let empty_scenes = super::BTreeMap::new();
        let no_mods_config = super::BootSessionConfig {
            store: Some(&store),
            mod_scenes: &empty_scenes,
            entry_override: None,
            battle_rng: super::BattleRngMode::RetailFeel,
            title_autostart: false,
            scene_dialogue_autoclose: false,
        };
        let mut without_mods =
            super::continue_requested_slot(&data, 0, &no_mods_config).expect("load without mods");
        assert!(!without_mods.debug_start_event(0x7F01));

        let with_mods_config = super::BootSessionConfig {
            store: Some(&store),
            mod_scenes: &mod_scenes,
            entry_override: None,
            battle_rng: super::BattleRngMode::Fair,
            title_autostart: false,
            scene_dialogue_autoclose: false,
        };
        let mut with_mods =
            super::continue_requested_slot(&data, 0, &with_mods_config).expect("load with mods");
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
