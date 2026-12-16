//! Battle presentation bridge.
//!
//! `psiv_frame::presenter::PresentationState` owns the battle [`Stage`],
//! loading-to-battle handoff, enemy overlay clocks and close/game-over
//! decisions. `psiv_frame::harness::HarnessStepper` owns post-boot debug
//! battle fixtures. `psiv_frame::stage_plane::StagePlane` composes the 320×224
//! battle surface onto `Field::stage_plane` (`z = 550`). This module
//! configures pack battle art and handles host setup and teardown.

mod art;

use godot::prelude::*;

use psiv_data::{BattleFiles, CommandUiArt, DialogueSet};
use psiv_frame::battle::stage::Stage;
use psiv_runtime::Session;

use super::Field;

impl Field {
    /// Builds a reusable battle [`Stage`] from the active pack assets.
    pub(crate) fn load_battle_stage(
        &self,
        dialogue: &DialogueSet,
        command_art: &CommandUiArt,
    ) -> Stage {
        art::loaded(Stage::load_with(
            self.pack_assets.overlay(),
            &self.pack_assets,
            dialogue,
            command_art,
        ))
        .unwrap_or_default()
    }

    /// Enables the session's battle seam and installs the shared [`Stage`] on
    /// [`Field::presenter`].
    pub(crate) fn configure_battles(
        &mut self,
        session: &mut Session,
        validated_battle: Option<BattleFiles>,
        command_art: CommandUiArt,
    ) {
        match validated_battle
            .map(Ok)
            .unwrap_or_else(|| BattleFiles::load_overlay(self.pack_assets.overlay()))
        {
            Ok(files) => {
                if let Err(error) = session.enable_battles(&files) {
                    godot_error!("battle pack failed to enable: {error}");
                }
            }
            Err(error) => {
                godot_error!(
                    "battle pack failed to load from {}: {error}",
                    self.pack_assets.display_root()
                );
            }
        }

        let dialogue = session.runtime().dialogue_pack();
        let stage = self.load_battle_stage(dialogue, &command_art);
        self.presenter.borrow_mut().set_stage(stage);
    }

    pub(crate) fn enter_battle_viewport(&mut self, label: &str) {
        self.field_plane.hide_for_non_field_mode();
        self.sync_window_plane();
        // Stage coordinates start at the battle frame's origin. Scene bars
        // must follow this camera change on the first loading frame too.
        self.align_camera();
        self.place_stage_plane();
        self.place_letterbox();
        godot_print!("battle started: {label}");
    }

    pub(crate) fn battle_presentation_active(&self) -> bool {
        self.presenter.borrow().battle_active()
    }

    /// Logs battle presentation teardown after [`PresentationState`] closed
    /// the battle stage; the caller's single plane sync restores field, stage,
    /// and window planes at the updated camera.
    pub(crate) fn restore_field_after_battle_close(&mut self) {
        godot_print!("battle presentation ended");
    }
}
