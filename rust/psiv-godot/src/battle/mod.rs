//! Battle presentation bridge.
//!
//! The runtime owns the battle: its menu, its beats, its epilogue and its end
//! (`psiv-runtime/src/session/battle/`). This module builds the art for the
//! battle the session started, hands the node the session's view every frame,
//! and advances the idle enemy overlay clock. Attack layers draw the
//! runtime's absolute object ages.
//!
//! The only crossing is [`Frame::battle`](psiv_runtime::Frame::battle): a view
//! to draw, the retail sound cues the frame raised, the battle that began and
//! the frame the presentation closes on.

mod art;
mod fixtures;
mod ui;

pub(crate) use ui::{BATTLE_FRAME_HEIGHT, BATTLE_FRAME_WIDTH, BattleScreen};

use godot::prelude::*;

use psiv_data::{BattleFiles, CommandUiArt};
use psiv_frame::battle::setup::{BattleSetup, fixture_frame};
use psiv_frame::battle::stage::{BattleDriver, BattleStep};
use psiv_runtime::{BattleFrame, BattleView, GameOverFrame, RuntimeEvent, Session};

use super::Field;

/// Who owns the field refresh if this observation closes the stage.
pub(super) enum FieldRefresh {
    /// The field frame already handled events and draws after dialogue sync.
    InFieldFrame,
    /// The separate battle driver passes back the events restoring the field.
    OnClose(Vec<RuntimeEvent>),
}

pub(super) struct FieldVisibility {
    map: bool,
    overlay: bool,
    party: bool,
    vehicle: bool,
    dialogue: bool,
    npcs: Vec<bool>,
    followers: Vec<bool>,
    belts: Vec<bool>,
    temporaries: Vec<(usize, bool)>,
}

impl Field {
    /// Enables the session's battle seam and creates the presentation node.
    ///
    /// Battle art is loaded by the node; battle data is loaded once here and
    /// retained for formation names and positions when a battle starts, and the
    /// session keeps it for every runtime its front door builds afterwards.
    /// The command art comes from the startup pack (`install::StartupPack`),
    /// so a pack without it went to setup before the title.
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
        let mut screen = BattleScreen::new_alloc();
        screen.set_z_index(100);
        screen
            .bind_mut()
            .configure(&self.pack_assets, dialogue, command_art);
        self.base_mut().add_child(&screen);
        self.battle_screen = Some(screen);
    }

    /// Applies host-side effects decided by the shared `psiv_frame` battle
    /// presenter: error logs, retail sound cues, abort on unpresentable start,
    /// viewport entry and field restore on close.
    fn apply_battle_step(&mut self, step: BattleStep, refresh: FieldRefresh) {
        if let Some(fault) = &step.fault {
            godot_error!("{fault}");
        }
        if let Some(error) = &step.error {
            godot_error!("battle: {error}");
        }
        for id in &step.sounds {
            godot_print!("battle SFX dispatch: {id:#04x}");
            self.play_sound(*id);
        }
        if step.abort_battle
            && let Some(session) = self.session.as_mut()
        {
            // The shell cannot draw this battle at all, so it must not leave
            // the fight running unseen: the session ends it the way the
            // shell's own error paths did, and the field keeps the frame.
            session.abort_battle();
        }
        if let Some(entered) = step.entered {
            self.enter_battle_viewport(&entered.label());
        }
        if step.closed {
            self.end_battle_presentation(refresh);
        }
    }

    /// Presents one session step's battle state (entry load, handoff, direct
    /// start, battle frame, abandoned load or game-over hold).
    pub(super) fn present_battle_session(
        &mut self,
        battle: Option<BattleFrame>,
        game_over: Option<GameOverFrame>,
        refresh: FieldRefresh,
    ) {
        let Some((session, screen)) = self.session.as_ref().zip(self.battle_screen.as_mut()) else {
            if let Some(battle) = battle {
                self.report_battle_without_screen(battle);
            }
            return;
        };
        let step = screen
            .bind_mut()
            .observe_session(session, battle, game_over);
        self.apply_battle_step(step, refresh);
    }

    /// Presents what a standalone battle frame produced: its faults, the
    /// retail sound cues it raised, the battle it began, and the view to draw.
    ///
    /// The transition an encounter's screen entry runs is *not* here: the
    /// field frame that starts one runs it where the shell's own encounter
    /// handler did (`present_frame`), so the debug selectors' tick-30 entry
    /// keeps its single transition from the frame top.
    pub(crate) fn present_battle_frame(&mut self, battle: BattleFrame) {
        let Some((session, screen)) = self.session.as_ref().zip(self.battle_screen.as_mut()) else {
            self.report_battle_without_screen(battle);
            return;
        };
        let step = screen.bind_mut().observe_battle_frame(session, battle);
        self.apply_battle_step(step, FieldRefresh::OnClose(Vec::new()));
    }

    fn report_battle_without_screen(&mut self, battle: BattleFrame) {
        if let Some(fault) = &battle.fault {
            godot_error!("{fault}");
        }
        if let Some(view) = battle.view.as_ref() {
            for id in &view.sounds {
                godot_print!("battle SFX dispatch: {id:#04x}");
                self.play_sound(*id);
            }
        }
        if battle.started.is_some() {
            godot_error!("battle started without a BattleScreen node");
            if let Some(session) = self.session.as_mut() {
                session.abort_battle();
            }
        }
    }

    /// The debug selectors' entry: starts `formation` as an ordinary encounter
    /// battle through the session (`PSIV_DEBUG_BATTLE=<formation>`,
    /// `PSIV_DEBUG_VEHICLE_BATTLE`). A real battle starts, and the runtime owns
    /// everything about it.
    pub(crate) fn start_random_battle(&mut self, formation: u16) {
        let Some(frame) = self
            .session
            .as_mut()
            .map(|session| session.debug_battle(formation))
        else {
            return;
        };
        self.present_battle_frame(frame);
    }

    fn begin_battle_presentation(&mut self, setup: BattleSetup, label: &str) -> bool {
        let Some(screen) = self.battle_screen.as_mut() else {
            godot_error!("battle started without a BattleScreen node");
            return false;
        };
        if !screen.bind_mut().begin(&setup) {
            return false;
        }
        self.enter_battle_viewport(label);
        true
    }

    fn enter_battle_viewport(&mut self, label: &str) {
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

    /// Install a diagnostic fixture at its seeded phase.
    fn set_fixture_view(&mut self, view: BattleView) {
        if let Some(screen) = self.battle_screen.as_mut() {
            screen.bind_mut().present(fixture_frame(view));
        }
    }

    pub(crate) fn battle_driver(&self) -> BattleDriver {
        self.battle_screen
            .as_ref()
            .map_or(BattleDriver::Field, |screen| {
                screen.bind().driver(self.session.as_ref())
            })
    }

    /// Drives one presentation frame while a battle owns the field.
    /// Returns `true` when the normal field frame must be skipped.
    ///
    /// The battle's own frame — the RNG tick, the menu, the round, the beats
    /// and the epilogue — runs inside [`Session::frame`], which the field's
    /// frame path calls while the session is in its battle mode. The shared
    /// `psiv_frame` presenter chooses the driver and handles load/handoff,
    /// overlay clocks and close/game-over hold.
    pub(crate) fn drive_battle_if_active(&mut self) -> bool {
        match self.battle_driver() {
            BattleDriver::Field | BattleDriver::GameOverHold => false,
            BattleDriver::Loading => {
                // The stage exists while the session still owns the loader in
                // field mode. Advance that mode, with the idle art clock parked.
                self.drive_game_frame();
                self.place_letterbox();
                true
            }
            BattleDriver::Session => {
                self.drive_battle_frame();
                self.place_letterbox();
                true
            }
            BattleDriver::Fixture => {
                if let Some(screen) = self.battle_screen.as_mut() {
                    let step = screen.bind_mut().advance_fixture();
                    self.apply_battle_step(step, FieldRefresh::OnClose(Vec::new()));
                }
                self.place_letterbox();
                true
            }
        }
    }

    /// One battle frame from the session, presented in the frame's own order.
    fn drive_battle_frame(&mut self) {
        let pad = self.frame_pad();
        let Some(frame) = self.session_frame(pad, true) else {
            return;
        };
        self.present_battle_session(
            frame.battle,
            frame.game_over,
            FieldRefresh::OnClose(frame.events),
        );
        // The frame a defeat's battle closes on is also the fade's first
        // frame: the same frame the shell's own battle driver began it on.
        if let Some(game_over) = frame.game_over {
            self.present_game_over(Some(game_over));
        }
    }

    pub(crate) fn battle_presentation_active(&self) -> bool {
        self.battle_screen
            .as_ref()
            .is_some_and(|screen| screen.bind().active())
    }

    fn hide_field_for_battle(&mut self) {
        if self.battle_field_visibility.is_some() {
            return;
        }
        let visibility = FieldVisibility {
            map: hide_opt(&mut self.map_sprite),
            overlay: hide_opt(&mut self.overlay_sprite),
            party: hide_opt(&mut self.party),
            vehicle: hide_opt(&mut self.vehicle),
            dialogue: hide_opt(&mut self.dialogue),
            npcs: hide_all(&mut self.npc_nodes),
            followers: hide_all(&mut self.follower_nodes),
            belts: hide_all(&mut self.belt_tile_nodes),
            temporaries: self
                .temporary_nodes
                .iter_mut()
                .map(|(&slot, node)| {
                    let was = node.is_node_visible();
                    node.set_node_visible(false);
                    (slot, was)
                })
                .collect(),
        };
        self.battle_field_visibility = Some(visibility);
    }

    /// The frame the presentation closes on: the shared presenter already
    /// dropped the stage, so restore the field nodes, turn off letterbox and
    /// apply the events the session returned `MapRefreshed` through.
    fn end_battle_presentation(&mut self, refresh: FieldRefresh) {
        if let Some(screen) = self.battle_screen.as_mut() {
            screen.bind_mut().release_stage();
        }
        if let Some(visibility) = self.battle_field_visibility.take() {
            restore_opt(&mut self.map_sprite, visibility.map);
            restore_opt(&mut self.overlay_sprite, visibility.overlay);
            restore_opt(&mut self.party, visibility.party);
            restore_opt(&mut self.vehicle, visibility.vehicle);
            restore_opt(&mut self.dialogue, visibility.dialogue);
            restore_all(&mut self.npc_nodes, visibility.npcs);
            restore_all(&mut self.follower_nodes, visibility.followers);
            restore_all(&mut self.belt_tile_nodes, visibility.belts);
            for (slot, was_visible) in visibility.temporaries {
                restore_opt(&mut self.temporary_nodes.get_mut(&slot), was_visible);
            }
        }
        self.set_letterbox(false);
        if let FieldRefresh::OnClose(events) = refresh {
            self.process_events(events);
            self.sample_field(None);
            self.sync_visuals();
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
    crate::view::StripNode,
);

impl VisibilityNode for &mut crate::view::StripNode {
    fn is_node_visible(&self) -> bool {
        self.is_visible()
    }

    fn set_node_visible(&mut self, visible: bool) {
        self.set_visible(visible);
    }
}

impl VisibilityNode for super::view::NpcNode {
    fn is_node_visible(&self) -> bool {
        self.node.is_visible()
    }

    fn set_node_visible(&mut self, visible: bool) {
        self.node.set_visible(visible);
    }
}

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

fn hide_all<T: VisibilityNode>(nodes: &mut [T]) -> Vec<bool> {
    nodes
        .iter_mut()
        .map(|node| {
            let was = node.is_node_visible();
            node.set_node_visible(false);
            was
        })
        .collect()
}

fn restore_all<T: VisibilityNode>(nodes: &mut [T], was: Vec<bool>) {
    for (node, was_visible) in nodes.iter_mut().zip(was) {
        node.set_node_visible(was_visible);
    }
}
