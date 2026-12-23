//! Schema layer: typed access to the runtime pack. See docs/RUNTIME_DESIGN.md.
//!
//! The runtime pack is what `psiv-pack <rom> runtime-pack/` (`rust/psiv-pack`)
//! emits: a manifest plus one JSON record per field map. This crate is the only
//! thing in the workspace that knows that format. It deserializes it, validates
//! it, and hands out a [`GameData`] that later layers can treat as already
//! correct.
//!
//! No game logic lives here. `psiv-core` does not depend on this crate; the
//! bridge between them is built on top of both.
//!
//! # Fail-closed
//!
//! Every defect is a hard error. A pack with a version we do not recognise, a
//! missing map file, an undefined collision nibble, a warp pointing at a map
//! that is neither packed nor declared unpacked, an NPC standing outside the
//! map -- all of these stop the load rather than degrading into a half-loaded
//! world. Validation runs on every load and cannot be switched off, because a
//! runtime that tolerates a broken pack stops being a test oracle for the
//! cartridge.
//!
//! ```no_run
//! use psiv_data::{CellPos, GameData, MapId};
//! use std::path::Path;
//!
//! let data = GameData::load(Path::new("runtime-pack"))?;
//! let piata = data.map(MapId(0x010)).expect("Piata is packed");
//!
//! // A doorway is walkable: type 1 does not block, the warp fires on entry.
//! let door = piata.warps[0].source.pos();
//! assert!(!piata.blocks_at(door));
//! assert!(piata.warps_at(door).next().is_some());
//! # Ok::<(), psiv_data::DataError>(())
//! ```

#![forbid(unsafe_code)]
#![warn(missing_docs)]
// Retail records are integers: a float anywhere here is a decoding bug, so the compiler denies it.
#![deny(clippy::float_arithmetic)]

mod battle;
mod camera;
pub mod capture;
mod collision;
pub mod color;
mod data_scene;
pub mod diagnostics;
mod dialogue;
pub mod ending;
mod error;
mod field_objects;
mod fifth;
mod game_data;
mod guild;
mod hex;
mod ids;
mod json_objects;
mod manifest;
mod map;
pub mod mods;
mod new_game;
mod presentation;
pub mod scaffold;
pub mod scene_script;
pub mod settings;
mod ship_menu;
mod shops;
pub mod sound;
mod sound_test;
mod sprites;
pub mod tape_replay;
pub mod tiled;
mod title;
mod travel;

pub use battle::{
    AbilitiesFile, Ability, AbilityTargeting, BATTLE_BACKGROUNDS_PATH, BATTLE_DIRECTORY,
    BackgroundArtEntry, BackgroundArtFile, BattleBackgrounds, BattleFiles, COMMAND_UI_ART_PATH,
    CharacterArtEntry, CharacterArtFile, CharacterPaletteFile, CharacterPaletteVariant,
    CharacterPoseEntry, Combo, CommandUiArt, CommandUiTile, DAMAGE_DIGIT_ART_PATH, DamageDigitArt,
    ELEMENT_SLOTS, EffectTable, EncounterGroup, EncounterGroups, EnemiesFile, Enemy, EnemyAi,
    EnemyAnimation, EnemyAnimationCensus, EnemyAnimationDispatch, EnemyAnimationEvidence,
    EnemyAnimationFrameSequence, EnemyAnimationSfxWrite, EnemyAnimationSource,
    EnemyAnimationTableSource, EnemyAnimationsFile, EnemyArtEntry, EnemyArtFile, EnemyAttack,
    EnemyAttackArtEntry, EnemyAttackArtFile, EnemyAttackFrame, EnemyAttackMovement,
    EnemyAttackRuntimeMotion, EnemyOverlayEntry, EnemyOverlayFile, EnemyOverlayFrame,
    EnemyOverlayPiece, EnemyOverlayPlacement, EnemyPaletteFileLayout, EnemyStats, FUSION_ART_PATH,
    FUSION_FRAMES, Formation, FormationEnemy, FormationsFile, FusionArt, FusionFrame,
    InlineFormation, Level, LevelStats, LevelTable, LevelsFile, MOTAVIA_TERRAIN_ENTRIES,
    MapBinding, MountedWindowArt, NamedId, NamedMapRef, PositionGrid, Property, Rewards,
    VehiclePanelArt,
};
pub use camera::{MapScroll, ScrollCounters};
// The seating path: `battle/characters.json` and `battle/equipment.json`.
pub use battle::{
    Character, CharactersFile, DerivedStat, ElementRef, Equipment, EquipmentBonuses, EquipmentFile,
    EquipmentKindRef, EquipmentType, Equipped, Initialized, Loadout, SkillSlots, StatusPortrait,
    TechniqueSlots, WeaponElements,
};
pub use collision::{Collision, CollisionGrid, CollisionType, Plane, UndefinedCollisionType};
pub use data_scene::{
    DATA_SCENE_FORMAT_VERSION, DataActorAnimation, DataActorChunkWrite, DataActorRef, DataAxis,
    DataCameraSubject, DataCell, DataChunkWrite, DataCoordCmp, DataDialogueSource,
    DataDialogueWindow, DataDirection, DataFlag, DataFlagBank, DataModVarCmp, DataMoneyTest,
    DataNpcDrift, DataSceneError, DataSceneOp, DataSceneProgram,
};
pub use diagnostics::{
    Diagnostic, DiagnosticSeverity, SourceSpan, ValidationReport, levenshtein, suggest_closest,
};
pub use dialogue::*;
pub use error::DataError;
pub use field_objects::{FIELD_OBJECT_SYMBOLS, field_object_symbol};
pub use fifth::{FIFTH_ROWS, FifthFile, FifthRowRecord, FifthTable};
pub use game_data::GameData;
pub use guild::{GUILD_JOBS, GuildBoard, GuildFile, GuildLine};
pub use ids::{MapId, RomHash};
pub use manifest::{
    GameStartFacing, GameStartMap, GameStartSummary, MANIFEST_NAME, Manifest, MapEntry,
    PACK_FORMAT_VERSION, RomInfo, SkippedMap,
};
pub use map::{
    COLLISION_CELL_PIXELS, Cell, CellPos, CellRect, ChunkDefCopy, ContentsType,
    DIALOGUE_TREE_COUNT, DataMapTrigger, Dimensions, Direction, EffectGate, EffectPath,
    EffectWrite, Facing, Flags, InteractionArea, InteractionFlagType, InteractionSource,
    LayoutVariant, MapEffect, MapRecord, MapRef, Music, Npc, OverworldLayoutPatch,
    OverworldLayoutWrite, OverworldPatch, OverworldPatchFlag, OverworldPatchTile,
    PaletteAffectedSprites, PaletteEffect, PaletteSpriteReplacement, PatchTiles, RangeRef,
    ResolvedCell, SpriteFacing, SpriteRef, TransitionTable, Treasure, VariantCollision,
    VariantPlane, VehicleBattleLayout, Warp, WarpSource,
};
pub use map::{
    ConveyorGroup, MapUpdate, PaletteCycle, PalettePhase, PaletteWrite, ScrollMode, UpdateBank,
    UpdateGate, UpdateProgram,
};
pub use mods::{MOD_SCENES_DIR, PackOverlay, ValidatedPack};
pub use new_game::{
    Event as HandoffEvent, File as GameStartFile, FlagList, Flags as NewGameFlags,
    Handoff as TitleHandoff, Init as NewGameInit, NewGame, Settings as NewGameSettings,
    Slot as PartySlot,
};
pub use presentation::credits::{
    CREDITS_FILE, CREDITS_VERSION, CreditsArt, CreditsCommands, CreditsFontUpload, CreditsMapping,
    CreditsPalette, CreditsText, EndingCreditsAssets,
};
pub use presentation::manifest as panel_manifest;
pub use presentation::{PRESENTATION_FILE, PanelPalette, ScenePalettes};
pub use scene_script::{
    SceneScriptError, SceneSymbolTable, SpannedSceneProgram, parse_scene_script,
    parse_scene_script_spanned, parse_scene_script_spanned_with_symbols,
    parse_scene_script_with_symbols,
};
pub use settings::{
    ActionBinding, AspectMode, AudioSettings, AudioSourceMode, BattleRngMode, BindingSlot,
    ControlLayoutPreset, ControllerGlyphs, DEADZONE_PCT_RANGE, DEFAULT_BATTLE_RNG_SEED,
    FramePacing, GameplaySettings, GraphicsSettings, InputSettings, JoyAxisBinding,
    KNOWN_INPUT_ACTIONS, MONITOR_INDEX_RANGE, ModSettings, PERCENT_RANGE, PillarboxStyle,
    PlayerSettings, PsivSettings, SETTINGS_FILE, SETTINGS_SCHEMA_FILE, ScalingMode, SettingsError,
    SettingsPreset, ShaderPreset, TURBO_MULTIPLIER_RANGE, TextSpeed, UI_SCALE_PCT_VALUES,
    WINDOW_SCALE_RANGE, WindowMode, action_bindings_for_preset, default_action_bindings,
};
pub use ship_menu::{
    BackgroundRecord, COVER_AIR_CASTLE, COVER_KURAN, COVER_RYKROS, Colors, FlightCaption,
    PaletteEntry, SCREEN_HEIGHT, SCREEN_WIDTH, ShipMenu, ShipMenuFile, ShipMenuJson, ShipPalette,
    ShipWindow,
};
pub use shops::{
    InnRecord, SHOPS_FILE, ShopCounter, ShopData, ShopGreeting, ShopGroup, ShopInventory, ShopItem,
    ShopLines, ShopPortrait,
};
pub use sound::{SoundFiles, SoundRecord, SoundTrackKind, SoundTrackRecord};
pub use sound_test::{SOUND_TEST_FILE, SoundTestFile, SoundTestRepeatOverride, SoundTestTrack};
pub use sprites::{Sequence, SequenceFrame, Sheet, SheetFile, SheetPalette, VehiclePaletteVariant};
pub use title::{PressStartCycle, TITLE_PALETTE_CYCLE_FILE, TitlePaletteCycle};
pub use travel::{
    DungeonDestination, PlaceEntry, TRAVEL_FORMAT_VERSION, TownDestination, TravelData, TravelFile,
    TravelMessages, WorldMapAsset,
};
