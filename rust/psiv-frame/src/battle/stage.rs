//! A prepared battle and its last presentation sample. Only observing a
//! new loop iteration can advance a body. An upload or a comparison can
//! read the same frame any number of times.

use std::collections::BTreeMap;

use psiv_core::battle::{FighterId, Side};
use psiv_data::{CommandUiArt, DamageDigitArt, DialogueSet, PackOverlay};
use psiv_runtime::{AttackView, BattleView};

use super::art::{BattleArt, Pictures as Source};
use super::attack::{self, Attack, AttackSheets};
use super::enemy::EnemyBody;
use super::geometry::enemy_sprite_origin;
use super::party::PartyPlane;
use super::setup::BattleSetup;
use super::{BattleChrome, CommandTiles, DrawList, Pictures};
use crate::surface::{Sheet, Surface};

/// Changes to one slot, including what happens when Fusion or a form
/// change reloads it. A missing status leaves the current body in place.
pub struct EnemyCue<'a> {
    pub replacement: Option<(u16, u8)>,
    pub visible: Option<bool>,
    pub attack: Option<&'a AttackView>,
}

#[must_use]
pub fn enemy_cue(view: &BattleView, fighter: FighterId, current: u16) -> EnemyCue<'_> {
    let status = view.enemies.iter().find(|e| e.fighter == fighter.get());
    EnemyCue {
        replacement: status
            .filter(|e| e.enemy_id != current)
            .and_then(|e| Some((e.enemy_id, e.position?))),
        visible: status.map(|e| e.visible),
        attack: view.attacks.iter().find(|a| a.event.actor == fighter),
    }
}

struct Enemy {
    fighter: FighterId,
    id: u16,
    at: [i32; 2],
    visible: bool,
    body: EnemyBody,
    sheets: Option<AttackSheets<Sheet>>,
    attack: Option<AttackView>,
}

impl Enemy {
    fn new(
        art: &BattleArt,
        assets: &PackOverlay,
        fighter: FighterId,
        id: u16,
        position: u8,
        phase: usize,
    ) -> Result<Self, String> {
        let (w, h) = art
            .enemy_size(id)
            .ok_or_else(|| format!("no size for enemy {id}"))?;
        let (x, y) = enemy_sprite_origin(position, w, h);
        Ok(Self {
            fighter,
            id,
            at: [x, y],
            visible: true,
            body: art.enemy_body(assets, id, position, phase)?,
            sheets: art.enemy_attack(assets, id, position)?,
            attack: None,
        })
    }

    fn sample(&self) -> Option<Attack<'_, Sheet>> {
        attack::sample(self.attack.as_ref()?, self.sheets.as_ref())
    }

    fn paint_attack(&self, out: &mut Surface, high: bool) -> Result<(), String> {
        if let Some(Attack::Sheet { pictures, position }) = self.sample() {
            let sheet = if high { &pictures.high } else { &pictures.low };
            let at = [
                self.at[0]
                    .checked_add(position[0])
                    .ok_or("attack x overflow")?,
                self.at[1]
                    .checked_add(position[1])
                    .ok_or("attack y overflow")?,
            ];
            out.sprite(sheet, at, false, None);
        }
        Ok(())
    }
}

/// The battle stage at 320 by 224, including its window and cursor plane.
/// The field, the upload interval and the shell's display effects have
/// separate lifetimes. Use [`super::loading::Loading`] during upload.
pub struct Stage<'a> {
    assets: &'a PackOverlay,
    art: &'a BattleArt,
    background: Sheet,
    party: PartyPlane,
    enemies: Vec<Enemy>,
    anchors: BTreeMap<u8, u8>,
    chrome: BattleChrome,
    commands: CommandTiles,
    windows: Option<DrawList>,
}

impl<'a> Stage<'a> {
    /// When a stage was already prepared during upload, keep that setup's
    /// position and phase. A directly started battle uses its own phase.
    pub fn prepare(
        assets: &'a PackOverlay,
        art: &'a BattleArt,
        dialogue: &DialogueSet,
        setup: &BattleSetup,
    ) -> Result<Self, String> {
        let pictures = Pictures {
            strip: assets.sheet(&dialogue.window.png)?,
            font: assets.sheet("dialogue/menu_font.png")?,
            damage: DamageDigitArt::load_overlay(assets).map_err(|e| e.to_string())?,
        };
        let command_art = CommandUiArt::load_overlay(assets).map_err(|e| e.to_string())?;
        let commands = CommandTiles::new(&command_art).ok_or("invalid command art")?;
        let lines = art.window_lines();
        let chrome = match setup.vehicle_index {
            Some(id) => BattleChrome::mounted(
                &pictures,
                dialogue,
                &lines,
                &command_art,
                id,
                art.vehicle_line_3(id)
                    .ok_or_else(|| format!("no palette for vehicle {id}"))?,
            ),
            None => BattleChrome::on_foot(&pictures, dialogue, &lines),
        }
        .ok_or("invalid battle window art")?;
        let mut anchors = BTreeMap::new();
        let mut enemies = Vec::with_capacity(setup.enemies.len());
        for actor in &setup.enemies {
            let id = actor.fighter_id;
            let fighter = FighterId::new(id)
                .filter(|f| f.side() == Side::Enemy)
                .ok_or_else(|| format!("invalid enemy fighter {id}"))?;
            if anchors.insert(id, actor.position).is_some() {
                return Err(format!("duplicate enemy fighter {id}"));
            }
            enemies.push(Enemy::new(
                art,
                assets,
                fighter,
                actor.enemy_id,
                actor.position,
                setup.enemy_animation_phase_ticks,
            )?);
        }
        Ok(Self {
            assets,
            art,
            background: art.background(assets, setup.background)?,
            party: PartyPlane::load(art, assets, setup)?,
            enemies,
            anchors,
            chrome,
            commands,
            windows: None,
        })
    }

    /// The caller supplies the session's loop signal. Advance the old
    /// pieces first (`GameMode_Battle`, ps4.asm:947-966). A replacement
    /// starts with fresh timers and a new freeze takes effect afterwards.
    pub fn observe(
        &mut self,
        view: &BattleView,
        advance_enemy_overlays: bool,
    ) -> Result<(), String> {
        self.windows = None;
        for enemy in &mut self.enemies {
            if advance_enemy_overlays {
                enemy.body.advance();
            }
            let fighter = enemy.fighter;
            let cue = enemy_cue(view, fighter, enemy.id);
            if let Some((id, position)) = cue.replacement {
                *enemy = Enemy::new(self.art, self.assets, fighter, id, position, 0)?;
                self.anchors.insert(fighter.get(), position);
            }
            if let Some(visible) = cue.visible {
                enemy.visible = visible;
            }
            enemy
                .body
                .set_frozen_piece(cue.attack.and_then(|a| a.frozen_overlay));
            enemy.attack = cue.attack.cloned();
        }
        self.party.observe(view, self.art, self.assets)?;
        let windows = self.chrome.draw_list(view, &self.anchors);
        if !windows.unknown_skills.is_empty() {
            return Err(format!(
                "unknown vehicle skills {:?}",
                windows.unknown_skills
            ));
        }
        self.windows = Some(windows);
        Ok(())
    }

    /// Produce the last observed frame without touching any clock. A
    /// rejected view or invalid blit cannot leave a previous result visible.
    pub fn draw(&self, out: &mut Surface) -> Result<(), String> {
        if let Err(error) = self.paint(out) {
            out.clear();
            return Err(error);
        }
        Ok(())
    }

    fn paint(&self, out: &mut Surface) -> Result<(), String> {
        let windows = self.windows.as_ref().ok_or("no accepted battle view")?;
        out.pixels_mut().fill([0, 0, 0, 255]);
        out.sprite(&self.background, [0, 0], false, None);
        paint_sprites(out, &self.enemies, &self.party)?;
        self.chrome
            .paint(windows, &self.commands, out)
            .map_err(|bad| format!("cannot draw battle window {bad:?}"))
    }
}

fn paint_sprites(out: &mut Surface, enemies: &[Enemy], party: &PartyPlane) -> Result<(), String> {
    let visible = || enemies.iter().filter(|e| e.visible);
    for enemy in visible() {
        let tint = match enemy.sample() {
            Some(Attack::Flash(tint)) => Some(tint),
            _ => None,
        };
        out.sprite(enemy.body.picture(), enemy.at, false, tint);
    }
    // All bodies come before any attack objects. A hidden body
    // hides its attack children too. See layout::attack_layer_offset.
    for enemy in visible() {
        enemy.paint_attack(out, false)?;
    }
    party.paint(out);
    for enemy in visible() {
        enemy.paint_attack(out, true)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
