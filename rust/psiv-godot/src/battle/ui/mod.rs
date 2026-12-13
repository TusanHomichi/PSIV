//! Upload the battle's complete 320×224 surface. The loader and normal
//! battle share one GPU texture. Formation state lives in psiv-frame.

use std::collections::BTreeMap;

use godot::classes::{INode2D, ImageTexture, Node2D, Sprite2D};
use godot::prelude::*;

use psiv_data::DialogueSet;
use psiv_runtime::{BattleFrame, BattleView, CommandMenuView, MenuView, PartyStatus};

use super::BattleSetup;
use crate::pack_assets::PackAssets;
use psiv_frame::battle::art::BattleArt;
use psiv_frame::battle::stage::{BattleCanvas, Effect};
use psiv_frame::battle::{BattleChrome, CommandTiles};
use psiv_frame::surface::Surface;

use psiv_frame::battle::loading::Loading;
use psiv_frame::battle::window_lines::WindowLines;

pub(crate) const BATTLE_FRAME_WIDTH: f32 = psiv_frame::WIDTH as f32;
pub(crate) const BATTLE_FRAME_HEIGHT: f32 = psiv_frame::HEIGHT as f32;

/// The battle display and the mounted resources reused across formations.
#[derive(GodotClass)]
#[class(base=Node2D)]
pub(crate) struct BattleScreen {
    base: Base<Node2D>,
    pack_assets: PackAssets,
    art: Option<BattleArt>,
    chrome: Option<BattleChrome>,
    /// A mounted battle's windows, by `Vehicle_Index`: the vehicle frame and
    /// cursor tiles in the vehicle's CRAM lines. Built with the on-foot one.
    mounted_chromes: BTreeMap<u16, BattleChrome>,
    commands: Option<CommandTiles>,
    plane: Surface,
    plane_texture: Option<Gd<ImageTexture>>,
    display: Option<Gd<Sprite2D>>,
    canvas: Option<BattleCanvas>,
    load: Option<(Loading, psiv_runtime::BattleLoadView)>,
    vehicle_index: Option<u16>,
    /// What the runtime says this frame; the node draws it and decides nothing.
    view: Option<BattleView>,
}

#[godot_api]
impl INode2D for BattleScreen {
    fn init(base: Base<Node2D>) -> Self {
        BattleScreen {
            base,
            pack_assets: PackAssets::default(),
            art: None,
            chrome: None,
            mounted_chromes: BTreeMap::new(),
            commands: None,
            plane: Surface::default(),
            plane_texture: None,
            display: None,
            canvas: None,
            load: None,
            vehicle_index: None,
            view: None,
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
        self.pack_assets = assets.clone();
        self.art = match BattleArt::load(assets.overlay()) {
            Ok(art) => Some(art),
            Err(error) => {
                godot_error!(
                    "battle art failed to load from {}: {error}",
                    assets.display_root()
                );
                None
            }
        };
        // Without the art tables the inks are unknown: lines 0-2 draw black.
        let lines = self.art.as_ref().map_or_else(
            || WindowLines::on_foot(0x0600, [0; 3]),
            BattleArt::window_lines,
        );
        self.chrome = None;
        self.mounted_chromes.clear();
        self.commands = CommandTiles::new(&command_art);
        let Some(pictures) = pictures(assets, set) else {
            godot_error!("battle: window, font or damage pictures failed to load");
            return;
        };
        self.chrome = BattleChrome::on_foot(&pictures, set, &lines);
        if self.chrome.is_none() || self.commands.is_none() {
            godot_error!("battle: window, font or command art failed to build");
        }
        if let Some(art) = &self.art {
            for id in art.vehicle_indices() {
                let mounted = art.vehicle_line_3(id).and_then(|line| {
                    BattleChrome::mounted(&pictures, set, &lines, &command_art, id, line)
                });
                if let Some(chrome) = mounted {
                    self.mounted_chromes.insert(id, chrome);
                } else {
                    godot_error!(
                        "battle: window or panel art for Vehicle_Index {id} failed to build"
                    );
                }
            }
        }
    }

    pub(crate) fn begin(&mut self, mut setup: BattleSetup) -> bool {
        self.release_stage();
        let Some(art) = self.art.as_ref() else {
            return false;
        };
        if setup
            .background
            .and_then(|id| art.background_path_by_index(id))
            .is_none()
        {
            godot_error!(
                "battle background selection has no asset for map {:#05x}; using background 0 provisionally",
                setup.map_id
            );
            setup.background = Some(0);
        }
        let Some(canvas) =
            super::art::loaded(BattleCanvas::prepare(&self.pack_assets, art, &setup))
        else {
            return false;
        };
        self.vehicle_index = setup.vehicle_index;
        self.canvas = Some(canvas);
        self.base_mut().set_visible(true);
        true
    }

    /// Keep a single reusable texture, dropping all the outgoing formation's
    /// poses, attack sheets, overlay clocks and loader state.
    pub(crate) fn release_stage(&mut self) {
        self.finish_loading();
        self.view = None;
        self.canvas = None;
        if let Some(display) = self.display.as_mut() {
            display.set_visible(false);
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

    pub(crate) fn loading(&self) -> bool {
        self.load.is_some()
    }

    pub(crate) fn finish_loading(&mut self) {
        self.load = None;
    }

    pub(crate) fn draw_load(&mut self, view: psiv_runtime::BattleLoadView) {
        let Some(canvas) = self.canvas.as_ref() else {
            return;
        };
        let (pictures, current) = self.load.get_or_insert_with(|| (canvas.loading(), view));
        *current = view;
        pictures.draw(view, &mut self.plane);
        self.upload();
    }

    pub(crate) fn present(&mut self, frame: BattleFrame) {
        self.view = None;
        if let Err(error) = self.compose(frame) {
            godot_error!("battle: {error}");
            if let Some(display) = self.display.as_mut() {
                display.set_visible(false);
            }
            return;
        }
        self.upload();
    }

    fn compose(&mut self, frame: BattleFrame) -> Result<(), String> {
        let chrome = match self.vehicle_index {
            Some(vehicle) => self.mounted_chromes.get(&vehicle),
            None => self.chrome.as_ref(),
        }
        .ok_or_else(|| format!("no battle window art for {:?}", self.vehicle_index))?;
        let art = self.art.as_ref().ok_or("no battle art")?;
        let canvas = self.canvas.as_mut().ok_or("no prepared battle")?;
        let commands = self.commands.as_ref().ok_or("no command sheet")?;
        let view = canvas.observe(&self.pack_assets, art, chrome, frame)?;
        canvas.draw(&mut self.plane, chrome, commands)?;
        self.view = Some(view);
        Ok(())
    }

    pub(crate) fn overlay_clocks(&self) -> Vec<(usize, u8)> {
        self.canvas
            .as_ref()
            .map_or_else(Vec::new, BattleCanvas::overlay_clocks)
    }

    pub(crate) fn cache_reports(&self) -> Vec<crate::named_caches::CacheReport> {
        vec![crate::named_caches::CacheReport::textures(
            "battle_plane",
            self.plane_texture.iter(),
            1,
        )]
    }

    /// The frame's view, once the runtime has produced one.
    pub(crate) fn view(&self) -> Option<&BattleView> {
        self.view.as_ref()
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
        let view = self.view.as_ref();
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
            "enemies": self.canvas.iter().flat_map(BattleCanvas::enemies)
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
        if let Some((loader, view)) = &self.load {
            return loader.visible(*view).count() as i32;
        }
        self.canvas.as_ref().map_or(-1, |canvas| {
            canvas.enemies().filter(|e| e.visible).count() as i32
        })
    }

    #[func]
    fn debug_loading(&self) -> bool {
        self.loading()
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

fn pictures(assets: &PackAssets, set: &DialogueSet) -> Option<psiv_frame::battle::Pictures> {
    use crate::plane::sheet;
    use psiv_frame::battle::Pictures;
    let damage = psiv_data::DamageDigitArt::load_overlay(assets.overlay())
        .inspect_err(|error| {
            godot_error!("battle: damage-number art failed to load: {error}");
        })
        .ok()?;
    Some(Pictures {
        strip: sheet(assets.load_image(&set.window.png)?)?,
        font: sheet(assets.load_menu_font_image()?)?,
        damage,
    })
}
