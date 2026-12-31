//! `Event_GameStart` — retail `$073946..$073ECD`, 1416 bytes, 85 ops.
//!
//! The intro: Alys wakes Chaz at his house, they walk out through Aiedo, cross
//! the Motavia overworld, the AW 2284 prologue crawls over a title image, and
//! the game drops you on the academy's first floor in Piata. About as long as
//! every other opening-act scene put together.
//!
//! Doc: `docs/scenes/01_GameStart.md`. Doubly fork-damaged — the body is
//! `include`d away from an absent file, *and* its dialogue tree 17 is one the
//! fork rewrote wholesale (66 retail entries against the clone's 80). Every
//! line here came from the cartridge.
//!
//! # It tours five maps
//!
//! `$11` (title) -> `$5E` ChazHouse -> `$54` Aiedo -> `$00` Motavia -> `$13`
//! PiataAcademy_F1. Each [`SceneOp::LoadMap`] emits
//! `SceneEffect::MapRequested`, and the runtime must load the map and
//! `SceneRunner::recast` for it before ticking again — an [`ActorRef::Npc`]
//! index means nothing across a map change. This scene only ever drives
//! `Character_1`/`Character_2`, which survive the tour, but the cast still has
//! to be re-seated because their positions are rewritten by each load.
//!
//! # The prologue pages
//!
//! Phase 4 runs the same shape twice — draw four text entries, ramp the colour
//! up over 20 steps, hold, ramp down, pause — for entries `$3A..$3D` then
//! `$3E..$41`. The two passes differ only in the closing pause: 90 frames
//! (`$59 + 1`) then 120 (`$77 + 1`). Every `VInt_PrepareLoop` count below is
//! the corrected `d0 + 1`.

use super::opening::EventIndexes;
use super::{ALYS, CHAZ};
use crate::geom::Direction;
use crate::scene::{ActorRef, SceneOp};
use crate::scene_presentation::PresentationOp;
use crate::scenes::{face, scene, set_event_flag, standard};

const LEADER: ActorRef = ActorRef::PartyMember(0);
const SECOND: ActorRef = ActorRef::PartyMember(1);

const TREE_17: u32 = 0x001E_BA90;
const MUSIC_STOP: u8 = 0xFB;
const MUSIC_MOTAVIA_TOWN: u8 = 0x84;
const MUSIC_FIELD_MOTAVIA: u8 = 0x85;

/// One op of a prologue page: four text draws, DMA, fade-up, 900-frame hold,
/// fade-down, and a closing pause.
const fn prologue_page_op(first: u16, pause: u16, index: usize) -> SceneOp {
    match index {
        0 => SceneOp::DrawTextToPlane {
            entry: first,
            plane: 0xFFFF_840A,
            vram: 0x4200,
        },
        1 => SceneOp::DrawTextToPlane {
            entry: first + 1,
            plane: 0xFFFF_858A,
            vram: 0x4280,
        },
        2 => SceneOp::DrawTextToPlane {
            entry: first + 2,
            plane: 0xFFFF_870A,
            vram: 0x4300,
        },
        3 => SceneOp::DrawTextToPlane {
            entry: first + 3,
            plane: 0xFFFF_888A,
            vram: 0x4380,
        },
        4 => SceneOp::DmaPlanes,
        5 => SceneOp::IntroTextFadeUp,
        6 => SceneOp::WaitFrames(900),
        7 => SceneOp::IntroTextFadeDown,
        _ => SceneOp::WaitFrames(pause),
    }
}

scene! {
    /// See the module docs.
    GAME_START = "Event_GameStart", EventIndexes::GAME_START, [
        // --- phase 0: open on tree 17, entry $36 ---
        SceneOp::InitVramAndCram,
        SceneOp::FadeIn,
        SceneOp::SetDialogueTree(TREE_17),
        standard(0x36),
        SceneOp::FadeOut,
        // --- phase 1: ChazHouse ($5E) ---
        SceneOp::PlaySound(MUSIC_MOTAVIA_TOWN),
        SceneOp::LoadMap {
            map: 0x5E,
            prev_map: 0x54,
            start_x: 0x44,
            start_y: 0x38,
            facing: Direction::Down,
            align: 0,
            clear_load_flags: 0,
        },
        SceneOp::PlaceActor {
            actor: LEADER,
            x: 0x230,
            y: 0x1A0,
        },
        SceneOp::PlaceActor {
            actor: SECOND,
            x: 0x2A0,
            y: 0x240,
        },
        SceneOp::Wait(1),
        SceneOp::FadeIn,
        SceneOp::SetActorDest {
            actor: SECOND,
            x: 0x230,
            y: 0x250,
        },
        // bits 0 and 1: follow chain off, Y-first ordering on.
        SceneOp::SetFollowMode(0b11),
        SceneOp::MoveActorTo {
            actor: LEADER,
            x: 0x230,
            y: 0x240,
            wait: true,
        },
        SceneOp::SetFollowMode(0),
        // `$0100FFFF` as a long: Alys, Chaz, empty, empty.
        SceneOp::SetParty {
            slots: [Some(ALYS), Some(CHAZ), None, None, None],
        },
        // Three `trap #1` copies through the `$E200` scratch buffer.
        SceneOp::SwapCharSlots { a: 0, b: 1 },
        SceneOp::Wait(40),
        face(LEADER, Direction::Up),
        SceneOp::SetDialogueTree(TREE_17),
        standard(0x37),
        SceneOp::MoveActorTo {
            actor: LEADER,
            x: 0x1F0,
            y: 0x290,
            wait: true,
        },
        SceneOp::FadeOut,
        // --- phase 2: Aiedo ($54) ---
        SceneOp::LoadMap {
            map: 0x54,
            prev_map: 0x5E,
            start_x: 0x2C,
            start_y: 0x48,
            facing: Direction::Down,
            align: 0,
            clear_load_flags: 0,
        },
        SceneOp::FadeIn,
        SceneOp::MoveActorTo {
            actor: LEADER,
            x: 0x160,
            y: 0x260,
            wait: true,
        },
        face(LEADER, Direction::Right),
        SceneOp::SetDialogueTree(TREE_17),
        standard(0x38),
        // The walk out of Aiedo: seven waypoints, each driven to completion.
        SceneOp::MoveActorTo {
            actor: LEADER,
            x: 0x180,
            y: 0x300,
            wait: true,
        },
        SceneOp::MoveActorTo {
            actor: LEADER,
            x: 0x220,
            y: 0x3D0,
            wait: true,
        },
        SceneOp::MoveActorTo {
            actor: LEADER,
            x: 0x2B0,
            y: 0x3D0,
            wait: true,
        },
        SceneOp::MoveActorTo {
            actor: LEADER,
            x: 0x2B0,
            y: 0x420,
            wait: true,
        },
        SceneOp::MoveActorTo {
            actor: LEADER,
            x: 0x2D0,
            y: 0x420,
            wait: true,
        },
        SceneOp::MoveActorTo {
            actor: LEADER,
            x: 0x2D0,
            y: 0x440,
            wait: true,
        },
        SceneOp::MoveActorTo {
            actor: LEADER,
            x: 0x300,
            y: 0x530,
            wait: true,
        },
        SceneOp::PlaySound(MUSIC_STOP),
        SceneOp::FadeOut,
        // --- phase 3: Motavia overworld ($00) ---
        SceneOp::PlaySound(MUSIC_FIELD_MOTAVIA),
        SceneOp::LoadMap {
            map: 0x00,
            prev_map: 0x54,
            start_x: 0x4E,
            start_y: 0x74,
            facing: Direction::Right,
            align: 0x0C,
            clear_load_flags: 0,
        },
        SceneOp::FadeIn,
        SceneOp::SetDialogueTree(TREE_17),
        standard(0x39),
        SceneOp::MoveActorTo {
            actor: LEADER,
            x: 0x2B0,
            y: 0x370,
            wait: true,
        },
        // bit 2: lock the camera for the walk off-screen.
        SceneOp::SetFollowMode(0b100),
        SceneOp::MoveActorTo {
            actor: LEADER,
            x: 0x3B0,
            y: 0x370,
            wait: true,
        },
        SceneOp::SetFollowMode(0),
        SceneOp::FadeOut,
        // --- phase 4: the AW 2284 prologue ---
        // `lea loc_1D2A3C, a0` / `lea Palette_Table_Buffer, a1` / `moveq
        // #$1F, d0` / `move.l (a0)+, (a1)+` (`$073C12`): 64 words.
        SceneOp::LoadPalette {
            rom_addr: 0x001D_2A3C,
            words: 64,
            start: 0,
        },
        SceneOp::SetCameraPos { x: 0, y: 0 },
        // `$073C3C` `ClearPlanes_A_B_Buf`, `$073C42` `DMAPlanes_VInt`.
        SceneOp::Presentation(PresentationOp::ClearPlanes),
        SceneOp::DmaPlanes,
        SceneOp::LoadTitleImage {
            art: 0x001C_F1F2,
            mapping: 0x001D_25BE,
            width: 40,
            height: 16,
            vram: 0x0000_9280,
        },
        // `$073C88` `DMAPlane_B_VInt` before `$073C8E` `Pal_FadeIn`.
        SceneOp::DmaPlanes,
        SceneOp::FadeIn,
        SceneOp::WaitFrames(60),
        SceneOp::SetTextColour { colour: 0x0666 },
        prologue_page_op(0x3A, 90, 0),
        prologue_page_op(0x3A, 90, 1),
        prologue_page_op(0x3A, 90, 2),
        prologue_page_op(0x3A, 90, 3),
        prologue_page_op(0x3A, 90, 4),
        prologue_page_op(0x3A, 90, 5),
        prologue_page_op(0x3A, 90, 6),
        prologue_page_op(0x3A, 90, 7),
        prologue_page_op(0x3A, 90, 8),
        prologue_page_op(0x3E, 120, 0),
        prologue_page_op(0x3E, 120, 1),
        prologue_page_op(0x3E, 120, 2),
        prologue_page_op(0x3E, 120, 3),
        prologue_page_op(0x3E, 120, 4),
        prologue_page_op(0x3E, 120, 5),
        prologue_page_op(0x3E, 120, 6),
        prologue_page_op(0x3E, 120, 7),
        prologue_page_op(0x3E, 120, 8),
        SceneOp::FadeOut,
        SceneOp::PlaySound(MUSIC_STOP),
        SceneOp::WaitFrames(40),
        // --- phase 5: hand over ---
        // `$00FFFFFF` as a long (slots 1-4) plus a separate byte clearing slot
        // 5: Chaz alone. One `SetParty` covers all five, so the doc's separate
        // `SetPartySlot{5, empty}` needs no second op here.
        SceneOp::SetParty {
            slots: [Some(CHAZ), None, None, None, None],
        },
        // The doc records `prev: none` — this scene does not write
        // Field_Map_Index_2. `LoadMap` has no way to say "leave it", so it
        // carries the map they came from; flagged in the report.
        SceneOp::LoadMap {
            map: 0x13,
            prev_map: 0x00,
            start_x: 0x60,
            start_y: 0x24,
            facing: Direction::Down,
            align: 0,
            clear_load_flags: 0,
        },
        SceneOp::Wait(30),
        SceneOp::PlaySound(MUSIC_MOTAVIA_TOWN),
        SceneOp::SetSavedMusic(MUSIC_MOTAVIA_TOWN),
        SceneOp::FadeIn,
        set_event_flag(0x07),

    ];
}
