//! Retail Dezo campaign scenes from Dark Force 2's defeat through Gumbious.

use super::super::{KYRA, SETH, cutscene3, retained};
use crate::geom::Direction;
use crate::scene::{ActorRef, DialogueWindow, SceneOp};
use crate::scene_presentation::{CameraSubject, PresentationOp};
use crate::scenes::flight::{with_planet_screen, with_ship_menu};
use crate::scenes::{cutscene, scene, set_event_flag, standard};

const LEADER: ActorRef = ActorRef::PartyMember(0);

const TREE_22: u32 = 0x001E_F130;
const TREE_38: u32 = 0x001F_A480;
const TREE_39: u32 = 0x001F_AAC0;
const TREE_42: u32 = 0x001F_C920;

const MUSIC_DEZOLIS_FIELD: u8 = 0x99;
const MUSIC_DEZOLIS_FIELD_2: u8 = 0x9D;
const MUSIC_ENEMY_APPEARANCE: u8 = 0xA3;
const MUSIC_EXPLOSION: u8 = 0xAD;
const MUSIC_MACHINE_CENTER: u8 = 0x89;
const MUSIC_RED_ALERT: u8 = 0xA9;
const MUSIC_TAKE_OFF_LANDALE: u8 = 0x9B;
const MUSIC_TEMPLE_NGANGBIUS: u8 = 0x93;
const SOUND_STOP_SPC: u8 = 0xFD;
const SFX_BARRIER_BROKEN: u8 = 0xE6;
const SFX_GRAVE_OPENING: u8 = 0xDD;

const ITEM_ECLIPSE_TORCH: u8 = 0x8E;
const ITEM_HYDROFOIL: u8 = 0x98;

scene! {
    /// `$8017`, `Cutscene_DarkForce2Defeated`, `$077BDA..$077DC5`.
    DARK_FORCE_2_DEFEATED = "Cutscene_DarkForce2Defeated", 0x8017, [
        SceneOp::InitVramAndCram,
        SceneOp::FadeIn,
        @panel(0x10E),
        SceneOp::PlaySound {
            id: MUSIC_EXPLOSION,
        },
        SceneOp::WaitFrames { frames: 1 },
        SceneOp::PlaySound {
            id: SFX_GRAVE_OPENING,
        },
        SceneOp::WaitFrames { frames: 8 },
        SceneOp::PlaySound {
            id: SFX_GRAVE_OPENING,
        },
        SceneOp::WaitFrames { frames: 8 },
        SceneOp::PlaySound {
            id: SFX_GRAVE_OPENING,
        },
        SceneOp::WaitFrames { frames: 8 },
        @panel(0x10F),
        // `$077C6A`: `move.b #1, (Render_Sprites_In_Cutscenes).w`.
        SceneOp::SetRenderSpritesInCutscene { enabled: true },
        // `$077C70`: `jsr Event_GetAndRunDialogue3`.
        cutscene3(0x3B),
        @panel(0x110),
        SceneOp::PlaySound {
            id: MUSIC_DEZOLIS_FIELD_2,
        },
        SceneOp::WaitFrames { frames: 60 },
        // `$077CA0`: `move.b #1, (Render_Sprites_In_Cutscenes).w`.
        SceneOp::SetRenderSpritesInCutscene { enabled: true },
        SceneOp::RunDialogueResume,
        SceneOp::PanelDestroyAll,
        SceneOp::DmaPlanes,
        SceneOp::WaitFrames { frames: 60 },
        // `$077CD0`: `move.b #1, (Render_Sprites_In_Cutscenes).w`.
        SceneOp::SetRenderSpritesInCutscene { enabled: true },
        // `$077CD6`: `popdlg` / `jsr Event_RunDialogue5`, the `Get5` exit.
        SceneOp::RunDialogueResumeWithWindow {
            window: DialogueWindow::Cutscene5,
        },
        // `$077CDC..$077D47`: `DoMapUpdateLoop` `$27`, a fresh screen, panel
        // `$116` with `MusicID_Explosion` for `$77+1` frames, then
        // `MusicID_RedAlert`, one frame, panel `$A8`, and the scene's last
        // page through `Event_RunDialogue5` at `$077D42`.
        SceneOp::Wait { ticks: 40 },
        SceneOp::InitVramAndCram,
        SceneOp::FadeIn,
        @panel(0x116),
        SceneOp::PlaySound {
            id: MUSIC_EXPLOSION,
        },
        SceneOp::WaitFrames { frames: 120 },
        SceneOp::PlaySound {
            id: MUSIC_RED_ALERT,
        },
        SceneOp::WaitFrames { frames: 1 },
        @panel(0xA8),
        SceneOp::SetRenderSpritesInCutscene { enabled: true },
        SceneOp::RunDialogueResumeWithWindow {
            window: DialogueWindow::Cutscene5,
        },
        set_event_flag(0xA1),
        SceneOp::RemovePartyMember { who: KYRA },
        SceneOp::ClearCharacterStatus { who: KYRA },
        SceneOp::PlaySound { id: 0xFB },
        SceneOp::Wait { ticks: 20 },
        SceneOp::PlaySound {
            id: MUSIC_DEZOLIS_FIELD_2,
        },
        SceneOp::SetSavedMusic {
            id: MUSIC_DEZOLIS_FIELD_2,
        },
        SceneOp::LoadMap {
            map: 0x001,
            prev_map: 0xFFFF,
            start_x: 0x174,
            start_y: 0x0E,
            facing: Direction::Down,
            align: 0,
            clear_load_flags: 0x08,
        },
        SceneOp::Return { value: 0 },

    ];

    /// `$8019`, `Cutscene_MeetingSeth`, `$077EAC..$077F2D`.
    MEETING_SETH = "Cutscene_MeetingSeth", 0x8019, [
        SceneOp::InitVramAndCram,
        SceneOp::FadeIn,
        @panel(0x118),
        SceneOp::SetDialogueTree { rom_addr: TREE_42 },
        // `$077ED6`: `move.b #1, (Render_Sprites_In_Cutscenes).w`.
        SceneOp::SetRenderSpritesInCutscene { enabled: true },
        cutscene(0),
        SceneOp::JoinParty { slot: 4, who: SETH },
        SceneOp::Presentation {
            op: PresentationOp::AddMacro { slot: 0x0A },
        },
        SceneOp::LoadMap {
            map: 0x000,
            prev_map: 0xFFFF,
            start_x: 0xEE,
            start_y: 0x136,
            facing: Direction::Down,
            align: 0,
            clear_load_flags: 0x08,
        },
        set_event_flag(0xC1),
        SceneOp::Return { value: 0 },

    ];

    /// `$801A`, `Cutscene_AeroPrism`, `$077F2E..$07818D`.
    AERO_PRISM = "Cutscene_AeroPrism", 0x801A, [
        SceneOp::InitVramAndCram,
        SceneOp::FadeIn,
        @panel(0x0A0, 30),
        SceneOp::PlaySound {
            id: SFX_BARRIER_BROKEN,
        },
        // `$077F86`: `move.b #1, (Render_Sprites_In_Cutscenes).w`.
        SceneOp::SetRenderSpritesInCutscene { enabled: true },
        // `$077F8C`: `jsr Event_GetAndRunDialogue3`.
        cutscene3(1),
        SceneOp::Wait { ticks: 30 },
        SceneOp::PlaySound { id: SOUND_STOP_SPC },
        SceneOp::Wait { ticks: 1 },
        // `$077FB2`: `move.b #1, (Render_Sprites_In_Cutscenes).w`.
        SceneOp::SetRenderSpritesInCutscene { enabled: true },
        SceneOp::RunDialogueResume,
        @panel(0x0A4),
        SceneOp::PlaySound {
            id: MUSIC_RED_ALERT,
        },
        SceneOp::WaitFrames { frames: 60 },
        // `$078036`: `move.b #1, (Render_Sprites_In_Cutscenes).w`.
        SceneOp::SetRenderSpritesInCutscene { enabled: true },
        SceneOp::RunDialogueResume,
        @panel(0x0A5),
        SceneOp::PlaySound { id: 0xEC },
        SceneOp::WaitFrames { frames: 20 },
        // `$07809E`: `move.b #1, (Render_Sprites_In_Cutscenes).w`.
        SceneOp::SetRenderSpritesInCutscene { enabled: true },
        // `$0780A4`: `popdlg` / `jsr Event_RunDialogue2`: nothing is destroyed.
        SceneOp::RunDialogueResumeWithWindow {
            window: DialogueWindow::Retained,
        },
        SceneOp::RemovePartyMember { who: SETH },
        SceneOp::ClearCharacterStatus { who: SETH },
        set_event_flag(0xC5),
        SceneOp::SetMapLoadFlags {
            set: 0x08,
            clear: 0,
        },
        SceneOp::StartBattle { index: 0x12 },
        SceneOp::Return { value: 1 },

    ];

    /// `$0050`, `Event_DarkForce3Defeated`, `$070A2A..$070A4D`.
    DARK_FORCE_3_DEFEATED = "Event_DarkForce3Defeated", 0x0050, [
        standard(2),
        set_event_flag(0xC6),

    ];

    /// `$0053`, `Event_ReshelBattle`, `$070A9E..$070ABB`.
    RESHEL_BATTLE = "Event_ReshelBattle", 0x0053, [
        set_event_flag(0x8B),
        SceneOp::SetMapLoadFlags {
            set: 0x08,
            clear: 0,
        },
        SceneOp::StartBattle { index: 0x0D },
        SceneOp::Return { value: 1 },

    ];

    /// `$0054`, `Event_ClmCenterForcedBattle`, `$070ABC..$070AD9`.
    CLM_CENTER_FORCED_BATTLE = "Event_ClmCenterForcedBattle", 0x0054, [
        set_event_flag(0x92),
        SceneOp::SetMapLoadFlags {
            set: 0x08,
            clear: 0,
        },
        SceneOp::StartBattle { index: 0x0B },
        SceneOp::Return { value: 1 },

    ];

    /// `$0055`, `Event_ClmCenterAfterBattle`, `$070ADA..$070AEB`.
    CLM_CENTER_AFTER_BATTLE = "Event_ClmCenterAfterBattle", 0x0055, [
        standard(0x31),
        set_event_flag(0xA4),

    ];

    /// `$0056`, `Event_DElmLars`, `$070AEC..$070B0B`.
    D_ELM_LARS = "Event_DElmLars", 0x0056, [
        standard(0x33),
        set_event_flag(0x93),
        SceneOp::StartBattle { index: 0x0C },
        SceneOp::Return { value: 1 },

    ];

    /// `$0057`, `Event_AfterDElmLarsBattle`, `$070B0C..$070B1D`.
    AFTER_D_ELM_LARS_BATTLE = "Event_AfterDElmLarsBattle", 0x0057, [
        standard(0x34),
        set_event_flag(0xA5),

    ];

    /// `$8015`, `Cutscene_FindingAirCastle`, `$077A2E..$077A67`.
    FINDING_AIR_CASTLE = "Cutscene_FindingAirCastle", 0x8015, ops: with_ship_menu![
            SceneOp::InitVramAndCram,
            SceneOp::FadeIn,
            SceneOp::PanelCreate { id: 0x18A },
            SceneOp::DmaPlanes,
            // `$077A4C`: `move.b #1, (Render_Sprites_In_Cutscenes).w`.
            SceneOp::SetRenderSpritesInCutscene { enabled: true },
            cutscene(0x18),
            set_event_flag(0x99),
        ];

    /// `$0058`, `Event_AirCastleArrival`, `$070B1E..$070B2F`.
    AIR_CASTLE_ARRIVAL = "Event_AirCastleArrival", 0x0058, [
        standard(0x35),
        set_event_flag(0x9F),

    ];

    /// `$0059`, `Event_XeAThoulBeforeBattle`, `$070B30..$070B55`.
    XE_ATHOUL_BEFORE_BATTLE = "Event_XeAThoulBeforeBattle", 0x0059, [
        retained(0x36),
        set_event_flag(0x9A),
        SceneOp::SetMapLoadFlags {
            set: 0x08,
            clear: 0,
        },
        SceneOp::StartBattle { index: 0x0E },
        SceneOp::Return { value: 1 },

    ];

    /// `$005A`, `Event_AirCastleFakeChest`, `$070B56..$070C2F`.
    AIR_CASTLE_FAKE_CHEST = "Event_AirCastleFakeChest", 0x005A, [
        retained(0x3C),
        set_event_flag(0xA6),
        SceneOp::RemoveItem {
            item: ITEM_ECLIPSE_TORCH,
        },
        SceneOp::ObjectAnimation {
            slot: 0,
            object_id: 0,
            art_tile: 0,
            frames: 1,
        },
        SceneOp::ObjectAnimation {
            slot: 1,
            object_id: 0,
            art_tile: 0,
            frames: 1,
        },
        SceneOp::ObjectAnimation {
            slot: 2,
            object_id: 0,
            art_tile: 0,
            frames: 1,
        },
        SceneOp::ObjectAnimation {
            slot: 3,
            object_id: 0,
            art_tile: 0,
            frames: 1,
        },
        SceneOp::ObjectAnimation {
            slot: 4,
            object_id: 0,
            art_tile: 0,
            frames: 1,
        },
        SceneOp::SetMapLoadFlags {
            set: 0x08,
            clear: 0,
        },
        SceneOp::StartBattle { index: 0x0F },
        SceneOp::Return { value: 1 },

    ];

    /// `$005D`, `Event_LashiecAppearance`, `$070CB4..$070E4D`.
    LASHIEC_APPEARANCE = "Event_LashiecAppearance", 0x005D, [
        SceneOp::LoadArt {
            rom_addr: 0x001D_7710,
            tile: 0x371,
        },
        // `ps4.asm:150292-150295`: literal `($1E0,$110)`, speed 1.
        SceneOp::PanCamera {
            subject: CameraSubject::At { x: 0x1E0, y: 0x110 },
            speed: 1,
        },
        SceneOp::PlaySound {
            id: MUSIC_ENEMY_APPEARANCE,
        },
        SceneOp::ObjectAnimation {
            slot: 1,
            object_id: 0x33C,
            art_tile: 0x371,
            frames: 20,
        },
        SceneOp::Wait { ticks: 40 },
        SceneOp::PlaySound {
            id: MUSIC_RED_ALERT,
        },
        retained(0x37),
        set_event_flag(0x9B),
        SceneOp::SetSavedMusic {
            id: MUSIC_RED_ALERT,
        },
        SceneOp::SetMapLoadFlags {
            set: 0x88,
            clear: 0,
        },
        SceneOp::StartBattle { index: 0x10 },
        SceneOp::Return { value: 1 },

    ];

    /// `$8016`, `Cutscene_LashiecDefeated`, `$077A68..$077BD9`.
    LASHIEC_DEFEATED = "Cutscene_LashiecDefeated", 0x8016, ops: &with_planet_screen!(
            [
                SceneOp::InitVramAndCram,
                SceneOp::FadeIn,
                SceneOp::PanelCreate { id: 0x107 },
                SceneOp::DmaPlanes,
                // `$077A86`: `move.b #1, (Render_Sprites_In_Cutscenes).w`.
                SceneOp::SetRenderSpritesInCutscene { enabled: true },
                // `$077A8C`: `jsr Event_GetAndRunDialogue3`; the panels stay until
                // the `Panel_DestroyAll` below.
                cutscene3(0x38),
                SceneOp::WaitFrames { frames: 120 },
                SceneOp::PanelDestroyAll,
                SceneOp::DmaPlanes,
                SceneOp::FadeOut,
                SceneOp::InitVramAndCram,
                SceneOp::PlaySound {
                    id: MUSIC_EXPLOSION,
                },
                SceneOp::WaitFrames { frames: 40 },
                SceneOp::PanelCreate { id: 0x10A },
                SceneOp::DmaPlanes,
                SceneOp::FadeIn,
                SceneOp::WaitFrames { frames: 240 },
                SceneOp::PlaySound {
                    id: MUSIC_DEZOLIS_FIELD,
                },
                // `$077B22`: `move.b #1, (Render_Sprites_In_Cutscenes).w`.
                SceneOp::SetRenderSpritesInCutscene { enabled: true },
                // `$077B28`: `popdlg` / `jsr Event_RunDialogue5`, the `Get5` exit.
                SceneOp::RunDialogueResumeWithWindow {
                    window: DialogueWindow::Cutscene5,
                },
                // $077B2E: after Run5, before both map-update waits and the item.
                SceneOp::FadeOut,
                SceneOp::AddItem {
                    item: ITEM_ECLIPSE_TORCH,
                },
                SceneOp::InitVramAndCram,
                // `move.b #1, (World_Index).w` (`ps4.asm:156940`)
                SceneOp::SetWorldIndex { world: 1 },
                // $077B68: loc_64C1E owns the planet screen and its In/Out pair.
            ],
            [
                SceneOp::LoadMap {
                    map: 0x162,
                    prev_map: 0xFFFF,
                    start_x: 0x4E,
                    start_y: 0x2C,
                    facing: Direction::Up,
                    align: 4,
                    clear_load_flags: 0x08,
                },
                SceneOp::PlaySound {
                    id: MUSIC_TEMPLE_NGANGBIUS,
                },
                SceneOp::SetSavedMusic {
                    id: MUSIC_TEMPLE_NGANGBIUS,
                },
                // `ps4.asm:156952`: `jsr Pal_FadeIn` after the `RefreshMap`, which
                // turns the display back on for the dialogue (#653).
                SceneOp::FadeIn,
                SceneOp::SetDialogueTree { rom_addr: TREE_22 },
                // `$077BC0`: `clr.b (Render_Sprites_In_Cutscenes).w`.
                SceneOp::SetRenderSpritesInCutscene { enabled: false },
                standard(0x39),
                SceneOp::SetDialogueTree { rom_addr: TREE_38 },
                SceneOp::Return { value: 1 },
            ],
        );

    /// `$8018`, `Cutscene_GumbiousBishop`, `$077DC6..$077EAB`.
    GUMBIOUS_BISHOP = "Cutscene_GumbiousBishop", 0x8018, [
        standard(0x33),
        SceneOp::FadeOut,
        SceneOp::Wait { ticks: 60 },
        SceneOp::PlaySound {
            id: MUSIC_TAKE_OFF_LANDALE,
        },
        SceneOp::Wait { ticks: 60 },
        SceneOp::InitVramAndCram,
        // `move.b #0, (World_Index).w` (`ps4.asm:157065`)
        SceneOp::SetWorldIndex { world: 0 },
        SceneOp::LoadMap {
            map: 0x0BF,
            prev_map: 0xFFFF,
            start_x: 0x3C,
            start_y: 0x26,
            facing: Direction::Down,
            align: 0,
            clear_load_flags: 0x08,
        },
        SceneOp::PlaySound {
            id: MUSIC_MACHINE_CENTER,
        },
        SceneOp::FadeIn,
        SceneOp::MoveActorTo {
            actor: LEADER,
            x: 0x1E0,
            y: 0x170,
            wait: true,
        },
        SceneOp::SetDialogueTree { rom_addr: TREE_39 },
        standard(0x17),
        SceneOp::RemoveItem {
            item: ITEM_ECLIPSE_TORCH,
        },
        SceneOp::AddItem {
            item: ITEM_HYDROFOIL,
        },
        set_event_flag(0x9D),
        set_event_flag(0xC0),
        SceneOp::Return { value: 1 },

    ];
}
