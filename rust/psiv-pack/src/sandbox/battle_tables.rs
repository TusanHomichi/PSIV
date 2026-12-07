//! Battle table and battle art JSON generation for [`super`], typed over
//! `psiv_data` schemas and serialized via [`crate::json::pack_bytes_serialize`].

use std::collections::BTreeMap;

use psiv_core::battle::ELEMENT_NAMES;
use psiv_data::{
    BackgroundArtEntry, Character, CharacterArtEntry, CharacterArtFile, CharacterPaletteFile,
    CharacterPaletteVariant, CharacterPoseEntry, CharactersFile, CommandUiArt, CommandUiTile,
    DamageDigitArt, DerivedStat, EffectTable, ElementRef, EncounterGroup, EncounterGroups,
    EnemiesFile, Enemy, EnemyAi, EnemyAnimationDispatch, EnemyAnimationSfxWrite,
    EnemyAnimationSource, EnemyAnimationTableSource, EnemyArtEntry, EnemyArtFile, EnemyAttack,
    EnemyAttackArtEntry, EnemyAttackArtFile, EnemyAttackMovement, EnemyAttackRuntimeMotion,
    EnemyPaletteFileLayout, EnemyStats, Equipment, EquipmentBonuses, EquipmentFile,
    EquipmentKindRef, EquipmentType, Equipped, FUSION_FRAMES, Formation, FormationEnemy, FusionArt,
    FusionFrame, Initialized, Level, LevelStats, LevelTable, LevelsFile, Loadout,
    MOTAVIA_TERRAIN_ENTRIES, MountedWindowArt, NamedId, Property, Rewards, SkillSlots,
    StatusPortrait, TechniqueSlots, VehiclePanelArt, WeaponElements,
};
use serde::Serialize;

#[derive(Serialize)]
pub(super) struct SandboxFusionArt {
    kind: &'static str,
    #[serde(flatten)]
    art: FusionArt,
}

/// Subset of `EnemyAnimationCensus` matching `packs/sandbox/battle/enemy_animations.json`.
#[derive(Serialize)]
pub(super) struct SandboxAnimationCensus {
    enemy_count: u32,
    distinct_attack_routines: u32,
    exact_sfx: u32,
    generic_sfx: u32,
    frame_sequence_records: u32,
    timed_frame_sequences: u32,
    frame_sequence_deferred: u32,
    movement_deferred: u32,
    flash_timing: u32,
    sprite_sheet_deferred: u32,
}

#[derive(Serialize)]
pub(super) struct SandboxEnemyAnimation {
    enemy_id: u16,
    symbol: &'static str,
    display_name: &'static str,
    routine_offset: &'static str,
    root_object_ids: Vec<u16>,
    object_ids: Vec<u16>,
    sfx_id: u8,
    sfx_name: &'static str,
    dispatch: EnemyAnimationDispatch,
    sfx_writes: Vec<EnemyAnimationSfxWrite>,
    frame_sequence: Option<()>,
    movement_proven: bool,
    flash_timing_proven: bool,
    sprite_sheet_proven: bool,
}

#[derive(Serialize)]
pub(super) struct SandboxEnemyAnimationsFile {
    format_version: u32,
    count: u32,
    source: EnemyAnimationSource,
    animations: Vec<SandboxEnemyAnimation>,
    census: SandboxAnimationCensus,
}

#[derive(Serialize)]
pub(super) struct SandboxAbilitiesFile {
    format_version: u32,
    effects: EffectTable,
    techniques: Vec<()>,
    skills: Vec<()>,
    enemy_skills: Vec<()>,
    item_effects: Vec<()>,
    combos: Vec<()>,
}

#[derive(Serialize)]
pub(super) struct SandboxMapBinding {
    map_id: u16,
    in_table: bool,
    value: u8,
    mode: &'static str,
    group: u32,
}

#[derive(Serialize)]
pub(super) struct SandboxFormationsFile {
    format_version: u32,
    formation_count: u32,
    boss_formation_count: u32,
    formations: Vec<Formation>,
    boss_formations: Vec<Formation>,
    inline_formations: Vec<()>,
    encounter_groups: EncounterGroups,
    map_bindings: Vec<SandboxMapBinding>,
    position_grids: Vec<()>,
}

#[derive(Serialize)]
pub(super) struct SandboxBackgroundSelection {
    event_battle: SandboxIndexes,
    field_map: SandboxFieldMapIndexes,
    motavia_terrain: SandboxIndexes,
    dark_force_2_swap: SandboxSwap,
}

#[derive(Serialize)]
pub(super) struct SandboxIndexes {
    indexes: Vec<u8>,
}

#[derive(Serialize)]
pub(super) struct SandboxFieldMapIndexes {
    indexes: Vec<u8>,
    none: u8,
}

#[derive(Serialize)]
pub(super) struct SandboxSwap {
    from: u8,
    to: u8,
}

#[derive(Serialize)]
pub(super) struct SandboxBackgroundsFile {
    format_version: u32,
    selection: SandboxBackgroundSelection,
    backgrounds: Vec<BackgroundArtEntry>,
}

fn elem_props(value: u8) -> BTreeMap<String, Property> {
    ELEMENT_NAMES
        .iter()
        .map(|&name| (name.to_owned(), Property { value }))
        .collect()
}

pub(super) fn build_enemies_json(version: u32) -> EnemiesFile {
    let enemy = |id: u16, sym: &str, name: &str, hp: u16, atk: u16| Enemy {
        id,
        symbol: sym.to_owned(),
        display_name: Some(name.to_owned()),
        hp,
        stats: EnemyStats {
            strength: 12,
            mental: 6,
            agility: 8,
            dexterity: 8,
            attack: atk,
            defense: 4,
            magic_defense: 2,
        },
        attack: EnemyAttack {
            element: NamedId {
                id: 1,
                name: Some("physical".into()),
            },
            status_effect: NamedId {
                id: 0,
                name: Some("none".into()),
            },
        },
        properties: elem_props(2),
        ai: EnemyAi {
            condition_ids: vec![0; 4],
            conditional_ability_ids: vec![0; 4],
            regular_ability_ids: vec![0; 8],
        },
        rewards: Rewards {
            experience: 15,
            meseta: 20,
        },
    };
    EnemiesFile {
        format_version: version,
        count: 2,
        properties: ELEMENT_NAMES.iter().map(|&s| s.to_owned()).collect(),
        enemies: vec![
            enemy(10, "AzureJelly", "AZURE JELLY", 24, 10),
            enemy(11, "ClockMite", "CLOCK MITE", 32, 13),
        ],
    }
}

pub(super) fn build_enemy_animations_json(
    version: u32,
    digest: &str,
) -> SandboxEnemyAnimationsFile {
    let anim =
        |enemy_id: u16, symbol: &'static str, display_name: &'static str| SandboxEnemyAnimation {
            enemy_id,
            symbol,
            display_name,
            routine_offset: "0x000000",
            root_object_ids: Vec::new(),
            object_ids: Vec::new(),
            sfx_id: 0xA1,
            sfx_name: "Strike",
            dispatch: EnemyAnimationDispatch {
                kind: "Sound_Index".into(),
                rom_offset: "0x000000".into(),
                object_id: None,
            },
            sfx_writes: vec![EnemyAnimationSfxWrite {
                object_id: None,
                rom_offset: "0x000000".into(),
                dispatch: "Sound_Index".into(),
                sound_id: 0xA1,
                sound_name: Some("Strike".into()),
            }],
            frame_sequence: None,
            movement_proven: false,
            flash_timing_proven: false,
            sprite_sheet_proven: false,
        };
    SandboxEnemyAnimationsFile {
        format_version: version,
        count: 2,
        source: EnemyAnimationSource {
            label: "SandboxEnemyAnims".into(),
            rom_offset: "0x000000".into(),
            table_end: "0x000008".into(),
            record_count: 2,
            record_bytes: 4,
            rom_size: 0,
            rom_sha256: digest.to_owned(),
            grand_cross: 0,
            reference_clone: "sandbox".into(),
            reference_grand_cross: 1,
            reference_role: "sandbox".into(),
            tables: vec![EnemyAnimationTableSource {
                name: "SandboxEnemyAnims".into(),
                rom_offset: "0x000000".into(),
                entry_count: 2,
                entry_bytes: 4,
                grand_cross: 0,
            }],
        },
        animations: vec![
            anim(10, "AzureJelly", "AZURE JELLY"),
            anim(11, "ClockMite", "CLOCK MITE"),
        ],
        census: SandboxAnimationCensus {
            enemy_count: 2,
            distinct_attack_routines: 1,
            exact_sfx: 2,
            generic_sfx: 0,
            frame_sequence_records: 0,
            timed_frame_sequences: 0,
            frame_sequence_deferred: 2,
            movement_deferred: 2,
            flash_timing: 0,
            sprite_sheet_deferred: 2,
        },
    }
}

pub(super) fn build_equipment_json(version: u32) -> EquipmentFile {
    let empty_bonuses = EquipmentBonuses {
        strength: 0,
        mental: 0,
        agility: 0,
        dexterity: 0,
        attack: 0,
        defense: 0,
        magic_defense: 0,
    };
    EquipmentFile {
        format_version: version,
        count: 2,
        types: vec![
            EquipmentType {
                kind: 1,
                name: "weapon_single".into(),
                slot: Some("right_hand".into()),
                two_handed: false,
                is_weapon: true,
                multi_target: false,
                equippable: true,
                element_role: Some("attack_element".into()),
            },
            EquipmentType {
                kind: 8,
                name: "consumable".into(),
                slot: None,
                two_handed: false,
                is_weapon: false,
                multi_target: false,
                equippable: false,
                element_role: None,
            },
        ],
        items: vec![
            Equipment {
                id: 1,
                symbol: "IronBlade".into(),
                display_name: Some("IRON BLADE".into()),
                meseta_cost: Some(80),
                kind: EquipmentKindRef {
                    id: 1,
                    name: "weapon_single".into(),
                },
                bonuses: EquipmentBonuses {
                    attack: 8,
                    ..empty_bonuses
                },
                element: ElementRef {
                    id: 1,
                    name: Some("physical".into()),
                    role: Some("attack_element".into()),
                },
                is_weapon: true,
                multi_target: false,
                two_handed: false,
                post_attack_effect_id: None,
                equippable_by_mask: "0xFFFF".into(),
            },
            Equipment {
                id: 125,
                symbol: "Tonic".into(),
                display_name: Some("TONIC".into()),
                meseta_cost: Some(15),
                kind: EquipmentKindRef {
                    id: 8,
                    name: "consumable".into(),
                },
                bonuses: empty_bonuses,
                element: ElementRef {
                    id: 0,
                    name: Some("none".into()),
                    role: None,
                },
                is_weapon: false,
                multi_target: false,
                two_handed: false,
                post_attack_effect_id: None,
                equippable_by_mask: "0x0000".into(),
            },
        ],
    }
}

pub(super) fn build_characters_json(version: u32) -> CharactersFile {
    let stat = |v: u8| DerivedStat {
        base: v,
        modified: v,
    };
    CharactersFile {
        format_version: version,
        count: 1,
        characters: vec![Character {
            character_id: 0,
            symbol: "Robin".into(),
            display_name: Some("ROBIN".into()),
            profession: NamedId {
                id: 0,
                name: Some("Hunter".into()),
            },
            age: 18,
            status_portrait: Some(StatusPortrait {
                png: "battle/art/characters/hero_status.png".into(),
            }),
            level: 1,
            experience: 0,
            hp: 45,
            max_hp: 45,
            tp: 12,
            max_tp: 12,
            stats: LevelStats {
                strength: 14,
                mental: 8,
                agility: 12,
                dexterity: 11,
            },
            properties: elem_props(2),
            equipment: Loadout {
                right_hand: Some(Equipped {
                    item_id: 1,
                    symbol: "IronBlade".into(),
                    display_name: Some("IRON BLADE".into()),
                    kind: 1,
                }),
                left_hand: None,
                head: None,
                body: None,
            },
            techniques: TechniqueSlots::default(),
            skills: SkillSlots::default(),
            initialized: Initialized {
                stats: BTreeMap::from([
                    ("agility".into(), stat(12)),
                    ("dexterity".into(), stat(11)),
                    ("mental".into(), stat(8)),
                    ("strength".into(), stat(14)),
                ]),
                atk_pow: 22,
                dfs_pow: 12,
                magic_dfs: 8,
                element_props: elem_props(2),
                weapon_elements: WeaponElements {
                    right_hand: NamedId {
                        id: 1,
                        name: Some("physical".into()),
                    },
                    left_hand: NamedId {
                        id: 0,
                        name: Some("none".into()),
                    },
                },
            },
        }],
    }
}

pub(super) fn build_levels_json(version: u32) -> LevelsFile {
    let levels: Vec<Level> = (1..=5u16)
        .map(|lvl| Level {
            level: lvl,
            experience_required: u32::from(lvl - 1) * 50,
            hp: 45 + (lvl - 1) * 12,
            tp: 12 + (lvl - 1) * 4,
            stats: LevelStats {
                strength: 14 + (lvl as u8 - 1) * 2,
                mental: 8 + (lvl as u8 - 1),
                agility: 12 + (lvl as u8 - 1) * 2,
                dexterity: 11 + (lvl as u8 - 1),
            },
            new_technique: None,
            new_skill: None,
            skill_uses: [0; 8],
        })
        .collect();
    LevelsFile {
        format_version: version,
        character_count: 1,
        total_records: levels.len() as u32,
        characters: vec![LevelTable {
            character_id: 0,
            character: "Robin".into(),
            starting_level: 1,
            levels,
        }],
    }
}

pub(super) fn build_abilities_json(version: u32) -> SandboxAbilitiesFile {
    SandboxAbilitiesFile {
        format_version: version,
        effects: EffectTable {
            table: "0x000000".into(),
            count: 44,
            bounds_checked: false,
        },
        techniques: Vec::new(),
        skills: Vec::new(),
        enemy_skills: Vec::new(),
        item_effects: Vec::new(),
        combos: Vec::new(),
    }
}

pub(super) fn build_formations_json(version: u32) -> SandboxFormationsFile {
    SandboxFormationsFile {
        format_version: version,
        formation_count: 2,
        boss_formation_count: 0,
        formations: vec![
            Formation {
                id: Some(0),
                event_battle_index: None,
                ambush_chance: 0,
                run_chance: 16,
                can_run: true,
                drop_rate: 16,
                drop_item: Some(125),
                count: 1,
                count_matches_entries: true,
                enemies: vec![FormationEnemy {
                    slot: 1,
                    enemy_id: 10,
                    position: 14,
                }],
            },
            Formation {
                id: Some(1),
                event_battle_index: None,
                ambush_chance: 0,
                run_chance: 16,
                can_run: true,
                drop_rate: 16,
                drop_item: Some(125),
                count: 2,
                count_matches_entries: true,
                enemies: vec![
                    FormationEnemy {
                        slot: 1,
                        enemy_id: 10,
                        position: 10,
                    },
                    FormationEnemy {
                        slot: 2,
                        enemy_id: 11,
                        position: 18,
                    },
                ],
            },
        ],
        boss_formations: Vec::new(),
        inline_formations: Vec::new(),
        encounter_groups: EncounterGroups {
            group_count: 1,
            entries_per_group: 32,
            groups: vec![EncounterGroup {
                group: 0,
                formation_ids: vec![0; 32],
            }],
        },
        map_bindings: vec![SandboxMapBinding {
            map_id: 17,
            in_table: true,
            value: 0,
            mode: "group",
            group: 0,
        }],
        position_grids: Vec::new(),
    }
}

pub(super) fn build_fusion_art_json(version: u32) -> SandboxFusionArt {
    SandboxFusionArt {
        kind: "battle_fusion_art",
        art: FusionArt {
            format_version: version,
            palette_enemy_id: 10,
            frames: (0..FUSION_FRAMES)
                .map(|index| FusionFrame {
                    index,
                    png: format!("battle/art/fusion/{index}.png"),
                    origin: [-24, -32],
                    size: [48, 32],
                })
                .collect(),
        },
    }
}

pub(super) fn build_backgrounds_json(version: u32) -> SandboxBackgroundsFile {
    SandboxBackgroundsFile {
        format_version: version,
        selection: SandboxBackgroundSelection {
            event_battle: SandboxIndexes { indexes: vec![0] },
            field_map: SandboxFieldMapIndexes {
                indexes: vec![0; 32],
                none: 255,
            },
            motavia_terrain: SandboxIndexes {
                indexes: vec![1; MOTAVIA_TERRAIN_ENTRIES],
            },
            dark_force_2_swap: SandboxSwap { from: 255, to: 255 },
        },
        backgrounds: vec![BackgroundArtEntry {
            index: 0,
            png: "battle/art/backgrounds/00_Meadow.png".into(),
        }],
    }
}

pub(super) fn build_command_ui_art(version: u32) -> CommandUiArt {
    let make_tile = |vram_tile: u16| CommandUiTile {
        vram_tile,
        rows: vec!["0".repeat(8); 8],
    };
    let mut palette_line_3 = vec![0u16; 15];
    palette_line_3[14] = 0x0800;
    let tiles: Vec<CommandUiTile> = (0x015Eu16..=0x0183u16).map(make_tile).collect();
    let mounted_tiles: Vec<CommandUiTile> = (0x0196u16..=0x019Eu16).map(make_tile).collect();
    let vehicle_panels: Vec<VehiclePanelArt> = [1u16, 2, 3]
        .into_iter()
        .map(|vehicle_index| VehiclePanelArt {
            vehicle_index,
            tiles: vec![make_tile(0x019F), make_tile(0x01A0)],
            tilemap: vec![vec![0xE000u16 | 0x019Fu16; 40]; 13],
        })
        .collect();
    CommandUiArt {
        format_version: version,
        tile_count: tiles.len(),
        palette_line_3,
        tiles,
        mounted_window: Some(MountedWindowArt {
            tiles: mounted_tiles,
            line_2_fill: 0x0460,
            line_2_ink: 0x08A0,
        }),
        vehicle_panels: Some(vehicle_panels),
    }
}

pub(super) fn build_damage_digit_art(version: u32) -> DamageDigitArt {
    let row = "e".repeat(8);
    let tiles: Vec<CommandUiTile> = (0x05E4u16..=0x05FFu16)
        .map(|vram_tile| CommandUiTile {
            vram_tile,
            rows: vec![row.clone(); 8],
        })
        .collect();
    DamageDigitArt {
        format_version: version,
        tile_count: tiles.len(),
        tiles,
    }
}

pub(super) fn build_battle_enemies_art() -> EnemyArtFile {
    let palette_words = vec![
        "0x0EEE", "0x06AE", "0x024A", "0x0EEE", "0x0000", "0x0000", "0x0000", "0x0000", "0x0000",
        "0x0000", "0x0000",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect::<Vec<_>>();
    let entry = |id: u16| EnemyArtEntry {
        id,
        half_width_cells: 2,
        width_cells: 4,
        height_cells: 4,
        png: "battle/art/enemies/slime.png".into(),
        palette_words: palette_words.clone(),
    };
    EnemyArtFile {
        palette_layout: EnemyPaletteFileLayout {
            first_table_index: 3,
            fixed_colors: BTreeMap::from([
                ("0".into(), "0x0000".into()),
                ("1".into(), "0x0EEE".into()),
                ("2".into(), "0x0444".into()),
            ]),
            ui_color_14: "0x0800".into(),
            index_15_by_cram_line: BTreeMap::from([
                ("1".into(), "0x0000".into()),
                ("2".into(), "0x0000".into()),
            ]),
        },
        enemies: vec![entry(10), entry(11)],
    }
}

pub(super) fn build_enemy_attacks_art() -> EnemyAttackArtFile {
    let entry = |id: u16| EnemyAttackArtEntry {
        id,
        status: "deferred".into(),
        movement: EnemyAttackMovement {
            status: "none".into(),
            runtime: EnemyAttackRuntimeMotion {
                kind: "static".into(),
                initial_offset_pixels: [0, 0],
                step_pixels: [0, 0],
                limit_offset_pixels: None,
            },
        },
        palette_line: None,
        palette_overrides: BTreeMap::new(),
        origin_pixels: None,
        frames: Vec::new(),
    };
    EnemyAttackArtFile {
        enemies: vec![entry(10), entry(11)],
    }
}

pub(super) fn build_battle_characters_art() -> CharacterArtFile {
    CharacterArtFile {
        palette: CharacterPaletteFile {
            variants: vec![CharacterPaletteVariant {
                vehicle_index: 0,
                words: vec!["0x0EEE".into(); 15],
            }],
        },
        characters: vec![CharacterArtEntry {
            id: 0,
            poses: vec![
                CharacterPoseEntry {
                    pose: 0,
                    png: "battle/art/characters/hero_0.png".into(),
                },
                CharacterPoseEntry {
                    pose: 1,
                    png: "battle/art/characters/hero_0.png".into(),
                },
            ],
        }],
    }
}
