//! The session's save surface: one store, every slot operation.
//!
//! The directory is the shell's decision (`rust/psiv-shell/src/save_dir.rs`
//! resolves `PSIV_SAVE_DIR` and refuses a scripted run that names none) and it
//! reaches the runtime only through [`SaveStore`], which a session keeps for
//! its whole life — including across the START and CONTINUE that build a fresh
//! runtime. Everything that touches a slot goes through it:
//!
//! ```text
//! the title's slot list      store.slots(...)     presence only
//! the title's CONTINUE       Session::continue_save
//! the title's ERASE DATA     Session::erase_slot
//! the camp's STATE > SAVE    Session::finish_camp_save
//! ```
//!
//! A session without a store refuses all four rather than falling back to a
//! repository default: `SessionSaveError::NoDirectory` is the refusal, and the
//! shell's own resolver error has already been logged where the store would
//! have come from.

use std::path::PathBuf;

use psiv_core::StepFrames;

use crate::Runtime;
use crate::pad::Button;
use crate::save::{LiveSessionSnapshot, SaveStore, SessionSaveError};

use super::{CampSaveFailure, Mode, Session, SessionCore, TitleEntry};

impl Session {
    /// The run's save store, when the shell resolved a directory for it.
    #[must_use]
    pub fn save_store(&self) -> Option<&SaveStore> {
        self.core().save_store.as_ref()
    }

    /// Hands the session the store over the run's directory.
    ///
    /// The shell resolves the path once, at construction; a driver that owns
    /// its own run directory sets the store before its first frame.
    pub fn set_save_store(&mut self, store: SaveStore) {
        self.core_mut().save_store = Some(store);
    }

    /// The three visible slots, presence only: the validation CONTINUE runs,
    /// without loading anything a run did not ask for.
    ///
    /// A session without a store shows three empty slots, which is what the
    /// shell presented after its resolver refused.
    #[must_use]
    pub fn save_slots(&self) -> [bool; 3] {
        let core = self.core();
        core.save_store.as_ref().map_or([false; 3], |store| {
            store.slots_of(core.runtime.shared_data())
        })
    }

    /// Whether the game-cleared flag is set in the live runtime or save store
    /// (unlocks `Title_SoundTest` on Cancel at the Title menu, `ps4.asm:87520`).
    #[must_use]
    pub fn game_cleared(&self) -> bool {
        self.core().game_cleared()
    }

    /// Writes the current state to `slot`.
    ///
    /// # Errors
    ///
    /// [`SessionSaveError::NoDirectory`] when the run named no directory, or
    /// the store's own I/O or encoding failure.
    pub fn save_slot(&self, slot: usize) -> Result<PathBuf, SessionSaveError> {
        self.core().save_slot(slot)
    }

    /// Serializes live runtime state into retail SRAM slot bytes in memory
    /// without touching disk (used by `--dev` hot-reload to preserve live
    /// gameplay state across a pack/mod swap).
    ///
    /// # Errors
    ///
    /// Returns the retail slot encoder error if the active position cannot be
    /// represented on the 16-pixel retail grid.
    pub fn snapshot_sram_bytes(&self) -> Result<Vec<u8>, String> {
        self.core()
            .runtime
            .slot_bytes(0)
            .map_err(|error| error.to_string())
    }

    /// Captures an opaque in-memory live snapshot (`SRAM` bytes + mod-namespaced
    /// state) for `--dev` hot reload without exposing runtime mutators.
    ///
    /// # Errors
    ///
    /// Returns the retail slot encoder error if the active position cannot be
    /// represented on the 16-pixel retail grid.
    pub fn snapshot_live_state(&self) -> Result<LiveSessionSnapshot, String> {
        let sram = self.snapshot_sram_bytes()?;
        let mod_state = self.core().runtime.mod_state().clone();
        let modules = self.core().runtime.mod_runtime().modules().clone();
        Ok(LiveSessionSnapshot::new(sram, mod_state, modules))
    }

    /// Performs the title's destructive ERASE DATA for `slot`: the file's
    /// common header survives and its physical payload is zeroed.
    ///
    /// # Errors
    ///
    /// [`SessionSaveError::NoDirectory`] when the run named no directory, or
    /// the store's own I/O or format failure.
    pub fn erase_slot(&self, slot: usize) -> Result<PathBuf, SessionSaveError> {
        self.core().erase_slot(slot)
    }

    /// Enables the battle pack on this session's runtime and remembers it for
    /// every runtime the front door builds afterwards.
    ///
    /// The pack is loaded by the shell (`psiv-data` owns the schema) and handed
    /// here, because only the session may put it on the runtime.
    ///
    /// # Errors
    ///
    /// Whatever [`Runtime::enable_battles`] rejects: battle data that does not
    /// convert.
    pub fn enable_battles(
        &mut self,
        files: &psiv_data::BattleFiles,
    ) -> Result<(), crate::BridgeError> {
        let core = self.core_mut();
        core.runtime.enable_battles(files)?;
        core.battle_files = Some(files.clone());
        Ok(())
    }
}

impl SessionCore {
    /// Read-only summaries for the three visible save slots.
    #[must_use]
    pub(crate) fn save_slot_summaries(&self) -> [Option<crate::save::SaveSlotSummary>; 3] {
        self.save_store
            .as_ref()
            .map_or([None, None, None], |store| {
                store.slot_summaries(self.runtime.data())
            })
    }

    #[must_use]
    pub(crate) fn erasable_save_slots(&self) -> [bool; 3] {
        self.save_store
            .as_ref()
            .map_or([false; 3], SaveStore::erasable_slots)
    }

    #[must_use]
    pub(super) fn game_cleared(&self) -> bool {
        self.runtime.game_cleared()
            || self
                .save_store
                .as_ref()
                .is_some_and(SaveStore::game_cleared)
    }

    pub(super) fn save_slot(&self, slot: usize) -> Result<PathBuf, SessionSaveError> {
        Ok(self.store()?.write(&self.runtime, slot)?)
    }

    pub(super) fn erase_slot(&self, slot: usize) -> Result<PathBuf, SessionSaveError> {
        Ok(self.store()?.erase(slot)?)
    }

    /// The store, or the refusal that keeps a run off a directory it never
    /// named.
    fn store(&self) -> Result<&SaveStore, SessionSaveError> {
        self.save_store
            .as_ref()
            .ok_or(SessionSaveError::NoDirectory)
    }

    /// CONTINUE: loads one visible slot and installs its runtime.
    ///
    /// The load is the same validated path the boot's `PSIV_LOAD_SLOT` uses, so
    /// a slot that loads there loads here and a corrupt one is refused with the
    /// validation's own message.
    pub(crate) fn continue_save(&mut self, slot: usize) -> Result<(), String> {
        let data = std::sync::Arc::clone(self.runtime.shared_data());
        let rules_opt = (!self.mod_rules.is_empty()).then_some(&self.mod_rules);
        let runtime = self
            .store()
            .map_err(|error| error.to_string())?
            .load_with_rules(data, slot, StepFrames::default(), rules_opt)
            .map_err(|error| error.to_string())?;
        self.install_runtime(runtime)
    }

    /// START: the retail initializer's new game, with the opening's event
    /// already fired (`loc_64EAC` is the initializer `Title_StartOption` calls,
    /// `ps4.asm:87728`; Event_GameStart is the pack's own opening).
    ///
    /// Report direct entry separately from an attempted opening, so a failed
    /// event cannot trigger the field's music as if no event were requested.
    pub(crate) fn start_new_game(&mut self) -> Result<TitleEntry, String> {
        let data = std::sync::Arc::clone(self.runtime.shared_data());
        let rules_opt = (!self.mod_rules.is_empty()).then_some(&self.mod_rules);
        if let Some((map_id, spawn_idx)) = self.entry_override {
            let runtime = Runtime::new_at_entry_with_rules(
                data,
                map_id,
                spawn_idx,
                StepFrames::default(),
                rules_opt,
            )
            .map_err(|error| error.to_string())?;
            self.install_runtime(runtime)?;
            return Ok(TitleEntry::StartedDirectly);
        }
        let mut runtime = Runtime::new_game_with_rules(data, StepFrames::default(), rules_opt)
            .map_err(|error| error.to_string())?;
        for program in self.mod_scenes.values() {
            runtime
                .register_data_scene(program)
                .map_err(|error| error.to_string())?;
        }
        let event = runtime
            .data()
            .new_game()
            .expect("validated title initializer")
            .event_index;
        let entry = if event == 0 {
            TitleEntry::StartedDirectly
        } else {
            TitleEntry::Started {
                event_started: runtime.start_event(event),
            }
        };
        self.install_runtime(runtime)?;
        Ok(entry)
    }

    /// Installs a freshly built runtime as this session's game.
    ///
    /// The session's own configuration — the save store, the battle pack and
    /// the debug switches — carries over, and the open windows and modes reset
    /// to what a fresh session had at construction.
    ///
    /// The pad does not reset: the button that chose START or CONTINUE is
    /// still held on the field's first frames, and it must not read as a press
    /// there (#537). The cartridge's field reads its confirm from
    /// `Joypad_Pressed` (`FieldControls_GetInput`, `ps4.asm:114890`), so a
    /// button held over from the title never reaches it. Here `prev_pad`
    /// keeps the choice frame's pad (`Session::frame` stored it before the
    /// title ran), so the menus see no new edge. The field's own confirm is
    /// level-driven, so a Speak held on the choice frame is blocked until it is
    /// released; a Speak first pressed on the field after a Camp or Start
    /// confirm was never held across the title, and reads at once.
    fn install_runtime(&mut self, mut runtime: Runtime) -> Result<(), String> {
        runtime.set_battle_rng(self.battle_rng_mode);
        runtime.set_text_speed(self.text_speed);
        runtime.set_suppress_retail_triggers(self.suppress_retail_triggers);
        for program in self.mod_scenes.values() {
            runtime
                .register_data_scene(program)
                .map_err(|error| error.to_string())?;
        }
        if let Some(files) = self.battle_files.as_ref() {
            runtime
                .enable_battles(files)
                .map_err(|error| error.to_string())?;
        }
        self.game_cleared_written = runtime.game_cleared();
        self.runtime = runtime;
        self.accept_blocked = self.prev_pad.held(Button::Speak);
        self.clear_modals();
        self.mode = Mode::Field;
        Ok(())
    }

    /// Completes the camp's SAVE page: writes `slot` and shows the result line
    /// the page holds.
    ///
    /// `FILE SAVED`, or `SAVE ERROR: <why>` — the same two lines the shell's
    /// round trip produced. A failure also comes back for the shell's log, on
    /// the frame it happened.
    pub(crate) fn finish_camp_save(&mut self, slot: usize) -> Option<CampSaveFailure> {
        let result = self
            .save_slot(slot)
            .map(|_| ())
            .map_err(|error| error.to_string());
        let failure = result.as_ref().err().map(|error| CampSaveFailure {
            slot,
            error: error.clone(),
        });
        if let Some(camp) = self.camp.as_mut() {
            camp.finish_save(result);
        }
        failure
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pad::Pad;
    use crate::session::Session;
    use crate::session::menu_scene::MenuScene;
    use crate::{RuntimeEvent, TitlePhase};
    use std::path::Path;

    #[test]
    fn a_continue_of_a_cleared_save_reads_the_cleared_flag() {
        let Some(data) = crate::test_pack::try_game_data("manifest.json") else {
            return;
        };
        let directory = psiv_testkit::scratch_dir("cleared-continue");

        // A save as the game writes it, then the ending's own header write.
        let mut played = Session::start(data.clone())
            .with_saves(SaveStore::new(&directory))
            .field()
            .expect("field boot");
        played.core_mut().runtime.game.set_money(100);
        played.save_slot(0).expect("write the slot");
        let path = SaveStore::new(&directory).directory().join("slot_1.sram");
        let bytes = std::fs::read(&path).expect("read the slot");
        let cleared = psiv_core::RetailSlot::from_bytes(&bytes, 0)
            .expect("valid slot")
            .mark_game_cleared();
        std::fs::write(&path, cleared.as_bytes()).expect("write the cleared header");

        // A fresh session's CONTINUE reads it back.
        let mut resumed = Session::start(data)
            .with_saves(SaveStore::new(&directory))
            .field()
            .expect("field boot");
        resumed
            .core_mut()
            .continue_save(0)
            .expect("CONTINUE loads the slot");
        assert!(resumed.runtime().game_cleared());
        assert_eq!(resumed.runtime().game().money(), 100);
    }

    #[test]
    fn the_cleared_byte_is_written_by_the_store_and_kept_by_a_later_save() {
        let Some(data) = crate::test_pack::try_game_data("manifest.json") else {
            return;
        };
        let directory = psiv_testkit::scratch_dir("cleared-store");
        let path = directory.join("slot_1.sram");
        let byte = |path: &Path| std::fs::read(path).expect("read slot")[0x35] & 1;

        let played = Session::start(data.clone())
            .with_saves(SaveStore::new(&directory))
            .field()
            .expect("field boot");
        played.save_slot(0).expect("write the slot");
        assert_eq!(byte(&path), 0, "a fresh slot is uncleared");

        // The ending's own write, without a SAVE.
        SaveStore::new(&directory)
            .mark_game_cleared()
            .expect("mark the header");
        assert_eq!(byte(&path), 1);

        // A later save from a game whose latch is false keeps the byte.
        let later = Session::start(data)
            .with_saves(SaveStore::new(&directory))
            .field()
            .expect("field boot");
        later.save_slot(0).expect("save over the cleared slot");
        assert_eq!(byte(&path), 1, "the header byte is sticky");

        // A directory with no slot file has no header to write: a no-op.
        let empty = directory.join("empty");
        std::fs::create_dir(&empty).expect("new empty directory");
        SaveStore::new(&empty)
            .mark_game_cleared()
            .expect("no slot, no header, no error");
    }

    #[test]
    fn a_continue_keeps_the_saved_party_bridge() {
        let Some(data) = crate::test_pack::try_game_data("manifest.json") else {
            return;
        };
        let directory = psiv_testkit::scratch_dir("saved-party");
        let bridge = [
            Some(psiv_core::CharId(0)),
            Some(psiv_core::CharId(1)),
            Some(psiv_core::CharId(2)),
            None,
            None,
        ];

        let mut played = Session::start(data.clone())
            .with_saves(SaveStore::new(&directory))
            .field()
            .expect("field boot");
        played.core_mut().runtime.saved_party_slots = Some(bridge);
        played.save_slot(0).expect("write the slot");

        let mut resumed = Session::start(data)
            .with_saves(SaveStore::new(&directory))
            .field()
            .expect("field boot");
        resumed
            .core_mut()
            .continue_save(0)
            .expect("CONTINUE loads the slot");
        assert_eq!(resumed.runtime().saved_party_slots, Some(bridge));
    }

    #[test]
    fn start_and_continue_discard_an_old_inn_scene_handoff() {
        let Some(data) = crate::test_pack::try_game_data("manifest.json") else {
            return;
        };
        let stale_bill = MenuScene::AiedoInn {
            event: 0x54,
            counter: 0,
            cost: 25,
            palette: [0; psiv_core::palette::PALETTE_WORDS],
        };
        let assert_not_replayed = |session: &mut Session| {
            assert_eq!(session.core().menu_scene, None);
            let money = session.runtime().game().money();
            session
                .core_mut()
                .resume_menu_scene(&[RuntimeEvent::SceneEnded]);
            assert_eq!(session.runtime().game().money(), money, "no stale bill");
            assert!(session.shop_view().is_none(), "no stale inn window");
        };

        let mut start = Session::start(data.clone()).field().expect("field boot");
        start.core_mut().menu_scene = Some(stale_bill);
        start
            .core_mut()
            .start_new_game()
            .expect("START installs a runtime");
        assert_eq!(start.runtime().saved_sound_index(), 0);
        assert_not_replayed(&mut start);

        let directory = psiv_testkit::scratch_dir("f2-menu-scene-reset");
        let mut resumed = Session::start(data)
            .with_saves(SaveStore::new(&directory))
            .field()
            .expect("field boot");
        resumed.core_mut().runtime.game.set_money(100);
        resumed.save_slot(0).expect("write isolated source slot");
        resumed.core_mut().menu_scene = Some(stale_bill);
        resumed
            .core_mut()
            .continue_save(0)
            .expect("CONTINUE installs a runtime");
        assert_eq!(
            resumed.runtime().saved_sound_index(),
            resumed.runtime().map_record().unwrap().music.id
        );
        assert_not_replayed(&mut resumed);
    }

    /// A session over a saved slot 1, powered on at the title and settled on
    /// its slot list, the row on that slot: the frame before the player's
    /// confirm. Returns the session and the guard of its run directory.
    fn at_the_slot_list(name: &str) -> Option<(Session, psiv_testkit::TempDir)> {
        let data = crate::test_pack::try_game_data("manifest.json")?;
        let directory = psiv_testkit::scratch_dir(&format!("title-handoff-{name}"));
        Session::start(data.clone())
            .with_saves(SaveStore::new(&directory))
            .field()
            .expect("field boot")
            .save_slot(0)
            .expect("write the slot");

        let mut session = Session::start(data)
            .with_saves(SaveStore::new(&directory))
            .power_on()
            .expect("power on");
        for _ in 0..2000 {
            if session
                .title()
                .is_some_and(|view| view.phase == TitlePhase::Menu)
            {
                break;
            }
            session.frame(Pad::NEUTRAL);
        }
        let view = session.title().expect("the title is up");
        assert_eq!(view.phase, TitlePhase::Menu, "the option window opened");
        assert_eq!(view.cursor, 0, "CONTINUE is the first row");
        session.frame(Pad::new(Button::Speak));
        session.frame(Pad::NEUTRAL);
        let view = session.title().expect("the slot list is up");
        assert_eq!(view.phase, TitlePhase::Slots);
        assert_eq!(view.cursor, 0, "the row is on the saved slot");
        Some((session, directory))
    }

    /// Confirms the slot with `pad`: the frame that loads it.
    fn confirm(session: &mut Session, pad: Pad) {
        let frame = session.frame(pad);
        assert_eq!(
            frame.title.and_then(|title| title.entered),
            Some(TitleEntry::Continued { slot: 0 }),
            "{pad} confirmed the slot"
        );
    }

    /// Whether `pad`, held for up to eight field frames, opens a window,
    /// asserting it never opens the camp menu on the way.
    fn speak_opens_a_window(session: &mut Session, pad: Pad) -> bool {
        for frame in 0..8 {
            session.frame(pad);
            assert!(
                session.camp_view().is_none(),
                "field frame {frame}: {pad} opened the camp menu"
            );
            if session.runtime().dialogue_open() {
                return true;
            }
        }
        false
    }

    /// #537: the button that confirms a CONTINUE slot is still held on the
    /// field's first frames, and it is not a press there: the cartridge's
    /// field reads `Joypad_Pressed`. Each of the title's confirm buttons, and
    /// two at once, held for nine frames (the 150 ms hold the issue reproduced
    /// with) opens nothing; after the release a fresh Speak does search.
    #[test]
    fn a_continue_confirm_held_into_the_field_opens_nothing() {
        let speak = Pad::new(Button::Speak);
        for (name, held) in [
            ("held-speak", speak),
            ("held-camp", Pad::new(Button::Camp)),
            ("held-start", Pad::new(Button::Start)),
            ("held-speak-camp", speak.with(Button::Camp)),
        ] {
            let Some((mut session, _run_dir)) = at_the_slot_list(name) else {
                return;
            };
            confirm(&mut session, held);
            for frame in 0..9 {
                session.frame(held);
                assert!(
                    !session.runtime().dialogue_open(),
                    "{held}, field frame {frame}: the held confirm opened a window (#537)"
                );
                assert!(
                    session.camp_view().is_none(),
                    "{held}, field frame {frame}: the held confirm opened the camp menu (#537)"
                );
            }
            for _ in 0..4 {
                session.frame(Pad::NEUTRAL);
            }
            assert!(!session.runtime().dialogue_open());
            assert!(session.camp_view().is_none());
            // Control: the field does read a fresh Speak press after the release.
            assert!(
                speak_opens_a_window(&mut session, speak),
                "{held}: a fresh Speak press on the field opens its window"
            );
        }
    }

    /// A Speak first pressed on the field after a Camp or Start confirm was
    /// never held across the title: it searches at once, with the confirm
    /// still held beside it or already released, and no neutral frame between.
    #[test]
    fn a_fresh_speak_after_a_camp_or_start_confirm_searches_at_once() {
        let speak = Pad::new(Button::Speak);
        for (name, confirmed, then) in [
            ("camp-then-both", Button::Camp, speak.with(Button::Camp)),
            ("camp-then-speak", Button::Camp, speak),
            ("start-then-both", Button::Start, speak.with(Button::Start)),
            ("start-then-speak", Button::Start, speak),
        ] {
            let Some((mut session, _run_dir)) = at_the_slot_list(name) else {
                return;
            };
            confirm(&mut session, Pad::new(confirmed));
            assert!(
                speak_opens_a_window(&mut session, then),
                "{then} after a {confirmed:?} confirm: the fresh Speak was swallowed"
            );
        }
    }

    /// The same hand-off for the menus' edges: a Camp (A) that confirms the
    /// slot does not open the camp menu on the field, and a fresh one does.
    #[test]
    fn a_continue_confirm_held_on_camp_does_not_open_the_camp_menu() {
        let Some((mut session, _run_dir)) = at_the_slot_list("camp") else {
            return;
        };
        let camp = Pad::new(Button::Camp);
        confirm(&mut session, camp);
        for frame in 0..9 {
            session.frame(camp);
            assert!(
                session.camp_view().is_none(),
                "field frame {frame}: the held confirm opened the camp menu (#537)"
            );
        }
        session.frame(Pad::NEUTRAL);
        session.frame(camp);
        assert!(
            session.camp_view().is_some(),
            "a fresh Camp press on the field opens the camp menu"
        );
    }

    #[test]
    fn modded_save_store_writes_profile_sidecar_and_vanilla_does_not() {
        let Some(data) = crate::test_pack::try_game_data("manifest.json") else {
            return;
        };

        let vanilla_dir = psiv_testkit::scratch_dir("vanilla-sidecar");
        Session::start(data.clone())
            .with_saves(SaveStore::new(&vanilla_dir))
            .field()
            .expect("field boot")
            .save_slot(0)
            .expect("vanilla save");
        assert!(vanilla_dir.join("slot_1.sram").is_file());
        assert!(
            !vanilla_dir.join(psiv_data::mods::MOD_PROFILE_FILE).exists(),
            "vanilla save must not create mod_profile.json"
        );

        let modded_dir = psiv_testkit::scratch_dir("modded-sidecar");
        let profile = psiv_data::mods::ModProfile {
            format_version: psiv_data::mods::MOD_PROFILE_FORMAT_VERSION,
            mods: vec![psiv_data::mods::ModProfileEntry {
                id: "hard-mode".to_owned(),
                name: "Hard Mode".to_owned(),
                version: "1.0.0".to_owned(),
            }],
        };
        Session::start(data)
            .with_saves(SaveStore::new(&modded_dir).with_mod_profile(profile.clone()))
            .field()
            .expect("field boot")
            .save_slot(0)
            .expect("modded save");
        assert!(modded_dir.join("slot_1.sram").is_file());
        assert_eq!(
            psiv_data::mods::ModProfile::read_from_dir(&modded_dir).unwrap(),
            Some(profile)
        );
    }

    #[test]
    fn snapshot_sram_bytes_round_trips_live_field_state_without_touching_disk() {
        let sandbox = psiv_testkit::sandbox_pack();
        let data = psiv_data::GameData::load(&sandbox).expect("sandbox pack loads");

        // No SaveStore attached: proves snapshot_sram_bytes is purely in-memory.
        let mut live = Session::start(data.clone()).field().expect("field boot");
        live.core_mut().runtime.game.set_money(777);
        live.core_mut()
            .runtime
            .game
            .set(psiv_core::Flag::event(0x2A))
            .expect("set event flag");
        let expected_map = live.runtime().map_id();
        let expected_cell = live.runtime().state().cell();
        let expected_party = live.runtime().game().party();

        let bytes = live
            .snapshot_sram_bytes()
            .expect("live field state serializes to retail SRAM bytes");
        assert_eq!(bytes.len(), psiv_core::RETAIL_SLOT_FILE_BYTES);

        let restored = Session::start(data)
            .from_slot_bytes(&bytes, 0)
            .expect("snapshot bytes restore cleanly into a fresh Session");
        assert_eq!(restored.runtime().map_id(), expected_map);
        assert_eq!(restored.runtime().state().cell(), expected_cell);
        assert_eq!(restored.runtime().game().money(), 777);
        assert!(
            restored
                .runtime()
                .game()
                .is_set(psiv_core::Flag::event(0x2A))
        );
        assert_eq!(restored.runtime().game().party(), expected_party);
    }
}
