//! A prepared battle and its last presentation sample. Only observing a
//! new loop iteration can advance a body. An upload or a comparison can
//! read the same frame any number of times.

use std::collections::BTreeMap;

use psiv_core::battle::{FighterId, Side};
use psiv_data::{CommandUiArt, DamageDigitArt, DialogueSet, PackOverlay};
use psiv_runtime::{AttackView, BattleFrame, BattleView};

use super::art::{BattleArt, Pictures as Source};
use super::attack::{self, Attack, AttackSheets};
use super::enemy::EnemyBody;
use super::loading::{Loading, Plane};
use super::party::PartyPlane;
use super::setup::BattleSetup;
use super::{BattleChrome, CommandTiles, DrawList, Pictures};
use crate::surface::{Sheet, Surface};

/// Changes to one slot, including what happens when Fusion or a form
/// change reloads it. A missing status leaves the current body in place.
struct EnemyCue<'a> {
    pub replacement: Option<(u16, u8)>,
    pub visible: Option<bool>,
    pub attack: Option<&'a AttackView>,
}

#[must_use]
fn enemy_cue(view: &BattleView, fighter: FighterId, current: u16) -> EnemyCue<'_> {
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
        assets: &impl Source,
        fighter: FighterId,
        id: u16,
        position: u8,
        phase: usize,
    ) -> Result<Self, String> {
        let (at, body) = art.placed_enemy(assets, id, position, phase)?;
        Ok(Self {
            fighter,
            id,
            at,
            visible: true,
            body,
            sheets: match art.enemy_attack(assets, id, position) {
                Ok(sheets) => sheets,
                Err(error) => {
                    assets.invalid_art(error)?;
                    None
                }
            },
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

/// The parts of a battle that change with the formation or an observed
/// frame. The client can reuse its window art across encounters and supply
/// its native image decoder, while tests can open the same pack directly.
pub struct BattleCanvas {
    background: Option<Sheet>,
    party: PartyPlane,
    enemies: Vec<Enemy>,
    anchors: BTreeMap<u8, u8>,
    windows: Option<DrawList>,
}

/// The battle stage at 320 by 224, including its window and cursor plane.
/// The field, the upload interval and the shell's display effects have
/// separate lifetimes. Use [`super::loading::Loading`] during upload.
pub struct Stage<'a> {
    assets: &'a PackOverlay,
    art: &'a BattleArt,
    canvas: BattleCanvas,
    chrome: BattleChrome,
    commands: CommandTiles,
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
        Ok(Self {
            assets,
            art,
            canvas: BattleCanvas::prepare(assets, art, setup)?,
            chrome,
            commands,
        })
    }

    /// Consume one runtime frame. The returned view can still supply
    /// diagnostics without allowing another update for the same loop.
    pub fn observe(&mut self, frame: BattleFrame) -> Result<BattleView, String> {
        self.canvas
            .observe(self.assets, self.art, &self.chrome, frame)
    }

    /// Repaint the last observed frame without advancing any clock.
    pub fn draw(&self, out: &mut Surface) -> Result<(), String> {
        self.canvas.draw(out, &self.chrome, &self.commands)
    }
}

/// One enemy's live paint parameters for native diagnostics. A sheet has
/// separate high and low priorities. A flash only tints the body.
pub struct EnemyDraw {
    pub fighter: FighterId,
    pub enemy_id: u16,
    pub visible: bool,
    pub effect: Option<Effect>,
    pub elapsed: Option<u16>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    Sheet,
    Flash([u8; 4]),
}

impl Enemy {
    fn draw_state(&self) -> EnemyDraw {
        let effect = self.sample().map(|sample| match sample {
            Attack::Sheet { .. } => Effect::Sheet,
            Attack::Flash(tint) => Effect::Flash(tint),
        });
        EnemyDraw {
            fighter: self.fighter,
            enemy_id: self.id,
            visible: self.visible,
            effect,
            elapsed: self
                .attack
                .as_ref()
                .filter(|_| effect.is_some())
                .map(|a| a.elapsed),
        }
    }
}

impl BattleCanvas {
    /// Resolve the formation once, before the loader or the first direct view.
    pub fn prepare(
        assets: &impl Source,
        art: &BattleArt,
        setup: &BattleSetup,
    ) -> Result<Self, String> {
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
            match Enemy::new(
                art,
                assets,
                fighter,
                actor.enemy_id,
                actor.position,
                setup.enemy_animation_phase_ticks,
            ) {
                Ok(enemy) => enemies.push(enemy),
                Err(error) => assets.invalid_art(error)?,
            }
        }
        Ok(Self {
            background: match art.background(assets, setup.background) {
                Ok(picture) => Some(picture),
                Err(error) => {
                    assets.invalid_art(error)?;
                    None
                }
            },
            party: PartyPlane::load(art, assets, setup)?,
            enemies,
            anchors,
            windows: None,
        })
    }

    /// Freeze the exact pose about to roll onto the field. No GPU readback
    /// or second decode is needed to choose the first animation frame.
    pub fn loading(&self) -> Loading {
        Loading {
            background: self
                .background
                .as_ref()
                .map(|sheet| Plane::from_sheet(sheet, [0, 0])),
            enemies: self
                .enemies
                .iter()
                .map(|e| (e.fighter, Plane::from_sheet(e.body.picture(), e.at)))
                .collect(),
        }
    }

    pub fn enemies(&self) -> impl Iterator<Item = EnemyDraw> + '_ {
        self.enemies.iter().map(Enemy::draw_state)
    }

    /// Piece clocks on the first enemy, in cartridge order.
    pub fn overlay_clocks(&self) -> Vec<(usize, u8)> {
        self.enemies
            .first()
            .map_or_else(Vec::new, |e| e.body.clocks())
    }

    /// Advance old pieces before applying the view. A replacement starts
    /// with fresh timers and a new freeze takes effect afterwards.
    pub fn observe(
        &mut self,
        assets: &impl Source,
        art: &BattleArt,
        chrome: &BattleChrome,
        frame: BattleFrame,
    ) -> Result<BattleView, String> {
        self.windows = None;
        let view = super::enemy::observe_loop(frame, self.enemies.iter_mut().map(|e| &mut e.body))?;
        for enemy in &mut self.enemies {
            let fighter = enemy.fighter;
            let cue = enemy_cue(&view, fighter, enemy.id);
            if let Some((id, position)) = cue.replacement {
                match Enemy::new(art, assets, fighter, id, position, 0) {
                    Ok(next) => {
                        *enemy = next;
                        self.anchors.insert(fighter.get(), position);
                    }
                    Err(error) => assets.invalid_art(error)?,
                }
            }
            if let Some(visible) = cue.visible {
                enemy.visible = visible;
            }
            enemy
                .body
                .set_frozen_piece(cue.attack.and_then(|a| a.frozen_overlay));
            enemy.attack = cue.attack.cloned();
        }
        self.party.observe(&view, art, assets)?;
        let windows = chrome.draw_list(&view, &self.anchors);
        if !windows.unknown_skills.is_empty() {
            assets.invalid_art(format!(
                "unknown vehicle skills {:?}",
                windows.unknown_skills
            ))?;
        }
        self.windows = Some(windows);
        Ok(view)
    }

    /// Produce the last observed frame without touching any clock. A
    /// rejected view or invalid blit cannot leave a previous result visible.
    pub fn draw(
        &self,
        out: &mut Surface,
        chrome: &BattleChrome,
        commands: &CommandTiles,
    ) -> Result<(), String> {
        if let Err(error) = self.paint(out, chrome, commands) {
            out.clear();
            return Err(error);
        }
        Ok(())
    }

    fn paint(
        &self,
        out: &mut Surface,
        chrome: &BattleChrome,
        commands: &CommandTiles,
    ) -> Result<(), String> {
        let windows = self.windows.as_ref().ok_or("no accepted battle view")?;
        out.pixels_mut().fill([0, 0, 0, 255]);
        if let Some(background) = &self.background {
            out.sprite(background, [0, 0], false, None);
        }
        paint_sprites(out, &self.enemies, &self.party)?;
        chrome
            .paint(windows, commands, out)
            .map_err(|bad| format!("cannot draw battle window {bad:?}"))
    }
}

fn paint_sprites(out: &mut Surface, enemies: &[Enemy], party: &PartyPlane) -> Result<(), String> {
    let visible = || enemies.iter().filter(|e| e.visible);
    for enemy in visible() {
        let tint = match enemy.draw_state().effect {
            Some(Effect::Flash(tint)) => Some(tint),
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
