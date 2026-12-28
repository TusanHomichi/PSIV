//! New-game initialization shared by the title and first-control boot paths.

use psiv_core::{Cell, CharId, Direction, Flag, GameState, StepFrames};
use psiv_data::{GameData, NewGame};

use crate::{BridgeError, Runtime, save};

pub(super) fn initial_state(init: &NewGame) -> GameState {
    let mut game = GameState::new();
    game.set_money(init.money);
    game.set_party(init.party.map(|id| id.map(CharId)));
    game.set_message_speed(init.message_speed);
    game.set_battle_speed(init.battle_speed);
    for id in &init.extended_event_flags {
        game.set(Flag::event(*id))
            .expect("validated initial event flag");
    }
    for id in &init.town_flags {
        game.set(Flag::town(*id))
            .expect("validated initial town flag");
    }
    game
}

impl Runtime {
    /// Constructs the state handed from retail START to `Event_GameStart`.
    /// Call `start_event` after arming battles. Unlike `new`, this does not
    /// pre-set the flags or party that the opening itself must establish.
    pub(crate) fn new_game(
        data: impl Into<std::sync::Arc<GameData>>,
        step_frames: StepFrames,
    ) -> Result<Self, BridgeError> {
        Self::new_game_with_rules(data, step_frames, None)
    }

    /// Constructs the state handed from retail START to `Event_GameStart`,
    /// installing compiled mod rules BEFORE map initialization.
    pub(crate) fn new_game_with_rules(
        data: impl Into<std::sync::Arc<GameData>>,
        step_frames: StepFrames,
        mod_rules: Option<&psiv_data::mods::CompiledRules>,
    ) -> Result<Self, BridgeError> {
        let data = data.into();
        let init = data.new_game().ok_or_else(|| {
            BridgeError::Rejected("pack has no title initializer (game_start.json)".into())
        })?;
        let game = initial_state(init);
        let (cell, facing) = if init.event_index == 0 {
            data.manifest()
                .game_start
                .as_ref()
                .filter(|start| start.map.id == init.scene_map)
                .map(|start| {
                    let cell = Cell::new(start.x_cell as u16, start.y_cell as u16);
                    let facing =
                        crate::geometry::direction_from_facing_byte(u16::from(start.facing.id))
                            .unwrap_or(Direction::Down);
                    (cell, facing)
                })
                .unwrap_or((Cell::new(0, 0), Direction::Down))
        } else {
            // The scene hides the field and places both actors before their
            // first movement. Use a neutral on-map cell for the resident map.
            (Cell::new(0, 0), Direction::Down)
        };
        let placement = save::RuntimePlacement::new(
            init.scene_map,
            cell,
            facing,
            step_frames,
            init.world_index,
            0,
        );
        let followers = game.party_len().saturating_sub(1);
        let mut runtime = save::construct_runtime_with_mods(
            data,
            placement,
            game,
            followers,
            mod_rules,
            std::collections::BTreeMap::new(),
        )?;
        // Title_StartOption clears `$ECEC` before Event_GameStart runs.
        runtime.saved_sound_index = 0;
        Ok(runtime)
    }

    /// Constructs a new-game runtime jumping directly to a mod-defined
    /// `(entry_map, entry_spawn)`, installing compiled mod rules BEFORE map
    /// initialization and passing `spawn_idx` to `field.map_enter`.
    pub(crate) fn new_at_entry_with_rules(
        data: impl Into<std::sync::Arc<GameData>>,
        map_id: u16,
        spawn_idx: u16,
        step_frames: StepFrames,
        mod_rules: Option<&psiv_data::mods::CompiledRules>,
    ) -> Result<Self, BridgeError> {
        let data = data.into();
        let record = data
            .map(psiv_data::MapId(map_id))
            .ok_or(BridgeError::NotPacked(map_id))?;
        let (cell, facing) = resolve_entry_spawn(&data, record, map_id, spawn_idx);
        let mut runtime = Runtime::new_with_rules(
            data,
            map_id,
            cell,
            facing,
            step_frames,
            spawn_idx,
            mod_rules,
        )?;
        if runtime.game.party_len() == 0 {
            let _ = runtime.game.set_party_slot(0, Some(CharId(0)));
        }
        runtime.saved_sound_index = 0;
        Ok(runtime)
    }
}

fn resolve_entry_spawn(
    data: &GameData,
    record: &psiv_data::MapRecord,
    map_id: u16,
    spawn_idx: u16,
) -> (Cell, Direction) {
    if let Some(warp) = data
        .maps()
        .flat_map(|(_, r)| r.warps.iter())
        .filter(|w| w.target.id.0 == map_id)
        .nth(usize::from(spawn_idx))
    {
        let cell = Cell::new(
            warp.destination.x_cell as u16,
            warp.destination.y_cell as u16,
        );
        let facing = warp
            .facing
            .direction()
            .map(|d| match d {
                psiv_data::Direction::Up => Direction::Up,
                psiv_data::Direction::Down => Direction::Down,
                psiv_data::Direction::Left => Direction::Left,
                psiv_data::Direction::Right => Direction::Right,
            })
            .unwrap_or(Direction::Down);
        return (cell, facing);
    }
    if let Some(start) = data.manifest().game_start.as_ref()
        && start.map.id == map_id
    {
        let cell = Cell::new(start.x_cell as u16, start.y_cell as u16);
        let facing = crate::geometry::direction_from_facing_byte(u16::from(start.facing.id))
            .unwrap_or(Direction::Down);
        return (cell, facing);
    }
    if let Ok(field_map) = crate::bridge::field_map(record) {
        let w = field_map.width();
        let h = field_map.height();
        let mut walkable = Vec::new();
        for y in 0..h {
            for x in 0..w {
                let c = Cell::new(x, y);
                if field_map.collision_at(c) == Some(psiv_core::CollisionType::Normal) {
                    walkable.push(c);
                }
            }
        }
        if !walkable.is_empty() {
            let idx = usize::from(spawn_idx).min(walkable.len() - 1);
            let chosen = if spawn_idx == 0 {
                walkable[walkable.len() / 2]
            } else {
                walkable[idx]
            };
            return (chosen, Direction::Down);
        }
    }
    (Cell::new(0, 0), Direction::Down)
}
