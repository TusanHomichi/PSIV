//! Godot-side battle composition: the node, its sprites and its clock.
//!
//! This node is deliberately a dumb presentation surface. It never rolls,
//! subtracts HP, chooses a target, or awards anything. It draws the runtime's
//! [`BattleView`] — the command window, the narration page, the status strip,
//! the damage block — and advances the art clocks that have no game meaning
//! (the idle enemy overlay animation). Attack layers draw runtime ages.
//!
//! The split from `psiv-godot/src/battle/`'s single 1,000-line file:
//!
//! - `build.rs` builds the background, enemy and party sprites for a setup;
//! - `draw.rs` uploads the battle draw list from `psiv-frame`;
//! - this file owns the node, its art, and the idle overlay clock.

mod build;
mod draw;
mod load;

use std::collections::BTreeMap;

use godot::classes::{INode2D, ImageTexture, Node2D, Sprite2D};
use godot::prelude::*;

use psiv_core::battle::FighterId;
use psiv_data::DialogueSet;
use psiv_runtime::{BattleView, CommandMenuView, MenuView, PartyStatus};

use super::BattleSetup;
use super::art::BattleArt;
use super::attack::EnemySprite;
use super::chrome::{BattleChrome, WindowArt};
use crate::pack_assets::PackAssets;

use psiv_frame::battle::geometry::{BATTLE_CELL_PIXELS, PARTY_COLUMNS, PARTY_ROW_Y};
use psiv_frame::battle::window_lines::WindowLines;

pub(crate) const BATTLE_FRAME_WIDTH: f32 = psiv_frame::WIDTH as f32;
pub(crate) const BATTLE_FRAME_HEIGHT: f32 = psiv_frame::HEIGHT as f32;
const BATTLE_BACKGROUND_WIDTH: i32 = 512;
const BATTLE_BACKGROUND_HEIGHT: i32 = 192;

pub(super) struct PartySprite {
    fighter: FighterId,
    node: Gd<Sprite2D>,
    idle: Gd<ImageTexture>,
    attack: Option<Gd<ImageTexture>>,
}

/// The battle presentation node owned by [`super::super::Field`].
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
    /// Each `Vehicle_Index`'s panel (`loc_740E`), in its line 3.
    vehicle_panels: BTreeMap<u16, super::vehicle_panel::VehiclePanel>,
    /// The command icon and cursor art, built as the planes ask for it.
    tiles: super::tiles::CommandTiles,
    background: Option<Gd<Sprite2D>>,
    load: Option<load::LoadingStage>,
    enemy_nodes: Vec<EnemySprite>,
    party_nodes: Vec<PartySprite>,
    enemy_textures: BTreeMap<(u16, u8), Gd<ImageTexture>>,
    enemy_positions: BTreeMap<u8, u8>,
    /// The Zol slugs' Fusion pieces: the frames and the two sprites that draw
    /// the view's `fusion` (built with the stage, freed with it).
    fusion_frames: Vec<super::art::FusionFrame>,
    fusion_nodes: Vec<Gd<Sprite2D>>,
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
            vehicle_panels: BTreeMap::new(),
            tiles: super::tiles::CommandTiles::default(),
            background: None,
            load: None,
            enemy_nodes: Vec::new(),
            party_nodes: Vec::new(),
            enemy_textures: BTreeMap::new(),
            enemy_positions: BTreeMap::new(),
            fusion_frames: Vec::new(),
            fusion_nodes: Vec::new(),
            vehicle_index: None,
            view: None,
        }
    }

    fn ready(&mut self) {
        self.base_mut().set_z_index(100);
        self.base_mut().set_visible(false);
        // The black stage backing must sit BELOW the art children: a
        // CanvasItem's own draw() paints at its z, and the art nodes use
        // negative relative z — a draw_rect here covered the entire stage
        // (found via the self-screenshot loop). A ColorRect child at z -30
        // backs everything instead.
        let mut backing = godot::classes::ColorRect::new_alloc();
        backing.set_position(Vector2::ZERO);
        backing.set_size(Vector2::new(BATTLE_FRAME_WIDTH, BATTLE_FRAME_HEIGHT));
        backing.set_color(Color::BLACK);
        backing.set_z_index(-30);
        self.base_mut().add_child(&backing);
    }

    fn draw(&mut self) {
        draw::compose(self);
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
        self.art = match BattleArt::load(assets) {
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
        self.chrome = BattleChrome::build(assets, set, &lines, WindowArt::OnFoot);
        if self.chrome.is_none() {
            godot_error!("battle: dialogue chrome/font art failed to load");
        }
        self.mounted_chromes = self
            .art
            .as_ref()
            .map(|art| mounted_chromes(assets, set, art, &lines, &command_art))
            .unwrap_or_default();
        self.vehicle_panels = self
            .art
            .as_ref()
            .map(|art| vehicle_panels(art, &command_art))
            .unwrap_or_default();
        self.tiles = super::tiles::CommandTiles::new(command_art);
    }

    /// Rebuilds the art for one battle and shows the node.
    ///
    /// The runtime has already started the battle and produced this frame's
    /// view; [`BattleScreen::set_view`] hands it over immediately after.
    pub(crate) fn begin(&mut self, setup: BattleSetup) {
        self.clear_sprites();
        self.enemy_positions.clear();
        if let Some(vehicle) = setup.vehicle_index
            && !self.mounted_chromes.contains_key(&vehicle)
        {
            godot_error!("battle: no mounted window art for Vehicle_Index {vehicle}");
        }
        if let Some(vehicle) = setup.vehicle_index
            && !self.vehicle_panels.contains_key(&vehicle)
        {
            godot_error!("battle: no panel art for Vehicle_Index {vehicle}");
        }
        self.vehicle_index = setup.vehicle_index;
        self.view = None;
        self.build_background(&setup);
        self.build_enemies(&setup.enemies, setup.enemy_animation_phase_ticks);
        self.build_party(&setup);
        self.base_mut().set_visible(true);
        self.base_mut().queue_redraw();
    }

    /// Takes this frame's view: applies the visibility and pose cues it
    /// carries, and hands the node what to draw.
    pub(crate) fn set_view(&mut self, view: BattleView) {
        for status in &view.enemies {
            if let Some(position) = status.position
                && self.enemy_nodes.iter().any(|enemy| {
                    enemy.fighter.get() == status.fighter && enemy.enemy_id != status.enemy_id
                })
            {
                self.reseat_enemy(status.fighter, status.enemy_id, position);
            }
            if let Some(enemy) = self
                .enemy_nodes
                .iter_mut()
                .find(|enemy| enemy.fighter.get() == status.fighter)
            {
                enemy.node.set_visible(status.visible);
            }
        }
        // The party's own sprites are never hidden by a battle, so a revive
        // needs nothing here: the node was never taken away.
        // The runtime says which party bodies the plane holds: the cartridge
        // clears the party rows as a per-character window opens
        // (`Battle_OpenCharComd`, `ps4.asm:2099-2101`: `loc_E4C` clears,
        // `loc_E64` restores the saved enemy rows, `loc_EB6` draws one body)
        // and a body returns as its owner acts.
        for party in &mut self.party_nodes {
            party.node.set_visible(
                view.shown
                    .as_ref()
                    .is_none_or(|shown| shown.contains(&party.fighter.get())),
            );
        }
        self.restore_party_pose();
        for actor in &view.poses {
            self.set_party_pose(*actor, true);
        }
        for enemy in &mut self.enemy_nodes {
            let attack = view
                .attacks
                .iter()
                .find(|attack| attack.event.actor == enemy.fighter);
            if let Some(animation) = enemy.animation.as_mut()
                && let Some(texture) =
                    animation.set_frozen_piece(attack.and_then(|attack| attack.frozen_overlay))
            {
                enemy.node.set_texture(&texture);
            }
            enemy.set_attack(
                view.attacks
                    .iter()
                    .find(|attack| attack.event.actor == enemy.fighter),
            );
        }
        for attack in &view.attacks {
            if let Some((target, pivot_x)) = attack.target_x
                && let Some(party) = self
                    .party_nodes
                    .iter_mut()
                    .find(|party| party.fighter == target)
            {
                // The party sheet's pivot is its centre (48-pixel canvas).
                party
                    .node
                    .set_position(Vector2::new(f32::from(pivot_x) - 24.0, PARTY_ROW_Y as f32));
            }
        }
        self.draw_fusion(&view.fusion);
        // The plane is drawn from the view alone (`draw::compose`); `begin`
        // redraws for a new stage.
        let changed = self.view.as_ref() != Some(&view);
        self.view = Some(view);
        if changed {
            self.base_mut().queue_redraw();
        }
    }

    /// The first enemy's overlay clocks, for the capture log: the oracle's
    /// `Enemy_Sprites` words say the same thing about the cartridge.
    pub(crate) fn overlay_clocks(&self) -> Vec<(usize, u8)> {
        self.enemy_nodes
            .first()
            .and_then(|enemy| enemy.animation.as_ref())
            .map(super::enemy_overlay::EnemyAnimation::clocks)
            .unwrap_or_default()
    }

    /// The battle stage's first-use caches (#92): the command tiles and the
    /// enemy bodies, at most one per enemy record and CRAM line (1 or 2).
    pub(crate) fn cache_reports(&self) -> Vec<crate::named_caches::CacheReport> {
        vec![
            self.tiles.cache_report(),
            crate::named_caches::CacheReport::textures(
                "battle_enemy_textures",
                self.enemy_textures.values(),
                self.art.as_ref().map_or(0, |art| art.enemy_count() * 2),
            ),
        ]
    }

    /// The frame's view, once the runtime has produced one.
    pub(crate) fn view(&self) -> Option<&BattleView> {
        self.view.as_ref()
    }

    /// Advances the art clocks that carry no game state: the enemy overlay
    /// animation. Attack layers use the runtime view instead.
    pub(crate) fn advance_animation(&mut self) {
        for enemy in &mut self.enemy_nodes {
            if let Some(animation) = enemy.animation.as_mut()
                && let Some(texture) = animation.advance()
            {
                enemy.node.set_texture(&texture);
            }
        }
    }

    /// Machine-readable summary of the command surface, for the native input
    /// drivers (`PSIV_DEBUG_ROUTE=1`, `Field::debug_play_state`).
    ///
    /// The shape is the one the drivers have always read: `ready`, `finishing`,
    /// `message`, the COMD cursor as `cursor`, and `menu` — `null` on the main
    /// options, the command window's own lists otherwise. `enemies` is each
    /// enemy body's attack state (`EnemySprite::debug_attack`).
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
            "enemies": self
                .enemy_nodes
                .iter()
                .map(EnemySprite::debug_attack)
                .collect::<Vec<_>>(),
        })
    }

    fn restore_party_pose(&mut self) {
        for party in &mut self.party_nodes {
            party.node.set_texture(&party.idle);
            let column = PARTY_COLUMNS[usize::from(party.fighter.get() - 1)];
            party.node.set_position(Vector2::new(
                column as f32 * BATTLE_CELL_PIXELS as f32,
                PARTY_ROW_Y as f32,
            ));
        }
    }

    fn set_party_pose(&mut self, fighter: FighterId, attack: bool) {
        if fighter.side() != psiv_core::battle::Side::Party {
            return;
        }
        let Some(party) = self
            .party_nodes
            .iter_mut()
            .find(|party| party.fighter == fighter)
        else {
            return;
        };
        if attack {
            if let Some(texture) = party.attack.as_ref() {
                party.node.set_texture(texture);
            }
        } else {
            party.node.set_texture(&party.idle);
        }
    }
}

/// The windows of each vehicle `art` has a CRAM line 3 for: `lines` with that
/// line 3 and `loc_7634`'s mounted line 2, framed with `command_art`'s mounted
/// tiles. A vehicle whose chrome cannot be built is named and left out.
fn mounted_chromes(
    assets: &PackAssets,
    set: &DialogueSet,
    art: &BattleArt,
    lines: &WindowLines,
    command_art: &psiv_data::CommandUiArt,
) -> BTreeMap<u16, BattleChrome> {
    let Some(mounted) = command_art.mounted_window.as_ref() else {
        godot_error!("battle: the command art has no mounted window art; rebuild the pack");
        return BTreeMap::new();
    };
    art.vehicle_indices()
        .filter_map(|vehicle| {
            let line_3 = art.vehicle_line_3(vehicle)?;
            let lines = lines.mounted(line_3, mounted.line_2_fill, mounted.line_2_ink);
            let chrome = BattleChrome::build(assets, set, &lines, WindowArt::Mounted(command_art));
            if chrome.is_none() {
                godot_error!(
                    "battle: mounted window art for Vehicle_Index {vehicle} failed to build"
                );
            }
            Some((vehicle, chrome?))
        })
        .collect()
}

/// Each `Vehicle_Index`'s panel from the pack's `vehicle_panels`, drawn in
/// that vehicle's line 3. `psiv-data` refuses a pack without them.
fn vehicle_panels(
    art: &BattleArt,
    command_art: &psiv_data::CommandUiArt,
) -> BTreeMap<u16, super::vehicle_panel::VehiclePanel> {
    art.vehicle_indices()
        .filter_map(|vehicle| {
            let panel = command_art.vehicle_panel(vehicle)?;
            let line_3 = art.vehicle_line_3(vehicle)?;
            let built = super::vehicle_panel::VehiclePanel::build(panel, &line_3);
            if built.is_none() {
                godot_error!("battle: the panel for Vehicle_Index {vehicle} failed to build");
            }
            Some((vehicle, built?))
        })
        .collect()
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
