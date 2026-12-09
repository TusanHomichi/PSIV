//! Compile-time symbolic identifier table for scene scripts (`F-10`).
//!
//! Lowers human-readable map, item, sound, dialogue-tree, and formation names
//! (e.g. `Piata`, `Monomate`, `Title`) to their retail `u8`/`u16` IDs at
//! parse/compile time with zero runtime overhead.

use std::collections::BTreeMap;

use crate::diagnostics::suggest_closest;
use crate::{BattleFiles, GameData};

/// Compile-time lookup table mapping symbolic identifiers to retail numeric IDs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SceneSymbolTable {
    maps: BTreeMap<String, u16>,
    items: BTreeMap<String, u8>,
    sounds: BTreeMap<String, u8>,
    dialogue_trees: BTreeMap<String, u8>,
    formations: BTreeMap<String, u16>,
}

impl SceneSymbolTable {
    /// Creates an empty symbol table.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Populates map, sound, and dialogue-tree symbols from a loaded [`GameData`].
    #[must_use]
    pub fn from_game_data(data: &GameData) -> Self {
        Self::from_pack(data, None)
    }

    /// Populates map, sound, dialogue-tree, item, and formation symbols from
    /// loaded [`GameData`] and optional [`BattleFiles`].
    #[must_use]
    pub fn from_pack(data: &GameData, battle: Option<&BattleFiles>) -> Self {
        let mut table = Self::new();

        for (map_id, record) in data.maps() {
            if let Some(symbol) = &record.symbol
                && !symbol.is_empty()
            {
                table.maps.entry(symbol.clone()).or_insert(map_id.0);
            }
        }

        for record in data.sound().music_records() {
            if !record.symbol.is_empty() {
                table
                    .sounds
                    .entry(record.symbol.clone())
                    .or_insert(record.id);
                if let Some(short) = record.symbol.strip_prefix("Music_")
                    && !short.is_empty()
                {
                    table.sounds.entry(short.to_owned()).or_insert(record.id);
                }
            }
        }
        for record in data.sound().sfx_records() {
            if !record.symbol.is_empty() {
                table
                    .sounds
                    .entry(record.symbol.clone())
                    .or_insert(record.id);
                if let Some(short) = record.symbol.strip_prefix("SFX_")
                    && !short.is_empty()
                {
                    table.sounds.entry(short.to_owned()).or_insert(record.id);
                }
            }
        }

        if let Some(dialogue) = data.dialogue() {
            for tree in &dialogue.trees.trees {
                if !tree.label.is_empty() {
                    table
                        .dialogue_trees
                        .entry(tree.label.clone())
                        .or_insert(tree.tree);
                }
            }
        }

        if let Some(battle) = battle {
            for item in &battle.equipment.items {
                if !item.symbol.is_empty() {
                    table.items.entry(item.symbol.clone()).or_insert(item.id);
                }
            }
            for formation in &battle.formations.formations {
                if let Some(id) = formation.id {
                    table
                        .formations
                        .entry(format!("formation_{id}"))
                        .or_insert(id);
                }
            }
            for formation in &battle.formations.boss_formations {
                if let Some(idx) = formation.event_battle_index {
                    table.formations.entry(format!("boss_{idx}")).or_insert(idx);
                }
            }
        }

        table
    }

    /// Registers a map symbol alias.
    pub fn insert_map(&mut self, name: impl Into<String>, id: u16) -> &mut Self {
        self.maps.insert(name.into(), id);
        self
    }

    /// Registers an item symbol alias.
    pub fn insert_item(&mut self, name: impl Into<String>, id: u8) -> &mut Self {
        self.items.insert(name.into(), id);
        self
    }

    /// Registers a sound or music track symbol alias.
    pub fn insert_sound(&mut self, name: impl Into<String>, id: u8) -> &mut Self {
        self.sounds.insert(name.into(), id);
        self
    }

    /// Registers a dialogue tree symbol alias.
    pub fn insert_dialogue_tree(&mut self, name: impl Into<String>, tree: u8) -> &mut Self {
        self.dialogue_trees.insert(name.into(), tree);
        self
    }

    /// Registers a battle formation / event-battle symbol alias.
    pub fn insert_formation(&mut self, name: impl Into<String>, index: u16) -> &mut Self {
        self.formations.insert(name.into(), index);
        self
    }

    /// Builder variant of [`Self::insert_map`].
    #[must_use]
    pub fn with_map(mut self, name: impl Into<String>, id: u16) -> Self {
        self.insert_map(name, id);
        self
    }

    /// Builder variant of [`Self::insert_item`].
    #[must_use]
    pub fn with_item(mut self, name: impl Into<String>, id: u8) -> Self {
        self.insert_item(name, id);
        self
    }

    /// Builder variant of [`Self::insert_sound`].
    #[must_use]
    pub fn with_sound(mut self, name: impl Into<String>, id: u8) -> Self {
        self.insert_sound(name, id);
        self
    }

    /// Builder variant of [`Self::insert_dialogue_tree`].
    #[must_use]
    pub fn with_dialogue_tree(mut self, name: impl Into<String>, tree: u8) -> Self {
        self.insert_dialogue_tree(name, tree);
        self
    }

    /// Builder variant of [`Self::insert_formation`].
    #[must_use]
    pub fn with_formation(mut self, name: impl Into<String>, index: u16) -> Self {
        self.insert_formation(name, index);
        self
    }

    /// Resolves a map symbol to its `u16` map ID, or returns the closest suggestion.
    pub fn resolve_map(&self, name: &str) -> Result<u16, Option<&str>> {
        lookup_symbol(&self.maps, name)
    }

    /// Resolves an item symbol to its `u8` item ID, or returns the closest suggestion.
    pub fn resolve_item(&self, name: &str) -> Result<u8, Option<&str>> {
        lookup_symbol(&self.items, name)
    }

    /// Resolves a sound or music track symbol to its `u8` sound ID, or returns the closest suggestion.
    pub fn resolve_sound(&self, name: &str) -> Result<u8, Option<&str>> {
        lookup_symbol(&self.sounds, name)
    }

    /// Resolves a dialogue tree symbol to its 1-based `u8` tree ID, or returns the closest suggestion.
    pub fn resolve_dialogue_tree(&self, name: &str) -> Result<u8, Option<&str>> {
        lookup_symbol(&self.dialogue_trees, name)
    }

    /// Resolves a formation symbol to its `u16` index, or returns the closest suggestion.
    pub fn resolve_formation(&self, name: &str) -> Result<u16, Option<&str>> {
        lookup_symbol(&self.formations, name)
    }
}

fn lookup_symbol<'a, T: Copy>(
    map: &'a BTreeMap<String, T>,
    needle: &str,
) -> Result<T, Option<&'a str>> {
    if let Some(&val) = map.get(needle) {
        return Ok(val);
    }
    // Case-insensitive exact fallback when unambiguous.
    let mut ci_match: Option<T> = None;
    let mut ci_count = 0usize;
    for (k, &v) in map {
        if k.eq_ignore_ascii_case(needle) {
            ci_match = Some(v);
            ci_count += 1;
        }
    }
    if ci_count == 1
        && let Some(val) = ci_match
    {
        return Ok(val);
    }
    Err(suggest_closest(needle, map.keys().map(String::as_str)))
}
