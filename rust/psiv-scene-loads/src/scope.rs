//! `scene-scope`: every registered scene and what it loads and starts, read
//! off the compiled registry rather than the Rust source, for the Python
//! tools that scope a stretch of the game by scene (`oracle/sweep/
//! route_abilities.py`, `tests/event_census.py`). No ROM is read.

use psiv_pack::presentation::{SCENE_METADATA, SceneMeta, SceneRefs};
use serde::Serialize;

/// One registered scene, in `SCENES` order.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct ScopeRow {
    /// The module under `rust/psiv-core/src/scenes/` that defines it.
    pub module: &'static str,
    /// Its static.
    pub symbol: &'static str,
    /// The `Event_*`/`Cutscene_*` label.
    pub name: &'static str,
    /// The `Event_Index` that selects it.
    pub event: u16,
    /// Every `LoadMap` map, in op order.
    pub maps: Vec<u16>,
    /// Every `LoadFlightMap` table, in op order: no map id, the flight table
    /// keys its row at run time.
    pub flight_legs: Vec<String>,
    /// Every `StartBattle` event battle index, in op order.
    pub battles: Vec<u16>,
}

impl ScopeRow {
    fn of(meta: &SceneMeta) -> Self {
        let refs = SceneRefs::of(meta.scene.ops);
        Self {
            module: meta.module,
            symbol: meta.symbol,
            name: meta.scene.name,
            event: meta.scene.event.0,
            maps: refs.maps,
            flight_legs: refs
                .flight_legs
                .iter()
                .map(|leg| format!("{leg:?}"))
                .collect(),
            battles: refs.battles,
        }
    }
}

/// Every registered scene, in `SCENES` order.
pub fn scene_scope() -> Vec<ScopeRow> {
    SCENE_METADATA.iter().map(ScopeRow::of).collect()
}

#[cfg(test)]
mod tests {
    use super::scene_scope;

    #[test]
    fn every_scene_is_listed_in_registry_order_with_its_loads_and_battles() {
        let rows = scene_scope();
        assert_eq!(rows.len(), psiv_pack::presentation::SCENE_METADATA.len());
        let sabotage = rows
            .iter()
            .find(|row| row.symbol == "SPACESHIP_SABOTAGE")
            .unwrap();
        assert_eq!(
            (sabotage.module, sabotage.name, sabotage.event),
            ("post_zio_cutscenes", "Cutscene_SpaceshipSabotage", 0x800E)
        );
        // Its Cancel path puts the party back through the flight table, which
        // names no map; the battle is the one it starts.
        assert_eq!(sabotage.flight_legs, ["Return"]);
        assert_eq!(sabotage.battles, [8]);
        // A late Dezolis scene names the file that defines it.
        let air_castle = rows
            .iter()
            .find(|row| row.symbol == "AIR_CASTLE_ARRIVAL")
            .unwrap();
        assert_eq!(air_castle.module, "dezo_campaign_late");
        let order: Vec<_> = rows.iter().map(|row| row.name).collect();
        let expected: Vec<_> = psiv_pack::presentation::SCENE_METADATA
            .iter()
            .map(|meta| meta.scene.name)
            .collect();
        assert_eq!(order, expected);
    }
}
