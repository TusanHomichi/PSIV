//! Retail transcriptions for the act after Piata: Zema, Tonoe and Birth
//! Valley.
//!
//! The companion documents in `docs/scenes/12_*.md` through
//! `docs/scenes/25_*.md` carry the byte ranges and the retail/Grand Cross
//! audit. This module deliberately keeps the low-level panel and temporary
//! object work as data ops even though the headless runtime does not own a VDP
//! panel allocator. The actual field walks use ordinary `MoveActorTo` ops so
//! their start and arrival edges reach `FieldMap`.

use super::{ALYS, CHAZ, GRYZ, HAHN, RUNE, retained};
use crate::geom::Direction;
use crate::scene::{ActorRef, Axis, DialogueWindow, SceneOp};
use crate::scene_presentation::{CameraSubject, PresentationOp, RESTORE_PALETTE};
use crate::scenes::{cutscene, face, face_char, scene, set_event_flag, standard};
use crate::state::Flag;
use crate::trigger::EventIndex;

const LEADER: ActorRef = ActorRef::PartyMember(0);
const NPC_0: ActorRef = ActorRef::Npc(0);
const NPC_2: ActorRef = ActorRef::Npc(2);
const NPC_4: ActorRef = ActorRef::Npc(4);
const NPC_6: ActorRef = ActorRef::Npc(6);
const GRYZ_ACTOR: ActorRef = ActorRef::Character(GRYZ);

const TREE_3: u32 = 0x001E0BA0;
const TREE_4: u32 = 0x001E1980;

const MUSIC_STOP: u8 = 0xFB;
const MUSIC_TONOE_DE_PON: u8 = 0x81;
const MUSIC_MOTABIA_VILLAGE: u8 = 0x83;
const MUSIC_MOTABIA_TOWN: u8 = 0x84;
const MUSIC_JIJY_NO_RAG: u8 = 0xA6;
const MUSIC_THRAY: u8 = 0x94;
const MUSIC_TERRIBLE_SIGHT: u8 = 0x97;
const MUSIC_HAPPY_SETTLEMENT: u8 = 0x9E;
const SFX_MEGID: u8 = 0xC0;
const SFX_FUSION: u8 = 0xD9;
const SFX_DOOR_OPENED: u8 = 0xE2;
const SFX_BARRIER_BROKEN: u8 = 0xE6;

/// Scene event values beyond the opening act. The comments preserve the
/// pointer table they came from: ordinary values index `EventPtrs[$5A2B4]`,
/// cutscenes index `CutscenePtrs[$5A580]` after masking bit 15.
pub struct ArcEventIndexes;

impl ArcEventIndexes {
    /// `Event_MeetingSaya`, EventPtrs[$0D].
    pub const MEETING_SAYA: EventIndex = EventIndex(0x000D);
    /// `Event_TonoeBasementDoor`, EventPtrs[$33].
    pub const TONOE_BASEMENT_DOOR: EventIndex = EventIndex(0x0033);
    /// `Event_MeetingDorin`, EventPtrs[$32].
    pub const MEETING_DORIN: EventIndex = EventIndex(0x0032);
    /// `Event_RuneFlaeli`, EventPtrs[$27].
    pub const RUNE_FLAELI: EventIndex = EventIndex(0x0027);
    /// `Event_AlshlineFound`, EventPtrs[$28].
    pub const ALSHLINE_FOUND: EventIndex = EventIndex(0x0028);
    /// `Event_ZemaServantBattle`, EventPtrs[$8A].
    pub const ZEMA_SERVANT_BATTLE: EventIndex = EventIndex(0x008A);
    /// `Event_ZemaOldMan`, EventPtrs[$8B].
    pub const ZEMA_OLD_MAN: EventIndex = EventIndex(0x008B);
    /// `Event_ZemaOldManAfterMission`, EventPtrs[$8C].
    pub const ZEMA_OLD_MAN_AFTER_MISSION: EventIndex = EventIndex(0x008C);
    /// `Cutscene_ProfHolt`, CutscenePtrs[$02].
    pub const PROF_HOLT: EventIndex = EventIndex(0x8002);
    /// `Cutscene_MeetingRune`, CutscenePtrs[$03].
    pub const MEETING_RUNE: EventIndex = EventIndex(0x8003);
    /// `Cutscene_Dorin`, CutscenePtrs[$04].
    pub const DORIN: EventIndex = EventIndex(0x8004);
    /// `Cutscene_Alshline`, CutscenePtrs[$05].
    pub const ALSHLINE: EventIndex = EventIndex(0x8005);
    /// `Cutscene_ZemaIgglanovaDefeated`, CutscenePtrs[$06].
    pub const ZEMA_IGGLANOVA_DEFEATED: EventIndex = EventIndex(0x8006);
}

scene! {
    /// `Cutscene_ProfHolt` — retail `$073F22..$073F9B`, 122 bytes, 13 ops.
    ///
    /// The professor's petrification scene.
    PROF_HOLT = "Cutscene_ProfHolt", ArcEventIndexes::PROF_HOLT, [
        SceneOp::InitVramAndCram,
        SceneOp::FadeIn,
        SceneOp::PlaySound { id: 0xAB }, // Music_Mystery
        SceneOp::SetRenderSpritesInCutscene { enabled: true },
        cutscene(0x66),
        SceneOp::PlaySound { id: MUSIC_STOP },
        SceneOp::LoadMap {
            map: 0x24,
            prev_map: 0x2B,
            start_x: 0x3C,
            start_y: 0x14,
            facing: Direction::Down,
            align: 0,
            clear_load_flags: 0,
        },
        SceneOp::FadeIn,
        SceneOp::PlaySound {
            id: MUSIC_TERRIBLE_SIGHT,
        },
        SceneOp::SetSavedMusic {
            id: MUSIC_TERRIBLE_SIGHT,
        },
        SceneOp::AddMoney { amount: 500 },
        set_event_flag(0x10),
        SceneOp::Return { value: 1 },

    ];

    /// `Cutscene_MeetingRune` — retail `$073F9C..$074033`, 152 bytes, 13 ops.
    ///
    /// Rune's first recruitment scene.
    MEETING_RUNE = "Cutscene_MeetingRune", ArcEventIndexes::MEETING_RUNE, [
        SceneOp::FaceOppositeOf {
            actor: NPC_4,
            of: LEADER,
        },
        SceneOp::InitVramAndCram,
        SceneOp::PlaySound { id: MUSIC_THRAY },
        SceneOp::FadeIn,
        SceneOp::SetRenderSpritesInCutscene { enabled: true },
        cutscene(3),
        SceneOp::PromoteNpcToChar {
            npc: 4,
            char_id: RUNE,
            slot: 3,
            art_tile: 0x54C,
            facing: Direction::Down,
        },
        SceneOp::DespawnNpc {
            npc_index: 4,
            count: 1,
        },
        SceneOp::JoinParty { slot: 3, who: RUNE },
        set_event_flag(0x11),
        SceneOp::PlaySound { id: MUSIC_STOP },
        SceneOp::SetSavedMusic { id: 0 },
        SceneOp::Return { value: 0 },

    ];

    /// `Event_MeetingDorin` — retail `$06EEBE..$06F1A3`, 742 bytes, 36 ops.
    /// Conversation branches and party movement are implemented. Temporary
    /// punch/startle objects still need their retail staging and keyframes.
    ///
    /// Dorin's pre-cutscene conversation. It sets the trigger flag consumed by
    /// `RunEvent_Dorin` (`$14`), while `Cutscene_Dorin` replaces Rune with Gryz.
    MEETING_DORIN = "Event_MeetingDorin", ArcEventIndexes::MEETING_DORIN, [
        SceneOp::PlaySound { id: MUSIC_STOP },
        SceneOp::Wait { ticks: 10 },
        SceneOp::PlaySound {
            id: MUSIC_JIJY_NO_RAG,
        },
        SceneOp::FaceOppositeOf {
            actor: NPC_0,
            of: LEADER,
        },
        standard(0x18),
        SceneOp::BranchDialogueEnd { if_ended: 32 },
        // C480/C540/C4C0 are temporary punch, anger-line and startled-Dorin
        // objects. Their frame/keyframe work is kept as literal presentation ops.
        SceneOp::ObjectAnimation {
            slot: 7,
            object_id: 0x1A4,
            art_tile: 0x4A5,
            frames: 0x82,
        },
        SceneOp::ObjectAnimation {
            slot: 9,
            object_id: 0x1A8,
            art_tile: 0,
            frames: 0x50,
        },
        SceneOp::ObjectAnimation {
            slot: 8,
            object_id: 0x1AC,
            art_tile: 0,
            frames: 0xA,
        },
        SceneOp::SetFollowMode { bits: 1 },
        SceneOp::MoveActorTo {
            actor: ActorRef::Character(ALYS),
            x: 0x200,
            y: 0x1E0,
            wait: true,
        },
        face_char(ALYS, Direction::Left),
        SceneOp::PlaySound { id: 0xBE }, // SFX_Foi at the punch keyframe
        SceneOp::WaitFrames { frames: 130 },
        SceneOp::RunDialogueResume,
        face(NPC_0, Direction::Right),
        SceneOp::RunDialogueResume,
        SceneOp::ObjectAnimation {
            slot: 9,
            object_id: 0,
            art_tile: 0,
            frames: 1,
        },
        SceneOp::ObjectAnimation {
            slot: 8,
            object_id: 0,
            art_tile: 0,
            frames: 1,
        },
        SceneOp::RunDialogueResume,
        // loc_6F112 compares Y again in retail: equal Y always faces right.
        SceneOp::BranchIfAligned {
            a: ActorRef::Character(RUNE),
            b: NPC_0,
            axis: Axis::Y,
            if_aligned: 22,
            if_not: 21,
        },
        SceneOp::BranchIfActorGreater {
            a: ActorRef::Character(RUNE),
            b: NPC_0,
            axis: Axis::Y,
            if_greater: 24,
            if_not: 26,
        },
        face(NPC_0, Direction::Right),
        SceneOp::Jump { to: 27 },
        face(NPC_0, Direction::Down),
        SceneOp::Jump { to: 27 },
        face(NPC_0, Direction::Up),
        SceneOp::RunDialogueResume,
        SceneOp::ObjectAnimation {
            slot: 7,
            object_id: 0,
            art_tile: 0,
            frames: 1,
        },
        SceneOp::SetFollowMode { bits: 0 },
        set_event_flag(0x36),
        SceneOp::Return { value: 1 }, // A normal FF reply exits without the punch or story flag.
        SceneOp::PlaySound { id: MUSIC_STOP },
        SceneOp::Wait { ticks: 10 },
        SceneOp::PlaySound {
            id: MUSIC_TONOE_DE_PON,
        },
        SceneOp::Return { value: 0 },

    ];

    /// `Cutscene_Dorin` — retail `$074034..$0741E5`, 434 bytes, 18 ops.
    ///
    /// Dorin's departure and Gryz replacement scene.
    DORIN = "Cutscene_Dorin", ArcEventIndexes::DORIN, [
        SceneOp::InitVramAndCram,
        SceneOp::FadeIn,
        SceneOp::SetRenderSpritesInCutscene { enabled: true },
        cutscene(0x25),
        // Retail sets bit 3 before RefreshMap rather than clearing it.
        SceneOp::SetMapLoadFlags {
            set: 0x08,
            clear: 0,
        },
        SceneOp::LoadMap {
            map: 0x43,
            prev_map: 0x43,
            start_x: 0x3C,
            start_y: 0x3C,
            facing: Direction::Down,
            align: 0,
            clear_load_flags: 0,
        },
        SceneOp::PromoteNpcToChar {
            npc: 2,
            char_id: GRYZ,
            slot: 3,
            art_tile: 0x534,
            facing: Direction::Down,
        },
        SceneOp::DespawnNpc {
            npc_index: 2,
            count: 1,
        },
        // Pal_FadeIn after RefreshMap and Gryz's sprite build (:153611).
        SceneOp::FadeIn,
        SceneOp::Wait { ticks: 20 },
        SceneOp::PlaySound {
            id: MUSIC_TONOE_DE_PON,
        },
        // C480 is the invisible Rune object; C300 is Dorin's secondary object.
        // Their two destinations are the comparator-visible movement landing.
        SceneOp::MoveActorTo {
            actor: NPC_6,
            x: 0x1F0,
            y: 0x300,
            wait: false,
        },
        SceneOp::MoveActorTo {
            actor: NPC_0,
            x: 0x1E0,
            y: 0x300,
            wait: false,
        },
        SceneOp::WaitForActor { actor: NPC_6 },
        SceneOp::WaitForActor { actor: NPC_0 },
        // `ps4.asm:153653-153657`: `Character_1`'s live position, speed 2.
        SceneOp::PanCamera {
            subject: CameraSubject::Actor(LEADER),
            speed: 2,
        },
        set_event_flag(0x30),
        SceneOp::Return { value: 1 },

    ];

    /// `Event_RuneFlaeli` — retail `$06D7C2..$06DBD7`, 1046 bytes.
    ///
    /// Rune destroys the rock barrier on the Tonoe road.
    RUNE_FLAELI = "Event_RuneFlaeli", ArcEventIndexes::RUNE_FLAELI, [
        // Four NemDecomp uploads: `$179`, `$191`, `$1FB`, `$20C`, followed by
        // the palette-line copy at `$1DE0B8`.
        SceneOp::LoadArt {
            rom_addr: 0x001D628C,
            tile: 0x179,
        },
        SceneOp::LoadArt {
            rom_addr: 0x001D642E,
            tile: 0x191,
        },
        SceneOp::LoadArt {
            rom_addr: 0x001D6A2E,
            tile: 0x1FB,
        },
        SceneOp::LoadArt {
            rom_addr: 0x001D6BC8,
            tile: 0x20C,
        },
        // $06D81A..$06D829: `lea loc_1DE0B8, a0` / `lea Palette_Line_4, a1` /
        // `move.w #$F, d7` / `trap #1`.
        SceneOp::LoadPalette {
            rom_addr: 0x001DE0B8,
            words: 16,
            start: 48,
        },
        standard(0x26),
        SceneOp::SetActorDest {
            actor: ActorRef::Character(CHAZ),
            x: 0x1F0,
            y: 0x260,
        },
        SceneOp::SetActorDest {
            actor: ActorRef::Character(ALYS),
            x: 0x200,
            y: 0x260,
        },
        SceneOp::SetActorDest {
            actor: ActorRef::Character(HAHN),
            x: 0x200,
            y: 0x270,
        },
        SceneOp::SetFollowMode { bits: 0x05 },
        SceneOp::MoveActorTo {
            actor: ActorRef::Character(RUNE),
            x: 0x1F0,
            y: 0x240,
            wait: true,
        },
        SceneOp::Wait { ticks: 60 },
        SceneOp::SetFollowMode { bits: 0x04 },
        face_char(CHAZ, Direction::Up),
        face_char(ALYS, Direction::Up),
        face_char(HAHN, Direction::Up),
        SceneOp::Wait { ticks: 30 },
        face_char(RUNE, Direction::Up),
        SceneOp::Wait { ticks: 60 },
        SceneOp::RunDialogueResume,
        SceneOp::Presentation {
            op: PresentationOp::SetCharacterVisible {
                who: RUNE,
                visible: false,
            },
        },
        // The object loop is 240 updates. Rune spawns Flaeli on update 70;
        // Flaeli enables the debris counter 26 updates later. The live layout
        // write is ten counter ticks after that (ECF3 == $32), before flag $13.
        SceneOp::ObjectAnimation {
            slot: 0,
            object_id: 0x214,
            art_tile: 0x179,
            frames: 240,
        },
        SceneOp::Presentation {
            op: PresentationOp::SetObjectDestination {
                slot: 0,
                x: 0x1F0,
                y: 0x240,
            },
        },
        SceneOp::WaitFrames { frames: 70 },
        SceneOp::PlaySound { id: 0xBD },
        SceneOp::ObjectAnimation {
            slot: 1,
            object_id: 0x218,
            art_tile: 0x191,
            frames: 50,
        },
        SceneOp::Presentation {
            op: PresentationOp::SetObjectDestination {
                slot: 1,
                x: 0x1F0,
                y: 0x240,
            },
        },
        SceneOp::WaitFrames { frames: 26 },
        SceneOp::PlaySound { id: SFX_MEGID },
        SceneOp::WaitFrames { frames: 10 },
        // loc_6DBAC: BG chunks (15,14)=$0C,$0D; (15,15)=$14,$15.
        SceneOp::RestoreMapChunks {
            chunks: std::borrow::Cow::Borrowed(&[
                (15, 14, 0x0C),
                (16, 14, 0x0D),
                (15, 15, 0x14),
                (16, 15, 0x15),
            ]),
        },
        SceneOp::WaitFrames { frames: 134 },
        SceneOp::Presentation {
            op: PresentationOp::SetCharacterVisible {
                who: RUNE,
                visible: true,
            },
        },
        SceneOp::WaitFrames { frames: 10 },
        face_char(RUNE, Direction::Down),
        SceneOp::SetFollowMode { bits: 0 },
        // `ps4.asm:183847-183855`: Rune's live position (`Event_GetCharacter`),
        // speed 2.
        SceneOp::PanCamera {
            subject: CameraSubject::Actor(ActorRef::Character(RUNE)),
            speed: 2,
        },
        SceneOp::RunDialogueResume,
        SceneOp::SetFollowMode { bits: 0x02 },
        SceneOp::MoveActorTo {
            actor: LEADER,
            x: 0x1F0,
            y: 0x220,
            wait: true,
        },
        SceneOp::SetFollowMode { bits: 0 },
        // `ps4.asm:183864-183868`: `Character_1`'s live position, speed 2.
        SceneOp::PanCamera {
            subject: CameraSubject::Actor(LEADER),
            speed: 2,
        },
        SceneOp::MoveActorTo {
            actor: LEADER,
            x: 0x1F0,
            y: 0x210,
            wait: true,
        },
        set_event_flag(0x13),
        SceneOp::Return { value: 1 },

    ];

    /// `Event_AlshlineFound` — retail `$06DBD8..$06DBE7`, 16 bytes, 2 ops.
    ///
    /// The Alshline chest conversation.
    ALSHLINE_FOUND = "Event_AlshlineFound", ArcEventIndexes::ALSHLINE_FOUND, [
        standard(0x27),
        set_event_flag(0x32),

    ];

    /// `Cutscene_Alshline` — retail `$0741E6..$074555`, 880 bytes, 89 ops.
    ///
    /// The Alshline barrier and Zema Igglanova battle setup.
    ALSHLINE = "Cutscene_Alshline", ArcEventIndexes::ALSHLINE, [
        SceneOp::InitVramAndCram,
        SceneOp::PlaySound { id: MUSIC_STOP },
        SceneOp::FadeIn,
        @panel(0x1A, 20),
        @panel(0x1B),
        SceneOp::PlaySound {
            id: SFX_BARRIER_BROKEN,
        },
        SceneOp::WaitFrames { frames: 60 },
        @panel(0x1C),
        SceneOp::PlaySound {
            id: SFX_BARRIER_BROKEN,
        },
        SceneOp::WaitFrames { frames: 10 },
        @panel(0x1D),
        SceneOp::PlaySound {
            id: SFX_BARRIER_BROKEN,
        },
        SceneOp::WaitFrames { frames: 10 },
        @panel(0x1E),
        SceneOp::PlaySound {
            id: SFX_BARRIER_BROKEN,
        },
        SceneOp::WaitFrames { frames: 90 },
        SceneOp::PanelDestroyLast,
        SceneOp::PanelDestroyLast,
        SceneOp::PanelDestroyLast,
        SceneOp::PanelDestroyLast,
        SceneOp::PanelDestroyLast,
        SceneOp::DmaPlanes,
        SceneOp::WaitFrames { frames: 40 },
        @panel(0x1F),
        SceneOp::PlaySound {
            id: MUSIC_HAPPY_SETTLEMENT,
        },
        SceneOp::WaitFrames { frames: 60 },
        @panel(0x20, 120),
        SceneOp::PanelDestroyLast,
        SceneOp::DmaPlanes,
        SceneOp::PanelDestroyLast,
        SceneOp::DmaPlanes,
        @panel(0x21, 60),
        @panel(0x22),
        SceneOp::PlaySound {
            id: SFX_BARRIER_BROKEN,
        },
        SceneOp::WaitFrames { frames: 90 },
        SceneOp::SetDialogueTree { rom_addr: TREE_3 },
        SceneOp::SetRenderSpritesInCutscene { enabled: true },
        cutscene(0x67),
        // $074366..$07437A: restore Palette_Table_Buffer_2 before the fade-in.
        RESTORE_PALETTE,
        SceneOp::PlaySound { id: MUSIC_STOP },
        SceneOp::Wait { ticks: 60 },
        SceneOp::FadeIn,
        SceneOp::WaitFrames { frames: 90 },
        @panel(0x25),
        SceneOp::PlaySound {
            id: MUSIC_MOTABIA_VILLAGE,
        },
        SceneOp::WaitFrames { frames: 60 },
        @panel(0x26, 10),
        SceneOp::SetRenderSpritesInCutscene { enabled: true },
        // `$0743EA`: `popdlg` / `jsr Event_RunDialogue5`, the `Get5` exit.
        SceneOp::RunDialogueResumeWithWindow {
            window: DialogueWindow::Cutscene5,
        },
        SceneOp::RecoverStats,
        SceneOp::SetMapLoadFlags {
            set: 0,
            clear: 0x08,
        },
        SceneOp::LoadMap {
            map: 0x24,
            prev_map: 0,
            start_x: 0x44,
            start_y: 0x3E,
            facing: Direction::Left,
            align: 0x10,
            clear_load_flags: 0x08,
        },
        SceneOp::DespawnNpc {
            npc_index: 0,
            count: 7,
        },
        SceneOp::LoadArt {
            rom_addr: 0x0012951A,
            tile: 0x3A5,
        },
        // `$07444E..$07445B` (`ps4.asm:153799-153801`): `MapDataManagerJmpTbl`
        // entry `$D0`, `MapDataMan_PiataBasementB2_Palettes`
        // (`ps4.asm:109197-109205`), copies the fourteen words of
        // `PiataBasementB2_Palettes` (`$052848`, `dbf` from 13) to
        // `Palette_Line_4` before Igglanova (`$188`) is built. Words 62 and 63
        // keep Zema's map palette.
        SceneOp::LoadPalette {
            rom_addr: 0x0005_2848,
            words: 14,
            start: 48,
        },
        SceneOp::CreateFieldObject {
            slot: 7,
            object_id: 0x188,
            art_tile: 0x3A5,
            x: 0x1E0,
            y: 0xA0,
        },
        // `$074494` (`ps4.asm:153813`): `jsr VDP_EnableDisplay`, "instantly
        // show field (no fade in)", after `Event_RunDialogue5`'s fade-out.
        SceneOp::Presentation {
            op: PresentationOp::EnableDisplay,
        },
        SceneOp::MoveActorTo {
            actor: LEADER,
            x: 0x1E0,
            y: 0x100,
            wait: true,
        },
        SceneOp::SetStepOffset { value: 1 },
        // `ps4.asm:153819-153822`: literal `($1E0,$A0)`, speed 1.
        SceneOp::PanCamera {
            subject: CameraSubject::At { x: 0x1E0, y: 0xA0 },
            speed: 1,
        },
        SceneOp::PlaySound { id: SFX_FUSION },
        SceneOp::StepFieldObject {
            slot: 7,
            step_x: 0,
            step_y: 0x8000,
            frames: 64,
        },
        // `ps4.asm:153829-153832`: literal `($1E0,$E0)`, speed 2.
        SceneOp::PanCamera {
            subject: CameraSubject::At { x: 0x1E0, y: 0xE0 },
            speed: 2,
        },
        SceneOp::SetDialogueTree { rom_addr: TREE_3 },
        SceneOp::SetRenderSpritesInCutscene { enabled: false },
        retained(0x68),
        SceneOp::DespawnNpc {
            npc_index: 7,
            count: 1,
        },
        set_event_flag(0x33),
        SceneOp::RemoveItem { item: 0x8D },
        SceneOp::SetDialogueTree { rom_addr: TREE_4 },
        SceneOp::SetSavedMusic {
            id: MUSIC_MOTABIA_TOWN,
        },
        SceneOp::SetMapLoadFlags {
            set: 0x88,
            clear: 0,
        },
        SceneOp::StartBattle { index: 1 },
        SceneOp::Return { value: 1 },

    ];

    /// `Cutscene_ZemaIgglanovaDefeated` — retail `$074556..$0745DD`, 136 bytes,
    /// 11 ops, including the original panel-dialogue flag write.
    ///
    /// The post-battle decision to go to Birth Valley.
    ZEMA_IGGLANOVA_DEFEATED = "Cutscene_ZemaIgglanovaDefeated", ArcEventIndexes::ZEMA_IGGLANOVA_DEFEATED, [
        SceneOp::PlaySound {
            id: MUSIC_MOTABIA_TOWN,
        },
        SceneOp::SetSavedMusic {
            id: MUSIC_MOTABIA_TOWN,
        },
        SceneOp::InitVramAndCram,
        SceneOp::FadeIn,
        SceneOp::SetDialogueTree { rom_addr: TREE_3 },
        SceneOp::SetRenderSpritesInCutscene { enabled: true },
        cutscene(0x69),
        SceneOp::AddMoney { amount: 1000 },
        set_event_flag(0x37),
        SceneOp::LoadMap {
            map: 0x24,
            prev_map: 0xFFFF,
            start_x: 0x3C,
            start_y: 0x20,
            facing: Direction::Up,
            align: 4,
            clear_load_flags: 0x08,
        },
        SceneOp::Return { value: 0 },

    ];

    /// `Event_ZemaServantBattle` — retail `$07311E..$07313D`, 32 bytes, 4 ops.
    ///
    /// The Zema servant battle hand-off.
    ZEMA_SERVANT_BATTLE = "Event_ZemaServantBattle", ArcEventIndexes::ZEMA_SERVANT_BATTLE, [
        set_event_flag(0xB2),
        SceneOp::SetMapLoadFlags {
            set: 0x08,
            clear: 0,
        },
        SceneOp::StartBattle { index: 0x14 },
        SceneOp::Return { value: 1 },

    ];

    /// `Event_ZemaOldMan` — retail `$07313E..$073165`, 40 bytes, 3 ops.
    ///
    /// The first Zema old-man conversation.
    ZEMA_OLD_MAN = "Event_ZemaOldMan", ArcEventIndexes::ZEMA_OLD_MAN, [
        SceneOp::FaceOppositeOf {
            actor: NPC_2,
            of: LEADER,
        },
        standard(0x6C),
        set_event_flag(0xB3),

    ];

    /// `Event_ZemaOldManAfterMission` — retail `$073166..$07318D`, 40 bytes,
    /// 3 ops.
    ///
    /// The later Zema old-man conversation; included because it is a live tree-4
    /// control on the same map, not because its daughter mission belongs to the
    /// linear Birth Valley walk.
    ZEMA_OLD_MAN_AFTER_MISSION = "Event_ZemaOldManAfterMission", ArcEventIndexes::ZEMA_OLD_MAN_AFTER_MISSION, [
        SceneOp::FaceOppositeOf {
            actor: NPC_2,
            of: LEADER,
        },
        standard(0x6D),
        set_event_flag(0xB7),

    ];

    /// `Event_MeetingSaya` — retail `$06BC6A..$06BE77`, 526 bytes, 12 ops.
    ///
    /// The retail routine's object choreography uses temporary `$C480` and
    /// `$C4C0` structs that are not map NPCs. `ObjectAnimation` retains those
    /// writes; the one ordinary NPC movement remains executable and visible to
    /// the field comparator.
    ///
    /// Saya's first meeting. It is outside the three map-event lists named in
    /// the arc brief, but the Tonoe route can pass through its `$16` trigger and
    /// the event pointer is live, so it stays registered and documented.
    MEETING_SAYA = "Event_MeetingSaya", ArcEventIndexes::MEETING_SAYA, [
        standard(0x0E),
        SceneOp::ObjectAnimation {
            slot: 7,
            object_id: 0x190,
            art_tile: 0,
            frames: 1,
        },
        SceneOp::MoveActorTo {
            actor: NPC_0,
            x: 0x190,
            y: 0x1F0,
            wait: true,
        },
        face(NPC_0, Direction::Left),
        SceneOp::MoveActorTo {
            actor: NPC_0,
            x: 0x190,
            y: 0x210,
            wait: true,
        },
        // `$06BCE2`: `popdlg` / `Event_RunDialogue`, the first of six.
        SceneOp::RunDialogueResume,
        face(NPC_0, Direction::Down),
        // `$06BD0C`: the second page, before the sparkle.
        SceneOp::RunDialogueResume,
        // `$06BD28`: `SFXID_Res` (`$CC`) as the sparkle object `$1A0` runs.
        SceneOp::PlaySound { id: 0xCC },
        SceneOp::ObjectAnimation {
            slot: 7,
            object_id: 0x1A0,
            art_tile: 0,
            frames: 90,
        },
        SceneOp::Wait { ticks: 30 },
        // `$06BD6E`, `$06BD8A`, `$06BDA6`: three pages, the actors' facing beats
        // between them not drawn here.
        SceneOp::RunDialogueResume,
        SceneOp::RunDialogueResume,
        SceneOp::RunDialogueResume,
        // `$06BDD4`: `SFXID_HealTechCast` (`$BD`) between the two steps, then
        // the last page at `$06BDEC`.
        SceneOp::PlaySound { id: 0xBD },
        SceneOp::RunDialogueResume,
        set_event_flag(0x12),
        SceneOp::Return { value: 1 },

    ];

    /// `Event_TonoeBasementDoor` — retail `$06F1A4..$06F2E9`, 326 bytes, 18 ops.
    ///
    /// Gryz opens Tonoe's basement door.
    TONOE_BASEMENT_DOOR = "Event_TonoeBasementDoor", ArcEventIndexes::TONOE_BASEMENT_DOOR, [
        standard(0x24),
        SceneOp::BranchFlag {
            flag: Flag::event(0x30),
            if_set: 2,
            if_clear: 17,
        },
        SceneOp::RunDialogueResume,
        SceneOp::Wait { ticks: 40 },
        SceneOp::MoveActorToActor {
            actor: LEADER,
            target: GRYZ_ACTOR,
            wait: true,
        },
        face(GRYZ_ACTOR, Direction::Up),
        SceneOp::Wait { ticks: 40 },
        SceneOp::RunDialogueResume,
        SceneOp::PlaySound {
            id: SFX_DOOR_OPENED,
        },
        SceneOp::ObjectAnimation {
            slot: 0,
            object_id: 0,
            art_tile: 0,
            frames: 47,
        },
        SceneOp::Wait { ticks: 1 },
        SceneOp::DespawnNpc {
            npc_index: 0,
            count: 3,
        },
        SceneOp::Wait { ticks: 1 },
        SceneOp::SetStepOffset { value: 1 },
        face(GRYZ_ACTOR, Direction::Up),
        SceneOp::RunDialogueResume,
        set_event_flag(0x31),
        SceneOp::Return { value: 0 },

    ];
}
