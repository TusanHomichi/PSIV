//! Upload a sampled enemy attack as two priority children or a body tint.
//! Duration, motion, and the flash decision live in psiv_frame::battle::attack.

use super::enemy_overlay::EnemyAnimation;
use godot::classes::Sprite2D;
use godot::prelude::*;
use psiv_core::battle::FighterId;
use psiv_frame::battle::{
    attack::{Attack, Priorities, sample},
    layout::attack_layer_offset,
};
use psiv_runtime::AttackView;

/// One enemy body and its already-decoded idle overlay animation.
pub(super) struct EnemySprite {
    pub(super) fighter: FighterId,
    /// The enemy record the body was built for: a Fusion changes it.
    pub(super) enemy_id: u16,
    pub(super) node: Gd<Sprite2D>,
    pub(super) animation: Option<EnemyAnimation>,
    pub(super) attack: Option<EnemyAttackState>,
}

pub(super) struct EnemyAttackState {
    id: u64,
    elapsed: u16,
    // Flash-only attacks do not allocate nodes (#92). A sheet always
    // has both priorities, even when one side happens to be empty.
    layers: Option<Priorities<Gd<Sprite2D>>>,
}

fn attach(node: &mut Gd<Sprite2D>, high: bool) -> Gd<Sprite2D> {
    let mut layer = Sprite2D::new_alloc();
    layer.set_centered(false);
    layer.set_z_index(attack_layer_offset(high));
    node.add_child(&layer);
    layer
}

impl EnemySprite {
    /// Draw at the absolute runtime age. Consecutive identical attacks
    /// have distinct identities and release the previous children.
    pub(super) fn set_attack(&mut self, view: Option<&AttackView>) {
        let Some(view) = view else {
            self.clear_attack();
            return;
        };
        let sheets = self
            .animation
            .as_ref()
            .and_then(|animation| animation.attack.as_ref());
        let Some(draw) = sample(view, sheets) else {
            self.clear_attack();
            return;
        };
        let layered = matches!(draw, Attack::Sheet { .. });
        if self
            .attack
            .as_ref()
            .is_some_and(|current| current.id != view.id || current.layers.is_some() != layered)
        {
            Self::release(&mut self.node, &mut self.attack);
        }
        let current = self.attack.get_or_insert_with(|| EnemyAttackState {
            id: view.id,
            elapsed: view.elapsed,
            layers: layered.then(|| Priorities {
                low: attach(&mut self.node, false),
                high: attach(&mut self.node, true),
            }),
        });
        current.elapsed = view.elapsed;
        match draw {
            Attack::Sheet {
                pictures,
                position: [x, y],
            } => {
                let pair = current
                    .layers
                    .as_mut()
                    .expect("a sheet has both priorities");
                let position = Vector2::new(x as f32, y as f32);
                pair.low.set_texture(&pictures.low);
                pair.high.set_texture(&pictures.high);
                pair.low.set_position(position);
                pair.high.set_position(position);
            }
            Attack::Flash([r, g, b, a]) => {
                self.node.set_self_modulate(Color::from_rgba8(r, g, b, a))
            }
        }
    }

    /// The attack this body is drawing now, for the native drivers
    /// (`BattleScreen::debug_menu`): `attack` is `null` between attacks,
    /// `"sheet"` while a sheet layer draws and `"flash"` while the body is only
    /// tinted; `tint` is the body's `self_modulate` as 8-bit RGBA and
    /// `children` its child count (a sheet uses two priority children; the flash
    /// branch adds none). `tools/verify_native_flash_attack.py` reads it.
    pub(super) fn debug_attack(&self) -> serde_json::Value {
        let attack = self.attack.as_ref().map(|attack| {
            if attack.layers.is_some() {
                "sheet"
            } else {
                "flash"
            }
        });
        let tint = self.node.get_self_modulate();
        serde_json::json!({
            "fighter": self.fighter.get(),
            "enemy_id": self.enemy_id,
            "attack": attack,
            "attack_elapsed": self.attack.as_ref().map(|attack| attack.elapsed),
            "tint": [tint.r8(), tint.g8(), tint.b8(), tint.a8()],
            "children": self.node.get_child_count(),
        })
    }

    pub(super) fn clear_attack(&mut self) {
        Self::release(&mut self.node, &mut self.attack);
    }

    fn release(node: &mut Gd<Sprite2D>, attack: &mut Option<EnemyAttackState>) {
        if let Some(mut pair) = attack.take().and_then(|current| current.layers) {
            pair.low.queue_free();
            pair.high.queue_free();
        }
        node.set_self_modulate(Color::from_rgba8(255, 255, 255, 255));
    }
}
