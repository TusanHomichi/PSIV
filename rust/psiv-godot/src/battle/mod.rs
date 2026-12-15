//! Battle presentation bridge.
//!
//! `psiv_frame::presenter::PresentationState` owns the battle [`Stage`],
//! loading-to-battle handoff, enemy overlay clocks and close/game-over
//! decisions. This module configures pack battle art, manages Godot field
//! visibility / camera viewport switches around battle entry and close, and
//! hooks debug battle fixtures.

mod art;
mod fixtures;
mod ui;

pub(crate) use ui::{BATTLE_FRAME_HEIGHT, BATTLE_FRAME_WIDTH, BattleScreen};

use std::rc::Rc;

use godot::prelude::*;

use psiv_data::{BattleFiles, CommandUiArt, DialogueSet};
use psiv_frame::battle::setup::BattleSetup;
use psiv_frame::battle::stage::{BattleDriver, Stage};
use psiv_frame::presenter::HostEffects;
use psiv_runtime::{BattleFrame, BattleView, Session};

use super::Field;

pub(super) struct FieldVisibility {
    canvas: bool,
    dialogue: bool,
}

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

    /// Enables the session's battle seam, installs the shared [`Stage`] on
    /// [`Field::presenter`], and creates the [`BattleScreen`] upload node.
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

        let mut screen = BattleScreen::new_alloc();
        screen.set_z_index(100);
        screen.bind_mut().set_presenter(Rc::clone(&self.presenter));
        self.base_mut().add_child(&screen);
        self.battle_screen = Some(screen);
    }

    /// The debug selectors' entry: starts `formation` as an ordinary encounter
    /// battle through the session (`PSIV_DEBUG_BATTLE=<formation>`,
    /// `PSIV_DEBUG_VEHICLE_BATTLE`).
    pub(crate) fn start_random_battle(&mut self, formation: u16) {
        let Some(battle) = self
            .session
            .as_mut()
            .map(|session| session.debug_battle(formation))
        else {
            return;
        };
        let Some(session) = self.session.as_ref() else {
            return;
        };
        let effects =
            self.presenter
                .borrow_mut()
                .observe_battle_frame(&self.pack_assets, session, battle);
        self.apply_host_effects(effects);
    }

    /// Installs a sessionless static battle fixture onto the shared [`Stage`]
    /// and switches the Godot viewport into battle coordinates.
    pub(super) fn begin_battle_fixture_presentation(
        &mut self,
        setup: BattleSetup,
        view: BattleView,
        label: &str,
    ) {
        if self.battle_screen.is_none() {
            godot_error!("battle started without a BattleScreen node");
            return;
        }
        let result = self.presenter.borrow_mut().begin_battle_fixture(
            &self.pack_assets,
            self.session.as_ref(),
            &setup,
            view,
        );
        self.finish_battle_fixture_presentation(result, label);
    }

    /// Installs a live session-backed battle fixture onto the shared [`Stage`]
    /// bound to the active session's battle identity, and switches the Godot
    /// viewport into battle coordinates.
    pub(super) fn begin_session_battle_fixture_presentation(
        &mut self,
        setup: BattleSetup,
        start_frame: BattleFrame,
        label: &str,
    ) {
        if self.battle_screen.is_none() {
            godot_error!("battle started without a BattleScreen node");
            return;
        }
        let Some(session) = self.session.as_ref() else {
            godot_error!("session battle fixture started without a session");
            return;
        };
        let result = self.presenter.borrow_mut().begin_session_battle_fixture(
            &self.pack_assets,
            session,
            &setup,
            start_frame,
        );
        self.finish_battle_fixture_presentation(result, label);
    }

    fn finish_battle_fixture_presentation(
        &mut self,
        result: Result<HostEffects, String>,
        label: &str,
    ) {
        match result {
            Ok(effects) => {
                self.enter_battle_viewport(label);
                self.sync_battle_screen(effects.battle.updated);
            }
            Err(error) => {
                if let Some(screen) = self.battle_screen.as_mut() {
                    screen.bind_mut().hide_display();
                }
                godot_error!("battle: {error}");
            }
        }
    }

    pub(crate) fn enter_battle_viewport(&mut self, label: &str) {
        self.hide_field_for_battle();
        // Stage coordinates start at the battle frame's origin. Scene bars
        // must follow this camera change on the first loading frame too.
        if let Some(camera) = self.camera.as_mut() {
            camera.set_position(Vector2::new(
                BATTLE_FRAME_WIDTH / 2.0,
                BATTLE_FRAME_HEIGHT / 2.0,
            ));
        }
        self.place_letterbox();
        godot_print!("battle started: {label}");
    }

    pub(crate) fn sync_battle_screen(&mut self, updated: bool) {
        let state = self.presenter.borrow();
        let stage = state.stage();
        let error = self
            .battle_screen
            .as_mut()
            .and_then(|screen| screen.bind_mut().sync_from_stage(stage, updated));
        drop(state);
        if let Some(error) = error {
            godot_error!("battle: {error}");
        }
    }

    pub(crate) fn battle_driver(&self) -> BattleDriver {
        self.presenter.borrow().driver(self.session.as_ref())
    }

    pub(crate) fn battle_presentation_active(&self) -> bool {
        self.presenter.borrow().battle_active()
    }

    fn hide_field_for_battle(&mut self) {
        if self.battle_field_visibility.is_some() {
            return;
        }
        let visibility = FieldVisibility {
            canvas: hide_opt(self.field_plane.sprite_mut()),
            dialogue: hide_opt(&mut self.dialogue),
        };
        self.battle_field_visibility = Some(visibility);
    }

    /// Restores hidden field nodes and clears the battle display node after
    /// [`psiv_frame::presenter::PresentationState`] closed the battle stage.
    pub(crate) fn restore_field_after_battle_close(&mut self) {
        if let Some(screen) = self.battle_screen.as_mut() {
            screen.bind_mut().hide_display();
        }
        if let Some(visibility) = self.battle_field_visibility.take() {
            restore_opt(self.field_plane.sprite_mut(), visibility.canvas);
            restore_opt(&mut self.dialogue, visibility.dialogue);
        }
        godot_print!("battle presentation ended");
    }
}

trait VisibilityNode {
    fn is_node_visible(&self) -> bool;
    fn set_node_visible(&mut self, visible: bool);
}

macro_rules! impl_visibility_node {
    ($($ty:ty),* $(,)?) => {
        $(
            impl VisibilityNode for $ty {
                fn is_node_visible(&self) -> bool {
                    self.is_visible()
                }

                fn set_node_visible(&mut self, visible: bool) {
                    self.set_visible(visible);
                }
            }
        )*
    };
}

impl_visibility_node!(
    Gd<godot::classes::Sprite2D>,
    Gd<crate::dialogue::DialogueWindow>,
);

fn hide_opt<T: VisibilityNode>(slot: &mut Option<T>) -> bool {
    slot.as_mut().is_some_and(|node| {
        let was = node.is_node_visible();
        node.set_node_visible(false);
        was
    })
}

fn restore_opt<T: VisibilityNode>(slot: &mut Option<T>, was: bool) {
    if let Some(node) = slot.as_mut() {
        node.set_node_visible(was);
    }
}
