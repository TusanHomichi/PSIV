//! Upload the battle's complete 320×224 surface. The loader and normal
//! battle share one GPU texture. Presentation state and asset preparation
//! live in `psiv_frame::presenter::PresentationState` (`Stage`).

use godot::classes::{INode2D, ImageTexture, Node2D, Sprite2D};
use godot::prelude::*;

use psiv_frame::battle::stage::{Effect, Stage};
use psiv_frame::surface::Surface;
use psiv_runtime::{CommandMenuView, MenuView, PartyStatus};

use crate::SharedPresentation;

pub(crate) const BATTLE_FRAME_WIDTH: f32 = psiv_frame::WIDTH as f32;
pub(crate) const BATTLE_FRAME_HEIGHT: f32 = psiv_frame::HEIGHT as f32;

/// The battle display node, its reusable GPU texture, and a read-only handle
/// to the shared [`psiv_frame::presenter::PresentationState`].
#[derive(GodotClass)]
#[class(base=Node2D)]
pub(crate) struct BattleScreen {
    base: Base<Node2D>,
    presenter: Option<SharedPresentation>,
    plane: Surface,
    plane_texture: Option<Gd<ImageTexture>>,
    display: Option<Gd<Sprite2D>>,
}

#[godot_api]
impl INode2D for BattleScreen {
    fn init(base: Base<Node2D>) -> Self {
        BattleScreen {
            base,
            presenter: None,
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
    /// Attaches the shared read-only presentation handle for probes and draws.
    pub(crate) fn set_presenter(&mut self, presenter: SharedPresentation) {
        self.presenter = Some(presenter);
    }

    /// Hides the display sprite and node without dropping the reusable GPU
    /// texture.
    pub(crate) fn hide_display(&mut self) {
        self.hide_plane();
        self.base_mut().set_visible(false);
    }

    fn hide_plane(&mut self) {
        if let Some(display) = self.display.as_mut() {
            display.set_visible(false);
        }
    }

    /// Repaints and uploads `stage` when `updated` is true, or hides the
    /// display sprite when `stage` is not drawable. Never mutates `stage`.
    pub(crate) fn sync_from_stage(&mut self, stage: &Stage, updated: bool) -> Option<String> {
        self.base_mut().set_visible(stage.active());
        if updated {
            if let Err(error) = stage.draw(&mut self.plane) {
                self.hide_plane();
                return Some(error);
            }
            self.upload();
        } else if !stage.drawable() {
            self.hide_plane();
        }
        None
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

    pub(crate) fn cache_reports(&self) -> Vec<crate::named_caches::CacheReport> {
        vec![crate::named_caches::CacheReport::textures(
            "battle_plane",
            self.plane_texture.iter(),
            1,
        )]
    }

    /// Machine-readable summary of the command surface, for the native input
    /// drivers (`PSIV_DEBUG_ROUTE=1`, `Field::debug_play_state`).
    pub(crate) fn debug_menu(&self, stage: &Stage) -> serde_json::Value {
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
        self.presenter
            .as_ref()
            .and_then(|presenter| presenter.borrow().stage().enabled_bodies())
            .map_or(-1, |count| count as i32)
    }

    #[func]
    fn debug_loading(&self) -> bool {
        self.presenter
            .as_ref()
            .is_some_and(|presenter| presenter.borrow().stage().loading())
    }
}

/// The debug probe's `menu` object, spelled the way the native drivers parse
/// it.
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
