//! Retail-backed scenes after the Zema/Tonoe chain.
//!
//! These are the four scenes whose retail pointer ranges are present in the
//! cartridge and whose `grand_cross=0` bodies survive in the clone. Fortune
//! Teller and After Fortune Teller are intentionally not here: their retail
//! event-pointer slots do not exist, and the clone only includes Grand Cross
//! source for them.

use super::RIKA;
use crate::geom::Direction;
use crate::scene::{ActorRef, Axis, DialogueWindow, SceneOp};
use crate::scene_presentation::{PresentationAsset, PresentationOp};
use crate::scenes::{cutscene, face, scene, set_event_flag, standard};
use crate::state::Flag;

const LEADER: ActorRef = ActorRef::PartyMember(0);
const NPC_0: ActorRef = ActorRef::Npc(0);
const NPC_1: ActorRef = ActorRef::Npc(1);
const RIKA_ACTOR: ActorRef = ActorRef::Character(RIKA);

const TREE_34: u32 = 0x001F7190;

const MUSIC_STOP: u8 = 0xFB;
const MUSIC_MOTABIA_TOWN: u8 = 0x84;
const MUSIC_FIELD_MOTABIA: u8 = 0x8C;
const MUSIC_DUNGEON_ARRANGE_1: u8 = 0x91;
const MUSIC_FAL: u8 = 0x92;
const MUSIC_EXPLOSION: u8 = 0xAD;
const SFX_ALARM: u8 = 0xDB;
const SFX_DOOR_OPENED: u8 = 0xE2;
const SFX_RADAR: u8 = 0xF8;
const SOUND_STOP_SPC: u8 = 0xFD;
const SOUND_STOP_ALL: u8 = 0xFE;

scene! {
    /// `Event_BioPlantAlarm`, EventPtrs[$12].
    BIO_PLANT_ALARM = "Event_BioPlantAlarm", 0x0012, [
        SceneOp::PlaySound(SFX_ALARM),
        SceneOp::Presentation(PresentationOp::FadeToRed { lines: 3 }),
        SceneOp::Presentation(PresentationOp::FadeFromRed { lines: 3 }),
        standard(0x0A),
        SceneOp::Presentation(PresentationOp::ReloadMapChunks),
        SceneOp::SetFlag {
            flag: Flag::temp(0x08),
            value: true,
        },

    ];

    /// `Event_GirlsSneakingOut`, EventPtrs[$23].
    GIRLS_SNEAKING_OUT = "Event_GirlsSneakingOut", 0x0023, [
        SceneOp::WaitFrames(31),
        SceneOp::Presentation(PresentationOp::WindowDestroy { render_mode: 1 }),
        SceneOp::Presentation(PresentationOp::WindowDestroy { render_mode: 1 }),
        SceneOp::Presentation(PresentationOp::WindowDestroy { render_mode: 1 }),
        SceneOp::DmaPlanes,
        SceneOp::Presentation(PresentationOp::RebuildSprites),
        // The `VInt_Prepare` after `Field_BuildSprites` ($06D4E2).
        SceneOp::WaitFrames(1),
        SceneOp::Presentation(PresentationOp::SavePartySpriteX { parked_x: 0x65 }),
        SceneOp::Presentation(
            // `lea Palette_Table_Buffer+$44, a1` / `move.w #$AAA, (a1)+` /
            // `move.w #$666, (a1)`: words $22 and $23.
            PresentationOp::SetPaletteWords {
                offset: 0x22,
                first: 0x0AAA,
                second: 0x0666,
            }),
        SceneOp::Presentation(
            // `lea Palette_Table_Buffer+$5C, a1`: words $2E and $2F.
            PresentationOp::SetPaletteWords {
                offset: 0x2E,
                first: 0x0620,
                second: 0x0EEE,
            }),
        SceneOp::FadeIn,
        SceneOp::PlaySound(SFX_DOOR_OPENED),
        SceneOp::Wait(60),
        SceneOp::Presentation(PresentationOp::SetGameMode { mode: 0x0C }),
        standard(0x3E),
        SceneOp::FadeOut,
        SceneOp::Presentation(PresentationOp::SetGameMode { mode: 0x18 }),
        SceneOp::Presentation(PresentationOp::RestorePartySpriteX),
        SceneOp::Presentation(PresentationOp::ClearHeldInput),
        SceneOp::DespawnNpc {
            npc_index: 3,
            count: 2,
        },
        SceneOp::Presentation(PresentationOp::RebuildSprites),
        // The `VInt_Prepare` after `Field_BuildSprites` ($06D580).
        SceneOp::WaitFrames(1),
        SceneOp::Presentation(PresentationOp::WindowCreate { render_mode: 1 }),
        SceneOp::Presentation(PresentationOp::LoadWindowTiles {
                group: 0,
                vram: 0xC000,
                priority: 1,
                asset: PresentationAsset::WinTilesMeseta,
            }),
        SceneOp::Presentation(PresentationOp::WindowCreate { render_mode: 1 }),
        SceneOp::Presentation(PresentationOp::LoadPortrait {
                asset: PresentationAsset::ShopkeeperDialPortrait2,
                tile: 0x55C,
            }),
        SceneOp::Presentation(PresentationOp::DrawPortrait {
                mapping_rom_addr: 0x002A2B36,
                x: 6,
                y: 7,
                width: 6,
                height: 6,
            }),
        SceneOp::Presentation(PresentationOp::WindowCreate { render_mode: 1 }),
        set_event_flag(0x46),

    ];

    /// `Event_ChazHouse`, EventPtrs[$3B].
    CHAZ_HOUSE = "Event_ChazHouse", 0x003B, [
        SceneOp::BranchFlag {
            flag: Flag::event(0x42),
            if_set: 1,
            if_clear: 2,
        },
        SceneOp::Presentation(PresentationOp::SetDialoguePortrait {
                entry: 0x31,
                portrait: 1,
            }),
        standard(0x31),
        SceneOp::BranchChoice {
            if_yes: 4,
            if_no: 12,
        },
        SceneOp::PlaySound(MUSIC_STOP),
        SceneOp::FadeOut,
        SceneOp::RecoverStats,
        SceneOp::LoadMap {
            map: 0x5E,
            prev_map: 0x54,
            start_x: 0x2E,
            start_y: 0x44,
            facing: Direction::Down,
            align: 0,
            clear_load_flags: 0x08,
        },
        SceneOp::Wait(60),
        SceneOp::FadeIn,
        SceneOp::PlaySound(MUSIC_MOTABIA_TOWN),
        SceneOp::SetFlag {
            flag: Flag::temp(0x18),
            value: true,
        },
        SceneOp::SetFlag {
            flag: Flag::temp(0x18),
            value: true,
        },

    ];

    /// `Event_LeavingChazHouse`, EventPtrs[$3C].
    LEAVING_CHAZ_HOUSE = "Event_LeavingChazHouse", 0x003C, [
    SceneOp::SetFlag {
            flag: Flag::temp(0x18),
            value: false,
        }
    ];

    /// `Cutscene_MeetingRika`, CutscenePtrs[$07].
    MEETING_RIKA = "Cutscene_MeetingRika", 0x8007, [
        // Initial object alignment: copy the leader's X to the script NPC.
        SceneOp::BranchIfAligned {
            a: LEADER,
            b: NPC_0,
            axis: Axis::X,
            if_aligned: 3,
            if_not: 1,
        },
        SceneOp::MoveActorToActorAxis {
            actor: NPC_0,
            target: LEADER,
            axis: Axis::X,
            wait: true,
        },
        face(NPC_0, Direction::Down),
        SceneOp::InitVramAndCram,
        SceneOp::FadeIn,
        SceneOp::SetRenderSpritesInCutscene(true),
        cutscene(0),
        SceneOp::PlaySound(MUSIC_DUNGEON_ARRANGE_1),
        SceneOp::SetSavedMusic(MUSIC_DUNGEON_ARRANGE_1),
        SceneOp::SetMapLoadFlags {
            set: 0x08,
            clear: 0,
        },
        SceneOp::Presentation(PresentationOp::RebuildSprites),
        SceneOp::ObjectAnimation {
            slot: 1,
            object_id: 0x18,
            art_tile: 0x26A,
            frames: 1,
        },
        SceneOp::Presentation(PresentationOp::RebuildSprites),
        SceneOp::WaitFrames(1),
        // RefreshMap after Get5 reloads the field palette (ps4.asm:153924).
        SceneOp::ReloadMapPalette,
        SceneOp::FadeIn,
        SceneOp::MoveActorTo {
            actor: NPC_1,
            x: 0x210,
            y: 0x140,
            wait: true,
        },
        SceneOp::SetStepOffset(0),
        SceneOp::MoveActorTo {
            actor: NPC_0,
            x: 0x200,
            y: 0x140,
            wait: true,
        },
        SceneOp::SetStepOffset(1),
        SceneOp::MoveActorTo {
            actor: LEADER,
            x: 0x200,
            y: 0x160,
            wait: true,
        },
        SceneOp::FadeOut,
        SceneOp::LoadMap {
            map: 0xAD,
            prev_map: 0xAC,
            start_x: 0x3C,
            start_y: 0x4C,
            facing: Direction::Up,
            align: 4,
            clear_load_flags: 0x08,
        },
        SceneOp::FadeIn,
        SceneOp::MoveActorTo {
            actor: LEADER,
            x: 0x1E0,
            y: 0x160,
            wait: true,
        },
        SceneOp::Wait(30),
        SceneOp::SetRenderSpritesInCutscene(false),
        standard(1),
        SceneOp::InitVramAndCram,
        SceneOp::FadeIn,
        @panel(0x33, 40),
        @panel(0x34, 20),
        SceneOp::SetRenderSpritesInCutscene(true),
        // `$074750`: `popdlg` / `jsr Event_RunDialogue5`, the `Get5` exit.
        SceneOp::RunDialogueResumeWithWindow(DialogueWindow::Cutscene5),
        SceneOp::SetMapLoadFlags {
            set: 0x08,
            clear: 0,
        },
        SceneOp::Presentation(PresentationOp::RebuildSprites),
        // RefreshMap after Run5 reloads the palette (ps4.asm:153982).
        SceneOp::ReloadMapPalette,
        SceneOp::FadeIn,
        SceneOp::SetFollowMode(0x04),
        SceneOp::MoveActorTo {
            actor: LEADER,
            x: 0x1F0,
            y: 0x240,
            wait: true,
        },
        SceneOp::MoveActorTo {
            actor: NPC_0,
            x: 0x1E0,
            y: 0x240,
            wait: true,
        },
        SceneOp::SetStepOffset(0),
        SceneOp::MoveActorTo {
            actor: NPC_1,
            x: 0x1F0,
            y: 0x170,
            wait: true,
        },
        SceneOp::SetStepOffset(1),
        SceneOp::Wait(30),
        face(NPC_1, Direction::Right),
        SceneOp::Wait(10),
        face(NPC_1, Direction::Up),
        SceneOp::Wait(120),
        SceneOp::MoveActorTo {
            actor: NPC_1,
            x: 0x1F0,
            y: 0x240,
            wait: true,
        },
        SceneOp::PlaySound(MUSIC_STOP),
        SceneOp::Wait(30),
        SceneOp::SetRenderSpritesInCutscene(false),
        standard(2),
        SceneOp::PlaySound(SFX_RADAR),
        SceneOp::Wait(60),
        SceneOp::Presentation(
            // `lea Palette_Table_Buffer+$18, a0` / `move.w #$E, d0` / two
            // `move.w d0`: words $0C and $0D.
            PresentationOp::SetPaletteWords {
                offset: 0x0C,
                first: 0x000E,
                second: 0x000E,
            }),
        // `move.w #$3B,d0` / `VInt_Prepare` / `dbf d0`: 60 frames, no map or
        // object update.
        SceneOp::WaitFrames(60),
        SceneOp::FadeOut,
        SceneOp::PlaySound(SOUND_STOP_SPC),
        SceneOp::JoinParty { slot: 4, who: RIKA },
        SceneOp::ObjectAnimation {
            slot: 5,
            object_id: 0x18,
            art_tile: 0x55C,
            frames: 1,
        },
        SceneOp::Presentation(PresentationOp::AddMacro { slot: 5 }),
        SceneOp::DespawnNpc {
            npc_index: 1,
            count: 1,
        },
        set_event_flag(0x34),
        SceneOp::LoadMap {
            map: 0x24,
            prev_map: 0,
            start_x: 0x3C,
            start_y: 0x14,
            facing: Direction::Down,
            align: 0,
            clear_load_flags: 0x08,
        },
        SceneOp::PlaySound(MUSIC_MOTABIA_TOWN),
        SceneOp::LoadArt {
            rom_addr: 0x001289FA,
            tile: 0x4A5,
        },
        // $0748E8..$07492F: RunSingleObject initializes FieldObj_NPCScriptMove
        // at its current position. Only the target changes after Pal_FadeIn.
        SceneOp::CreateFieldObject {
            slot: 7,
            object_id: 0x194,
            art_tile: 0x4A5,
            x: 0x1F0,
            y: 0xA0,
        },
        SceneOp::FadeIn,
        SceneOp::Presentation(PresentationOp::WalkObject {
            slot: 7,
            x: 0x1F0,
            y: 0xF0,
            y_first: false,
        }),
        SceneOp::SetFollowMode(0),
        SceneOp::MoveActorTo {
            actor: LEADER,
            x: 0x1E0,
            y: 0xF0,
            wait: true,
        },
        SceneOp::Wait(60),
        SceneOp::MoveActorOffset {
            actor: RIKA_ACTOR,
            dx: 0x10,
            dy: 0x10,
            wait: true,
        },
        face(RIKA_ACTOR, Direction::Right),
        SceneOp::Wait(20),
        face(RIKA_ACTOR, Direction::Left),
        SceneOp::Wait(20),
        face(RIKA_ACTOR, Direction::Down),
        SceneOp::InitVramAndCram,
        SceneOp::SetDialogueTree(TREE_34),
        SceneOp::PlaySound(MUSIC_FAL),
        SceneOp::FadeIn,
        SceneOp::SetRenderSpritesInCutscene(true),
        cutscene(3),
        SceneOp::InitVramAndCram,
        SceneOp::FadeIn,
        SceneOp::PlaySound(SOUND_STOP_ALL),
        SceneOp::WaitFrames(1),
        SceneOp::PlaySound(MUSIC_EXPLOSION),
        @panel(0x3B, 10),
        @panel(0x3C, 60),
        SceneOp::SetRenderSpritesInCutscene(true),
        cutscene(4),
        set_event_flag(0x35),
        SceneOp::LoadMap {
            map: 0,
            prev_map: 0x24,
            start_x: 0xC6,
            start_y: 0xA4,
            facing: Direction::Down,
            align: 0,
            clear_load_flags: 0x08,
        },
        SceneOp::PlaySound(MUSIC_FIELD_MOTABIA),
        SceneOp::SetSavedMusic(MUSIC_FIELD_MOTABIA),
        SceneOp::FadeIn,
        SceneOp::Return(1),

    ];
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_destinations_are_word_offsets_from_the_buffer() {
        for (scene, expected) in [
            (&GIRLS_SNEAKING_OUT, vec![0x44 / 2, 0x5C / 2]),
            (&MEETING_RIKA, vec![0x18 / 2]),
        ] {
            let offsets: Vec<_> = scene
                .ops
                .iter()
                .filter_map(|op| match op {
                    SceneOp::Presentation(PresentationOp::SetPaletteWords { offset, .. }) => {
                        Some(*offset)
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(offsets, expected, "{}", scene.name);
        }
    }
}
