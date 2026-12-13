//! Upload the battle's complete 320×224 surface. The loader and normal
//! battle share one GPU texture. Presentation state and asset preparation
//! live in `psiv_frame::battle::stage::Stage`.

use godot::classes::{INode2D, ImageTexture, Node2D, Sprite2D};
use godot::prelude::*;

use psiv_data::DialogueSet;
use psiv_frame::battle::stage::{BattleDriver, BattleStep, Effect, Stage};
use psiv_frame::surface::Surface;
use psiv_runtime::{BattleFrame, CommandMenuView, GameOverFrame, MenuView, PartyStatus, Session};

use super::BattleSetup;
use crate::pack_assets::PackAssets;

pub(crate) const BATTLE_FRAME_WIDTH: f32 = psiv_frame::WIDTH as f32;
pub(crate) const BATTLE_FRAME_HEIGHT: f32 = psiv_frame::HEIGHT as f32;

/// The battle display node, its reusable GPU texture, and the shared presenter.
#[derive(GodotClass)]
#[class(base=Node2D)]
pub(crate) struct BattleScreen {
    base: Base<Node2D>,
    pack_assets: PackAssets,
    stage: Stage,
    plane: Surface,
    plane_texture: Option<Gd<ImageTexture>>,
    display: Option<Gd<Sprite2D>>,
}

#[godot_api]
impl INode2D for BattleScreen {
    fn init(base: Base<Node2D>) -> Self {
        BattleScreen {
            base,
            pack_assets: PackAssets::default(),
            stage: Stage::default(),
            plane: Surface::default(),
            plane_texture: None,
            display: None,
        }
    }

    fn ready(&mut self) {
        self.base_mut().set_z_index(100);
        self.base_mut().set_visible(false);
        let mut display = Sprite2D::new_alloc();
        display.set_centered(false);
        display.set_visible(false);
        self.base_mut().add_child(&display);
        self.display = Some(display);
    }
}

impl BattleScreen {
    /// Loads the battle art and the dialogue chrome/font conventions.
    pub(crate) fn configure(
        &mut self,
        assets: &PackAssets,
        set: &DialogueSet,
        command_art: psiv_data::CommandUiArt,
    ) {
        self.release_stage();
        self.pack_assets = assets.clone();
        self.stage = super::art::loaded(Stage::load_with(
            assets.overlay(),
            assets,
            set,
            &command_art,
        ))
        .unwrap_or_default();
    }

    pub(crate) fn begin(&mut self, setup: &BattleSetup) -> bool {
        self.release_stage();
        if super::art::loaded(self.stage.begin(&self.pack_assets, setup)).is_none() {
            return false;
        }
        self.sync_visibility();
        true
    }

    pub(crate) fn observe_session(
        &mut self,
        session: &Session,
        battle: Option<BattleFrame>,
        game_over: Option<GameOverFrame>,
    ) -> BattleStep {
        let mut step = self
            .stage
            .observe_session(&self.pack_assets, session, battle, game_over);
        self.sync_surface(&mut step);
        step
    }

    pub(crate) fn observe_battle_frame(
        &mut self,
        session: &Session,
        battle: BattleFrame,
    ) -> BattleStep {
        let mut step = self
            .stage
            .observe_battle_frame(&self.pack_assets, session, battle);
        self.sync_surface(&mut step);
        step
    }

    pub(crate) fn advance_fixture(&mut self) -> BattleStep {
        let mut step = self.stage.advance_fixture(&self.pack_assets);
        self.sync_surface(&mut step);
        step
    }

    pub(crate) fn active(&self) -> bool {
        self.stage.active()
    }

    pub(crate) fn driver(&self, session: Option<&Session>) -> BattleDriver {
        self.stage.driver(session)
    }

    /// Keep a single reusable texture, dropping all the outgoing formation's
    /// poses, attack sheets, overlay clocks and loader state.
    pub(crate) fn release_stage(&mut self) {
        self.stage.reset();
        self.hide_plane();
        self.base_mut().set_visible(false);
    }

    fn hide_plane(&mut self) {
        if let Some(display) = self.display.as_mut() {
            display.set_visible(false);
        }
    }

    fn sync_visibility(&mut self) {
        let active = self.stage.active();
        self.base_mut().set_visible(active);
    }

    fn sync_surface(&mut self, step: &mut BattleStep) {
        self.sync_visibility();
        if step.updated {
            if let Err(error) = self.stage.draw(&mut self.plane) {
                step.error.get_or_insert(error);
                self.hide_plane();
                return;
            }
            self.upload();
        } else if !self.stage.drawable() {
            self.hide_plane();
        }
    }

    fn upload(&mut self) {
        let Some(display) = self.display.as_mut() else {
            return;
        };
        let Some(texture) = crate::plane::upload(&self.plane, &mut self.plane_texture) else {
            display.set_visible(false);
            godot_error!("battle: cannot upload the composed frame");
            return;
        };
        display.set_texture(&texture);
        display.set_visible(true);
    }

    pub(crate) fn present(&mut self, frame: BattleFrame) {
        if let Err(error) = self
            .stage
            .present(&self.pack_assets, frame, &mut self.plane)
        {
            godot_error!("battle: {error}");
            self.hide_plane();
            return;
        }
        self.sync_visibility();
        self.upload();
    }

    pub(crate) fn overlay_clocks(&self) -> Vec<(usize, u8)> {
        self.stage.overlay_clocks()
    }

    pub(crate) fn cache_reports(&self) -> Vec<crate::named_caches::CacheReport> {
        vec![crate::named_caches::CacheReport::textures(
            "battle_plane",
            self.plane_texture.iter(),
            1,
        )]
    }

    /// Machine-readable summary of the command surface, for the native input
    /// drivers (`PSIV_DEBUG_ROUTE=1`, `Field::debug_play_state`).
    ///
    /// The shape is the one the drivers have always read: `ready`, `finishing`,
    /// `message`, the COMD cursor as `cursor`, and `menu` — `null` on the main
    /// options, the command window's own lists otherwise. Each attack
    /// reports the effect the painter used and the actual number of
    /// children attached to the shared display sprite.
    pub(crate) fn debug_menu(&self) -> serde_json::Value {
        let view = self.stage.view();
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
            "enemies": self.stage.enemies()
                .map(|enemy| {
                    let (attack, tint) = match enemy.effect {
                        Some(Effect::Sheet) => (Some("sheet"), [255;4]),
                        Some(Effect::Flash(tint)) => (Some("flash"), tint),
                        None => (None, [255;4]),
                    };
                    serde_json::json!({
                        "fighter": enemy.fighter.get(),
                        "enemy_id": enemy.enemy_id,
                        "attack": attack,
                        "attack_elapsed": enemy.elapsed,
                        "tint": tint,
                        "children": self.display.as_ref().map(|n| n.get_child_count()),
                    })
                }).collect::<Vec<_>>(),
        })
    }
}

#[godot_api]
impl BattleScreen {
    /// Expensive verification probe. The rendering server's dummy
    /// backend retains the initial image, so only a live renderer can
    /// supply evidence of later uploads.
    #[func]
    fn debug_upload_matches(&self) -> bool {
        self.display
            .as_ref()
            .filter(|node| node.is_visible_in_tree())
            .and_then(|node| node.get_texture())
            .and_then(|texture| texture.get_image())
            .is_some_and(|image| image.get_data().as_slice() == self.plane.rgba())
    }

    /// The enabled bodies can still be masked by a loader row.
    #[func]
    fn debug_enabled_bodies(&self) -> i32 {
        self.stage.enabled_bodies().map_or(-1, |count| count as i32)
    }

    #[func]
    fn debug_loading(&self) -> bool {
        self.stage.loading()
    }
}

/// The debug probe's `menu` object, spelled the way the native drivers parse
/// it.
///
/// `null` unless the per-character command window is open — that is the
/// contract the drivers' own loops read (`tools/native/native_battle_recovery.gd`,
/// and the campaign drivers retired in commit 138da9f: a null `menu` with `ready` true
/// is the COMD/MACR/RUN window, and they press accept to open it). `page` keeps
/// Rust's own `Debug` spelling of the runtime's page enum (`"Actions"`,
/// `"Targets(Technique(31))"`), which is what those drivers compare against.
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
