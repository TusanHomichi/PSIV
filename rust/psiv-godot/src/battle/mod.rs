//! Battle presentation bridge.
//!
//! `psiv_frame::presenter::PresentationState` owns the battle [`Stage`],
//! loading-to-battle handoff, enemy overlay clocks and close/game-over
//! decisions. `psiv_frame::stage_plane::StagePlane` composes the 320×224
//! battle surface onto `Field::stage_plane` (`z = 550`). This module
//! configures pack battle art, switches Godot's camera/field visibility around
//! battle entry and close, hooks debug battle fixtures, and formats the
//! read-only `debug_play_state` battle menu snapshot.

mod art;
mod fixtures;

use godot::prelude::*;

use psiv_data::{BattleFiles, CommandUiArt, DialogueSet};
use psiv_frame::battle::setup::BattleSetup;
use psiv_frame::battle::stage::{BattleDriver, Effect, Stage};
use psiv_frame::presenter::HostEffects;
use psiv_runtime::{BattleFrame, BattleView, CommandMenuView, MenuView, PartyStatus, Session};

use super::Field;

pub(crate) const BATTLE_FRAME_WIDTH: f32 = psiv_frame::WIDTH as f32;
pub(crate) const BATTLE_FRAME_HEIGHT: f32 = psiv_frame::HEIGHT as f32;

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
            Ok(_effects) => {
                self.enter_battle_viewport(label);
                self.sync_stage_plane_now();
            }
            Err(error) => {
                self.sync_stage_plane_now();
                godot_error!("battle: {error}");
            }
        }
    }

    pub(crate) fn enter_battle_viewport(&mut self, label: &str) {
        self.field_plane.hide_for_non_field_mode();
        self.sync_window_plane();
        // Stage coordinates start at the battle frame's origin. Scene bars
        // must follow this camera change on the first loading frame too.
        if let Some(camera) = self.camera.as_mut() {
            camera.set_position(Vector2::new(
                BATTLE_FRAME_WIDTH / 2.0,
                BATTLE_FRAME_HEIGHT / 2.0,
            ));
        }
        self.place_stage_plane();
        self.place_letterbox();
        godot_print!("battle started: {label}");
    }

    pub(crate) fn battle_driver(&self) -> BattleDriver {
        self.presenter.borrow().driver(self.session.as_ref())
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

/// Machine-readable summary of the battle command surface, for the native
/// input drivers (`PSIV_DEBUG_ROUTE=1`, `Field::debug_play_state`).
pub(crate) fn battle_debug_menu(stage: &Stage, stage_children: Option<i32>) -> serde_json::Value {
    let view = stage.view();
    let message = view.map(|view| view.message.as_str()).unwrap_or("");
    let finishing = view.is_some_and(|view| view.finishing);
    let ready = view.is_some_and(|view| view.ready);
    let cursor = view.map_or(0, |view| view.cursor);
    let menu = view.and_then(|view| view.menu.as_ref()).and_then(menu_json);
    serde_json::json!({
        "ready": ready,
        "finishing": finishing,
        "message": message,
        "cursor": cursor,
        "menu": menu,
        "enemies": stage.enemies()
            .map(|enemy| {
                let (attack, tint) = match enemy.effect {
                    Some(Effect::Sheet) => (Some("sheet"), [255; 4]),
                    Some(Effect::Flash(tint)) => (Some("flash"), tint),
                    None => (None, [255; 4]),
                };
                serde_json::json!({
                    "fighter": enemy.fighter.get(),
                    "enemy_id": enemy.enemy_id,
                    "attack": attack,
                    "attack_elapsed": enemy.elapsed,
                    "tint": tint,
                    "children": stage_children,
                })
            }).collect::<Vec<_>>(),
    })
}

fn menu_json(menu: &MenuView) -> Option<serde_json::Value> {
    match menu {
        MenuView::Top { .. } | MenuView::Macros { .. } | MenuView::VehicleSkills { .. } => None,
        MenuView::Commands(commands) => Some(commands_json(commands)),
    }
}

fn commands_json(view: &CommandMenuView) -> serde_json::Value {
    serde_json::json!({
        "title": view.title,
        "rows": view.rows.iter().map(|row| serde_json::json!([row.label, row.enabled])).collect::<Vec<_>>(),
        "cursor": view.cursor,
        "page": format!("{:?}", view.page),
        "actor": view.actor,
        "character": view.character,
        "party": part_json(&view.party),
        "enemies": view.enemies,
        "techniques": view.techniques.iter().map(|technique| serde_json::json!({
            "id": technique.id, "name": technique.name, "cost": technique.cost,
            "available": technique.available,
        })).collect::<Vec<_>>(),
        "skills": view.skills.iter().map(|skill| serde_json::json!({
            "id": skill.id, "name": skill.name, "remaining": skill.remaining,
            "available": skill.available,
        })).collect::<Vec<_>>(),
        "targets": view.targets,
    })
}

fn part_json(party: &[PartyStatus]) -> Vec<serde_json::Value> {
    party
        .iter()
        .map(|member| {
            serde_json::json!({
                "id": member.fighter, "name": member.name.as_ref(), "hp": member.hp,
                "max_hp": member.max_hp, "tp": member.tp, "status": member.status,
            })
        })
        .collect()
}
