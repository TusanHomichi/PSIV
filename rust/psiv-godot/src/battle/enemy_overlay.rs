//! One reusable body texture per animated slot. Replacement pixels and
//! timers live in the same software body the frame comparison draws.

use super::art::{image, loaded, texture};
use crate::pack_assets::PackAssets;
use godot::classes::ImageTexture;
use godot::prelude::*;
use psiv_frame::battle::{art::BattleArt, attack::AttackSheets, enemy::EnemyBody};

pub(super) struct EnemyAnimation {
    body: EnemyBody,
    texture: Gd<ImageTexture>,
    pub(super) attack: Option<AttackSheets<Gd<ImageTexture>>>,
}

impl EnemyAnimation {
    pub(super) fn load(
        index: &BattleArt,
        assets: &PackAssets,
        id: u16,
        position: u8,
        phase: usize,
    ) -> Option<Self> {
        let body = loaded(index.enemy_body(assets, id, position, phase))?;
        let attack = match loaded(index.enemy_attack(assets, id, position))? {
            Some(sheets) => Some(sheets.try_map(|picture| texture(&picture))?),
            None => None,
        };
        if !body.animated() && attack.is_none() {
            return None;
        }
        Some(Self {
            texture: texture(body.picture())?,
            body,
            attack,
        })
    }

    pub(super) fn texture(&self) -> Gd<ImageTexture> {
        self.texture.clone()
    }

    pub(super) fn clocks(&self) -> Vec<(usize, u8)> {
        self.body.clocks()
    }

    fn refresh(&mut self) -> Option<Gd<ImageTexture>> {
        self.texture.update(&image(self.body.picture())?);
        Some(self.texture())
    }

    pub(super) fn advance(&mut self) -> Option<Gd<ImageTexture>> {
        if self.body.advance() {
            self.refresh()
        } else {
            None
        }
    }

    pub(super) fn set_frozen_piece(
        &mut self,
        pose: Option<(usize, usize)>,
    ) -> Option<Gd<ImageTexture>> {
        if self.body.set_frozen_piece(pose) {
            self.refresh()
        } else {
            None
        }
    }
}
