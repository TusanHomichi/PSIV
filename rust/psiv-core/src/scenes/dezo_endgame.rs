//! Retail Dezo endgame scenes after Gumbious and through the final-battle gate.
//!
//! Long palette/object loops are retained as literal waits and presentation
//! records. The persistent edges are the reason these scenes are registered:
//! tower flags, the transient party-slot bridge, Elsydeon, Reunion and the
//! Profound Darkness battle handoff.

use std::borrow::Cow;

use super::{CHAZ, DEMI, GRYZ, HAHN, KYRA, RAJA, retained};
use crate::geom::Direction;
use crate::scene::{ActorRef, ObjectOp, SceneOp};
use crate::scene_presentation::{
    CameraSubject, PaletteBuffer, PaletteHold, PaletteSource, PresentationOp, RESTORE_PALETTE,
    SAVE_PALETTE, variable_fade,
};
use crate::scenes::{cutscene, face, face_leader, scene, set_event_flag, standard};
use crate::state::Flag;

const LEADER: ActorRef = ActorRef::PartyMember(0);

const MUSIC_TOWER: u8 = 0x9A;
const MUSIC_TAKE_OFF_LANDALE: u8 = 0x9B;
const MUSIC_MACHINE_CENTER: u8 = 0x89;
const MUSIC_BLACK_BLOOD: u8 = 0xA8;
const MUSIC_MYSTERY: u8 = 0xAB;
/// `MusicID_RyucrossField` (`ps4.constants.asm:933`).
const MUSIC_RYUCROSS_FIELD: u8 = 0x90;
/// `Sound_StopMusic` (`ps4.constants.asm:1055`).
const SOUND_STOP_MUSIC: u8 = 0xFB;
const SOUND_STOP_ALL: u8 = 0xFE;
const SFX_BARRIER_BROKEN: u8 = 0xE6;
const SFX_DOOR_OPENED: u8 = 0xE2;
const SFX_STAIRS: u8 = 0xDF;
const SFX_TELEPORT: u8 = 0xDE;

/// `Pal_Init_Line_3` (`$00296300`), copied over `Palette_Line_3` (`$FFFFFB40`,
/// 16 words) on every frame of the Dezo tower/Anger tone loops so window/HUD
/// line 2 never brightens.
const PAL_INIT_LINE_3: u32 = 0x0029_6300;
const HOLD_LINE_3: PaletteHold = PaletteHold {
    source: PaletteSource::Rom(PAL_INIT_LINE_3),
    destination_ram: 0xFFFF_FB40,
    words: 16,
};
/// Second-stage tone hold: `Pal_Init_Line_3` over line 2 only.
const LINE_3_HOLDS: &[PaletteHold] = &[HOLD_LINE_3];
/// `Event_ReFaze` first-stage tone holds (`$071688`): `trap #0` black over
/// lines 0–1 (`$FFFFFB00`, 32 words), then `Pal_Init_Line_3` over line 2.
const REFAZE_TONE_HOLDS: &[PaletteHold] = &[
    PaletteHold {
        source: PaletteSource::Fill(0),
        destination_ram: 0xFFFF_FB00,
        words: 32,
    },
    HOLD_LINE_3,
];
/// `Event_DeVarsDefeated` (`$071772`) and `Event_SaLewsDefeated` (`$07183A`)
/// first-stage tone holds: `*(Map_Palettes_Addr)` over lines 0–1 (`$FFFFFB00`,
/// 32 words), then `Pal_Init_Line_3` over line 2.
const GUARDIAN_TONE_HOLDS: &[PaletteHold] = &[
    PaletteHold {
        source: PaletteSource::MapLines,
        destination_ram: 0xFFFF_FB00,
        words: 32,
    },
    HOLD_LINE_3,
];

const ITEM_MAHLAY_DAGGER: u8 = 0x71;
const ITEM_MAHLAY_SHIELD: u8 = 0x88;
const ITEM_MAHLAY_RING: u8 = 0xA0;
const ITEM_MAHLAY_MAIL: u8 = 0x7C;
const ITEM_LACO_AXE: u8 = 0x78;
const ITEM_LACO_HELM: u8 = 0x68;
const ITEM_LACO_MAIL: u8 = 0x67;
const ITEM_SONIC_BUSTER: u8 = 0x79;
const ITEM_LACO_GEAR: u8 = 0x70;
const ITEM_LACO_ARMOR: u8 = 0x6F;
const ITEM_LACO_ROD: u8 = 0x62;
const ITEM_LACO_CIRCLET: u8 = 0x6A;
const ITEM_REFLECT_ROBE: u8 = 0x59;
const ITEM_LACO_SLASHER: u8 = 0x5D;
const ITEM_MOON_SLASHER: u8 = 0x65;
const ITEM_LACO_CROWN: u8 = 0x69;

scene! {
    /// `$005E`, `Event_StrengthTowerTop`, `$070E4E..$071101`.
    STRENGTH_TOWER_TOP = "Event_StrengthTowerTop", 0x005E, [
        // `$070E4E..$070E5D` (`ps4.asm:150374-150377`): literal `($1F0,$1C8)`, speed 1.
        SceneOp::PanCamera {
            subject: CameraSubject::At { x: 0x1F0, y: 0x1C8 },
            speed: 1,
        },
        // `$070E60`: `DoMainUpdatesLoop($3B)` (60 frames).
        SceneOp::WaitMainUpdates(60),
        // `$070E66..$070E79`: raw facing writes (`move.w #4, $6(a4)`) on guards
        // `$FFFFC440` (slot 5) and `$FFFFC480` (slot 6) — zero frames.
        face(ActorRef::Npc(5), Direction::Up),
        face(ActorRef::Npc(6), Direction::Up),
        // `$070E7C..$070F01`: each `$2AC` spawn (`$C580/$C5C0/$C600/$C640`,
        // slots 10..=13 off `Field_Obj_Secondary`) follows a 15-frame
        // `DoMainUpdatesLoop($E)` wait (`$070E7C/$070E9E/$070EC0/$070EE2`).
        SceneOp::WaitMainUpdates(15),
        SceneOp::ObjectAnimation {
            slot: 10,
            object_id: 0x2AC,
            art_tile: 0,
            frames: 15,
        },
        SceneOp::WaitMainUpdates(15),
        SceneOp::ObjectAnimation {
            slot: 11,
            object_id: 0x2AC,
            art_tile: 0,
            frames: 15,
        },
        SceneOp::WaitMainUpdates(15),
        SceneOp::ObjectAnimation {
            slot: 12,
            object_id: 0x2AC,
            art_tile: 0,
            frames: 15,
        },
        SceneOp::WaitMainUpdates(15),
        SceneOp::ObjectAnimation {
            slot: 13,
            object_id: 0x2AC,
            art_tile: 0,
            frames: 15,
        },
        // `$070F04`: `DoMainUpdatesLoop($26)` (39 frames).
        SceneOp::WaitMainUpdates(39),
        // `$070F0A..$070F35`: raw facing writes (`move.w #0, $6(a4)`, Down) on
        // guards `$FFFFC440` (slot 5) and `$FFFFC480` (slot 6) with 4, 60, and
        // 30-frame `DoMainUpdatesLoop` waits (`$070F16/$070F28/$070F30`).
        face(ActorRef::Npc(5), Direction::Down),
        SceneOp::WaitMainUpdates(4),
        face(ActorRef::Npc(6), Direction::Down),
        SceneOp::WaitMainUpdates(60),
        SceneOp::WaitMainUpdates(30),
        // `$070F36..$070F5D`: `Event_StepObject` (`$070F44/$070F58`) on guards
        // `$FFFFC440` (slot 5) and `$FFFFC480` (slot 6), `d0=0, d1=$10000, d2=7`
        // (8 passes down at 1 px/pass, map updates without `Field_UpdateObjects`).
        SceneOp::StepObjectAlongFacing {
            actor: ActorRef::Npc(5),
            backwards: false,
            frames: 8,
        },
        SceneOp::StepObjectAlongFacing {
            actor: ActorRef::Npc(6),
            backwards: false,
            frames: 8,
        },
        // `$070F60`: `DoMainUpdatesLoop($13)` (20 frames).
        SceneOp::WaitMainUpdates(20),
        // `$070FA8`: `SFXID_FireBreath`; `$070FB4`: `DoMainUpdatesLoop($2F)` (48).
        SceneOp::PlaySound(0xC2),
        SceneOp::WaitMainUpdates(48),
        // `$07100C`: `DoMainUpdatesLoop(5)` (6 frames).
        SceneOp::WaitMainUpdates(6),
        // `$071042`: `SFXID_Efess`; `$07104C`: `DoMainUpdatesLoop(7)` (8).
        SceneOp::PlaySound(0xC3),
        SceneOp::WaitMainUpdates(8),
        // `$07106A..$071079` (`ps4.asm:150482-150485`): literal `($1F0,$270)`, speed 8.
        SceneOp::PanCamera {
            subject: CameraSubject::At { x: 0x1F0, y: 0x270 },
            speed: 8,
        },
        // `$0710A8`: `SFXID_EnemyKilled`; `$0710B2`: `DoMainUpdatesLoop($1D)` (30).
        SceneOp::PlaySound(0xB9),
        SceneOp::WaitMainUpdates(30),
        // `$0710DE`: `DoMainUpdatesLoop($3B)` (60 frames). The closing pan back
        // to `Character_1` at `$0710E4` remains #565.
        SceneOp::WaitMainUpdates(60),
        set_event_flag(0xE2),

    ];

    /// `$005F`, `Event_CourageTowerTop`, `$071102..$071449`.
    COURAGE_TOWER_TOP = "Event_CourageTowerTop", 0x005F, [
        face(LEADER, Direction::Up),
        // `$071110..$07111F` (`ps4.asm:150523-150526`): literal `($1F0,$1C0)`, speed 1.
        SceneOp::PanCamera {
            subject: CameraSubject::At { x: 0x1F0, y: 0x1C0 },
            speed: 1,
        },
        // `$071122`: `DoMainUpdatesLoop($3B)` (60 frames).
        SceneOp::WaitMainUpdates(60),
        // Round 1 (`$071128..$0711FF`): four `$2BC` spawns (`$C540..$C600`,
        // slots 9..=12), each followed by `DoMainUpdatesLoop(1)` (2 frames),
        // with `SFXID_Foi` (`$BE`) before the 2nd and 4th waits (`$071182`,
        // `$0711EA`), then `DoMainUpdatesLoop($E)` (15 frames, `$0711FA`).
        SceneOp::ObjectAnimation {
            slot: 9,
            object_id: 0x2BC,
            art_tile: 0,
            frames: 2,
        },
        SceneOp::WaitMainUpdates(2),
        SceneOp::ObjectAnimation {
            slot: 10,
            object_id: 0x2BC,
            art_tile: 0,
            frames: 2,
        },
        SceneOp::PlaySound(0xBE),
        SceneOp::WaitMainUpdates(2),
        SceneOp::ObjectAnimation {
            slot: 11,
            object_id: 0x2BC,
            art_tile: 0,
            frames: 2,
        },
        SceneOp::WaitMainUpdates(2),
        SceneOp::ObjectAnimation {
            slot: 12,
            object_id: 0x2BC,
            art_tile: 0,
            frames: 2,
        },
        SceneOp::PlaySound(0xBE),
        SceneOp::WaitMainUpdates(2),
        SceneOp::WaitMainUpdates(15),
        // Round 2 (`$071200..$0712D7`): four `$2BC` spawns (`$C540..$C600`,
        // slots 9..=12), `SFXID_Foi` (`$BE`) at `$07125A`/`$0712C2`, four
        // 2-frame waits (`$07122A/$071262/$071292/$0712CA`), then
        // `DoMainUpdatesLoop(9)` (10 frames, `$0712D2`).
        SceneOp::ObjectAnimation {
            slot: 9,
            object_id: 0x2BC,
            art_tile: 0,
            frames: 2,
        },
        SceneOp::WaitMainUpdates(2),
        SceneOp::ObjectAnimation {
            slot: 10,
            object_id: 0x2BC,
            art_tile: 0,
            frames: 2,
        },
        SceneOp::PlaySound(0xBE),
        SceneOp::WaitMainUpdates(2),
        SceneOp::ObjectAnimation {
            slot: 11,
            object_id: 0x2BC,
            art_tile: 0,
            frames: 2,
        },
        SceneOp::WaitMainUpdates(2),
        SceneOp::ObjectAnimation {
            slot: 12,
            object_id: 0x2BC,
            art_tile: 0,
            frames: 2,
        },
        SceneOp::PlaySound(0xBE),
        SceneOp::WaitMainUpdates(2),
        SceneOp::WaitMainUpdates(10),
        // `$0712D8..$071337`: two `$2B4` spawns (`$C540/$C580`, slots 9..=10),
        // `SFXID_Recovery` (`$CD`), `DoMainUpdatesLoop($27)` (40 frames, `$071332`).
        SceneOp::ObjectAnimation {
            slot: 9,
            object_id: 0x2B4,
            art_tile: 0,
            frames: 40,
        },
        SceneOp::ObjectAnimation {
            slot: 10,
            object_id: 0x2B4,
            art_tile: 0,
            frames: 40,
        },
        SceneOp::PlaySound(0xCD),
        SceneOp::WaitMainUpdates(40),
        // `$071396`: `SFXID_LaserAttack` (`$C5`); `$07139E/$0713CA/$0713F0`:
        // `DoMainUpdatesLoop` 2, 8, 20 frames.
        SceneOp::PlaySound(0xC5),
        SceneOp::WaitMainUpdates(2),
        SceneOp::WaitMainUpdates(8),
        SceneOp::WaitMainUpdates(20),
        // `$07140A`: `SFXID_EnemyKilled` (`$B9`); `$071414`: `DoMainUpdatesLoop($1D)` (30).
        // The final `$071426` 30-frame wait and `$07143C` closing pan back to
        // `Character_1` remain #565.
        SceneOp::PlaySound(0xB9),
        SceneOp::WaitMainUpdates(30),
        set_event_flag(0xE3),

    ];

    /// `$0060`, `Event_DeVars`, `$07144A..$071469`.
    DE_VARS = "Event_DeVars", 0x0060, [
        standard(3),
        set_event_flag(0xD4),
        SceneOp::StartBattle(0x16),
        SceneOp::Return(1),

    ];

    /// `$0061`, `Event_SaLews`, `$07146A..$071489`.
    SA_LEWS = "Event_SaLews", 0x0061, [
        standard(1),
        set_event_flag(0xD2),
        SceneOp::StartBattle(0x17),
        SceneOp::Return(1),

    ];

    /// `$0063`, `Event_ReFaze`, `$07157A..$071759`.
    REFAZE = "Event_ReFaze", 0x0063, [
        standard(9),
        SceneOp::Wait(40),
        face(LEADER, Direction::Right),
        SceneOp::Wait(20),
        face(LEADER, Direction::Left),
        SceneOp::Wait(20),
        face(LEADER, Direction::Up),
        SceneOp::PlaySound(0xFB),
        // `$0715DA`: `move.b #5, ($FFFFED52).w` / `jsr
        // Pal_VariableFadeOut_Lines_1_2`.
        SceneOp::Presentation(PresentationOp::TwoLinePaletteFade {
            fade_in: false,
            mode: 5,
        }),
        SceneOp::Wait(60),
        // `$0715E8..$0715F5`: `trap #1`, all 64 words (`Live` -> `Saved`:
        // lines 0–1 black, lines 2–3 lit).
        SAVE_PALETTE,
        // `$0715F6..$07160C`: temporary object `$2C0` at `$FFFFC340`,
        // followed by `DoMainUpdatesLoop($3E)` (63 frames).
        SceneOp::ObjectAnimation {
            slot: 1,
            object_id: 0x2C0,
            art_tile: 0,
            frames: 63,
        },
        SceneOp::WaitMainUpdates(63),
        // `$071612..$07162B`: three longwords of `$0EEE0EEE` into
        // `Palette_Table_Buffer+$6C` (6 words starting at word 54).
        SceneOp::Presentation(PresentationOp::PaletteCopy {
            source: PaletteSource::Fill(0x0EEE),
            destination: PaletteBuffer::Live,
            start: 54,
            words: 6,
        }),
        SceneOp::Wait(8),
        // `$071636..$071645`: `moveq #$3F, d7` / `loc_58666` / `VInt_Prepare`
        // (64 VInt-only frames), stepping words 54..60 back toward `Saved`
        // before `SFXID_FireBreath`.
        SceneOp::Presentation(PresentationOp::PaletteRestoreTone { frames: 64 }),
        SceneOp::WaitFrames(64),
        // `$071646`: `SFXID_FireBreath` (`$C2`); `$071652`: `DoMainUpdatesLoop($87)` (136 frames).
        SceneOp::PlaySound(0xC2),
        SceneOp::WaitMainUpdates(136),
        // `$071658`: `MusicID_Suspicion` (`$9F`); `$071660`: bare `VInt_Prepare`.
        SceneOp::PlaySound(0x9F),
        SceneOp::WaitFrames(1),
        SceneOp::RunDialogueResume,
        SceneOp::BranchChoice {
            if_yes: 23,
            if_no: 38,
        },
        // YES branch (`$07167C..$07173B`): Megid, two 40-frame `Pal_IncreaseTone`
        // loops (`$071688` holds lines 0–1 black and line 2 `Pal_Init_Line_3`,
        // `$0716B8` holds line 2 only), 10-frame `DoMainUpdatesLoop` (`$0716E8`),
        // map lines 0–1 into `Saved` (`$0716EE`), `SFXID_BarrierBroken` (`$0716FE`),
        // 40-frame `loc_58666` restore (`$071708`), Tower music (`$071718`/`$071720`),
        // `Pal_VariableFadeToPal2` mode 2 (`$07172C`), set `$E1`, return 0.
        SceneOp::LearnTechnique {
            character: 0,
            technique: 0x10,
        },
        SceneOp::Presentation(PresentationOp::PaletteIncreaseTone {
            frames: 40,
            holds: Cow::Borrowed(REFAZE_TONE_HOLDS),
        }),
        SceneOp::WaitFrames(40),
        SceneOp::Presentation(PresentationOp::PaletteIncreaseTone {
            frames: 40,
            holds: Cow::Borrowed(LINE_3_HOLDS),
        }),
        SceneOp::WaitFrames(40),
        SceneOp::WaitMainUpdates(10),
        SceneOp::Presentation(PresentationOp::PaletteCopy {
            source: PaletteSource::MapLines,
            destination: PaletteBuffer::Saved,
            start: 0,
            words: 32,
        }),
        SceneOp::PlaySound(SFX_BARRIER_BROKEN),
        SceneOp::Presentation(PresentationOp::PaletteRestoreTone { frames: 40 }),
        SceneOp::WaitFrames(40),
        SceneOp::PlaySound(MUSIC_TOWER),
        SceneOp::SetSavedMusic(MUSIC_TOWER),
        SceneOp::Presentation(PresentationOp::TwoLinePaletteFade {
            fade_in: true,
            mode: 2,
        }),
        set_event_flag(0xE1),
        SceneOp::Return(0),
        // NO branch (`$07173C..$071759`): set `$E1`, battle `$19`, return 1.
        set_event_flag(0xE1),
        SceneOp::StartBattle(0x19),
        SceneOp::Return(1),

    ];

    /// `$0064`, `Event_DeVarsDefeated`, `$07175A..$071821`.
    DE_VARS_DEFEATED = "Event_DeVarsDefeated", 0x0064, [
        standard(4),
        // `$071762..$07176F`: `trap #1`, all 64 words (`Live` -> `Saved`).
        SAVE_PALETTE,
        // `$071772..$0717A5`: 40 frames of `Pal_IncreaseTone` holding lines
        // 0–1 at `*(Map_Palettes_Addr)` and line 2 at `Pal_Init_Line_3`.
        SceneOp::Presentation(PresentationOp::PaletteIncreaseTone {
            frames: 40,
            holds: Cow::Borrowed(GUARDIAN_TONE_HOLDS),
        }),
        SceneOp::WaitFrames(40),
        // `$0717A8..$0717CB`: 40 frames of `Pal_IncreaseTone` holding line 2
        // at `Pal_Init_Line_3` while lines 0–1 brighten to white too.
        SceneOp::Presentation(PresentationOp::PaletteIncreaseTone {
            frames: 40,
            holds: Cow::Borrowed(LINE_3_HOLDS),
        }),
        SceneOp::WaitFrames(40),
        // `$0717CC..$0717FD`: guardian clear / chest setup metadata and
        // `DoMainUpdatesLoop(9)` (10 frames).
        SceneOp::ObjectAnimation {
            slot: 0,
            object_id: 0,
            art_tile: 0,
            frames: 10,
        },
        SceneOp::WaitMainUpdates(10),
        // `$0717FE`: `SFXID_BarrierBroken` (`$E6`); `$071808`: 40 frames of
        // `loc_58666` back toward `Saved`.
        SceneOp::PlaySound(SFX_BARRIER_BROKEN),
        SceneOp::Presentation(PresentationOp::PaletteRestoreTone { frames: 40 }),
        SceneOp::WaitFrames(40),
        set_event_flag(0xE5),

    ];

    /// `$0065`, `Event_SaLewsDefeated`, `$071822..$0718E5`.
    SA_LEWS_DEFEATED = "Event_SaLewsDefeated", 0x0065, [
        standard(2),
        // `$07182A..$071837`: `trap #1`, all 64 words (`Live` -> `Saved`).
        SAVE_PALETTE,
        // `$07183A..$07186D`: 40 frames of `Pal_IncreaseTone` holding lines
        // 0–1 at `*(Map_Palettes_Addr)` and line 2 at `Pal_Init_Line_3`.
        SceneOp::Presentation(PresentationOp::PaletteIncreaseTone {
            frames: 40,
            holds: Cow::Borrowed(GUARDIAN_TONE_HOLDS),
        }),
        SceneOp::WaitFrames(40),
        // `$071870..$071893`: 40 frames of `Pal_IncreaseTone` holding line 2
        // at `Pal_Init_Line_3` while lines 0–1 brighten to white too.
        SceneOp::Presentation(PresentationOp::PaletteIncreaseTone {
            frames: 40,
            holds: Cow::Borrowed(LINE_3_HOLDS),
        }),
        SceneOp::WaitFrames(40),
        // `$071894..$0718C1`: guardian clear / chest setup metadata and
        // `DoMainUpdatesLoop(9)` (10 frames).
        SceneOp::ObjectAnimation {
            slot: 0,
            object_id: 0,
            art_tile: 0,
            frames: 10,
        },
        SceneOp::WaitMainUpdates(10),
        // `$0718C2`: `SFXID_BarrierBroken` (`$E6`); `$0718CC`: 40 frames of
        // `loc_58666` back toward `Saved`.
        SceneOp::PlaySound(SFX_BARRIER_BROKEN),
        SceneOp::Presentation(PresentationOp::PaletteRestoreTone { frames: 40 }),
        SceneOp::WaitFrames(40),
        set_event_flag(0xE6),

    ];

    /// `$801D`, `Cutscene_BeforeElsydeonCave`, `$0784B6..$078583`.
    BEFORE_ELSYDEON_CAVE = "Cutscene_BeforeElsydeonCave", 0x801D, [
        SceneOp::MoveActorTo {
            actor: LEADER,
            x: 0x1E0,
            y: 0x200,
            wait: true,
        },
        SceneOp::MoveActorTo {
            actor: LEADER,
            x: 0x1D0,
            y: 0x1C0,
            wait: true,
        },
        SceneOp::MoveActorTo {
            actor: LEADER,
            x: 0x1E0,
            y: 0x190,
            wait: true,
        },
        SceneOp::InitVramAndCram,
        SceneOp::PlaySound(SFX_DOOR_OPENED),
        SceneOp::Wait(120),
        @panel(0x18E),
        SceneOp::FadeIn,
        // `$07851A`: `move.b #1, (Render_Sprites_In_Cutscenes).w`.
        SceneOp::SetRenderSpritesInCutscene(true),
        cutscene(0x30),
        SceneOp::SavePartySlots,
        SceneOp::SetParty {
            slots: [Some(CHAZ), None, None, None, None],
        },
        SceneOp::RecoverStats,
        set_event_flag(0xD8),
        SceneOp::LoadMap {
            map: 0x16F,
            prev_map: 0xFFFF,
            start_x: 0x3C,
            start_y: 0x32,
            facing: Direction::Up,
            align: 0,
            clear_load_flags: 0x08,
        },
        SceneOp::Return(0),

    ];

    /// `$801F`, `Cutscene_Reunion`, `$078A7C..$078D2F`.
    REUNION = "Cutscene_Reunion", 0x801F, [
        // `$078A7C..$078A8D`: `Event_MoveCharacter` on `Character_1` to `($1E0,$1C0)`.
        SceneOp::MoveActorTo {
            actor: LEADER,
            x: 0x1E0,
            y: 0x1C0,
            wait: true,
        },
        // `$078A8E..$078A9D`: non-blocking destination write on `Field_Obj_Secondary`
        // (`$FFFFC300`, map NPC slot 0 `NPCKyraSpaceport`) to `($1E0,$1B0)`.
        SceneOp::SetActorDest {
            actor: ActorRef::Npc(0),
            x: 0x1E0,
            y: 0x1B0,
        },
        // `$078A9E..$078AAF`: `Event_MoveObjectStatic` (`$05AA46`, call `$078AAA`)
        // on `$FFFFC340` (map NPC slot 1 `NPCRajaSpaceport`) to `($1F0,$1B0)`.
        SceneOp::MoveObjectStatic {
            actor: ActorRef::Npc(1),
            x: 0x1F0,
            y: 0x1B0,
        },
        SceneOp::Wait(40),
        SceneOp::InitVramAndCram,
        SceneOp::FadeIn,
        @panel(0x13D),
        // `$078AD6`: `move.b #1, (Render_Sprites_In_Cutscenes).w`.
        SceneOp::SetRenderSpritesInCutscene(true),
        cutscene(0),
        SceneOp::Wait(60),
        SceneOp::PlaySound(MUSIC_TAKE_OFF_LANDALE),
        SceneOp::Wait(60),
        SceneOp::InitVramAndCram,
        // `move.b #0, (World_Index).w` (`ps4.asm:157791`)
        SceneOp::SetWorldIndex { world: 0 },
        SceneOp::LoadMap {
            map: 0x0BF,
            prev_map: 0xFFFF,
            start_x: 0x3C,
            start_y: 0x24,
            facing: Direction::Down,
            align: 0,
            clear_load_flags: 0x08,
        },
        SceneOp::PlaySound(MUSIC_MACHINE_CENTER),
        SceneOp::SetSavedMusic(MUSIC_MACHINE_CENTER),
        SceneOp::FadeIn,
        SceneOp::MoveActorTo {
            actor: LEADER,
            x: 0x1E0,
            y: 0x190,
            wait: true,
        },
        SceneOp::Wait(40),
        SceneOp::InitVramAndCram,
        SceneOp::FadeIn,
        @panel(0x13F, 60),
        @panel(0x13E),
        // `$078BFC`: `move.b #1, (Render_Sprites_In_Cutscenes).w`.
        SceneOp::SetRenderSpritesInCutscene(true),
        cutscene(1),
        set_event_flag(0xDA),
        SceneOp::LoadMap {
            map: 0x0BF,
            prev_map: 0xFFFF,
            start_x: 0x3C,
            start_y: 0x36,
            facing: Direction::Down,
            align: 0,
            clear_load_flags: 0x08,
        },
        SceneOp::ConfigureCharacter {
            who: HAHN,
            equipment: [
                ITEM_MAHLAY_DAGGER,
                ITEM_MAHLAY_SHIELD,
                ITEM_MAHLAY_RING,
                ITEM_MAHLAY_MAIL,
            ],
            restore_hp_tp: false,
        },
        SceneOp::ConfigureCharacter {
            who: GRYZ,
            equipment: [ITEM_LACO_AXE, 0, ITEM_LACO_HELM, ITEM_LACO_MAIL],
            restore_hp_tp: false,
        },
        SceneOp::ConfigureCharacter {
            who: DEMI,
            equipment: [ITEM_SONIC_BUSTER, 0, ITEM_LACO_GEAR, ITEM_LACO_ARMOR],
            restore_hp_tp: false,
        },
        SceneOp::ConfigureCharacter {
            who: RAJA,
            equipment: [ITEM_LACO_ROD, 0, ITEM_LACO_CIRCLET, ITEM_REFLECT_ROBE],
            restore_hp_tp: false,
        },
        SceneOp::ConfigureCharacter {
            who: KYRA,
            equipment: [
                ITEM_LACO_SLASHER,
                ITEM_MOON_SLASHER,
                ITEM_LACO_CROWN,
                ITEM_REFLECT_ROBE,
            ],
            restore_hp_tp: false,
        },
        SceneOp::Return(0),

    ];

    /// `$0069`, `Event_AngerTowerTop`, `$0721CC..$072261`.
    ANGER_TOWER_TOP = "Event_AngerTowerTop", 0x0069, [
        SceneOp::SavePartySlots,
        SceneOp::SetParty {
            slots: [Some(CHAZ), None, None, None, None],
        },
        SceneOp::RecoverStats,
        SceneOp::PlaySound(SFX_STAIRS),
        SceneOp::FadeOut,
        SceneOp::LoadMap {
            map: 0xFE,
            prev_map: 0xFD,
            start_x: 0x38,
            start_y: 0x4C,
            facing: Direction::Up,
            align: 0,
            clear_load_flags: 0x08,
        },
        // `ps4.asm:151982-151985`: literal `($1F0,$1D0)`, speed 8.
        SceneOp::PanCamera {
            subject: CameraSubject::At { x: 0x1F0, y: 0x1D0 },
            speed: 8,
        },
        SceneOp::FadeIn,
        SceneOp::PlaySound(MUSIC_MYSTERY),
        SceneOp::Wait(60),
        // `ps4.asm:151990-151993`: literal `($1C0,$260)`, speed 2.
        SceneOp::PanCamera {
            subject: CameraSubject::At { x: 0x1C0, y: 0x260 },
            speed: 2,
        },
        SceneOp::Return(0),

    ];

    /// `$0042`, `Event_SilenceTmDoorOpening`, `$06FBEE..$06FC75` (`ps4.asm:149200-149238`;
    /// record `docs/scenes/116_SilenceTmDoorOpening.md`): the door of Le Roof's ship
    /// in LeRoofRoom `$F0`, the map's one interaction area ((31..32,19), type 2,
    /// temp flag `$19`, parameter 7). `SFXID_DoorOpened`, then the table's five
    /// rows step the door open; its last row leaves the boarding row walkable,
    /// where `RunEvent_SilenceTmEnterSpaceship` (leader Y `$120`) waits.
    SILENCE_TM_DOOR_OPENING = "Event_SilenceTmDoorOpening", 0x0042, [
        SceneOp::PlaySound(SFX_DOOR_OPENED),
        // `loc_6FC5C`: per row two chunks into BG row 8 at `a1`
        // (`GetMapLayoutOffset(d1=$F, d2=8, d3=1)`), two into row 9 at `a2`
        // (`(d1=$F, d2=9, d3=1)`), `RefreshPlaneBG`, then the row's delay byte
        // 6 as a `dbf` loop of `DMAPlane_B_VInt` (`$0416A6`): seven frames.
        SceneOp::WriteMapChunks {
            chunks: std::borrow::Cow::Borrowed(&[
                (15, 8, 0x54),
                (16, 8, 0x55),
                (15, 9, 0x5E),
                (16, 9, 0x5F),
            ]),
        },
        SceneOp::WaitFrames(7),
        SceneOp::WriteMapChunks {
            chunks: std::borrow::Cow::Borrowed(&[
                (15, 8, 0x56),
                (16, 8, 0x57),
                (15, 9, 0x60),
                (16, 9, 0x61),
            ]),
        },
        SceneOp::WaitFrames(7),
        SceneOp::WriteMapChunks {
            chunks: std::borrow::Cow::Borrowed(&[
                (15, 8, 0x58),
                (16, 8, 0x59),
                (15, 9, 0x62),
                (16, 9, 0x63),
            ]),
        },
        SceneOp::WaitFrames(7),
        SceneOp::WriteMapChunks {
            chunks: std::borrow::Cow::Borrowed(&[
                (15, 8, 0x5A),
                (16, 8, 0x5B),
                (15, 9, 0x64),
                (16, 9, 0x65),
            ]),
        },
        SceneOp::WaitFrames(7),
        SceneOp::WriteMapChunks {
            chunks: std::borrow::Cow::Borrowed(&[
                (15, 8, 0x5C),
                (16, 8, 0x5D),
                (15, 9, 0x66),
                (16, 9, 0x67),
            ]),
        },
        SceneOp::WaitFrames(7),

    ];

    /// `$0062`, `Event_AngerTowerAlys`, `$07148A..$071579` (`ps4.asm:150697-150763`;
    /// record `docs/scenes/114_AngerTowerAlys.md`): tree 41 entry 15's `$F6`. The
    /// illusion (object 0) speaks, turns to Chaz, steps eight pixels at him while
    /// he backs off sixteen and steps eight more, then the retained line 8, Alys
    /// Fight `$E4`, Chaz set at `$1F0,$1F0` facing down, and battle `$18`.
    ANGER_TOWER_ALYS = "Event_AngerTowerAlys", 0x0062, [
        // $07148A: `moveq #7, d0` / `jsr Event_GetAndRunDialogue`.
        standard(7),
        // $071492..$0714A7: object 0 faces opposite the leader.
        face_leader(0),
        // $0714A8..$0714D5: `move.w #7, d2` / `jsr Event_StepObject`, the
        // step read from `loc_71572` by object 0's facing.
        SceneOp::StepObjectAlongFacing {
            actor: ActorRef::Npc(0),
            backwards: false,
            frames: 8,
        },
        // $0714D6..$071507: the leader's own facing, `neg.w` on both, `#$F`.
        SceneOp::StepObjectAlongFacing {
            actor: LEADER,
            backwards: true,
            frames: 16,
        },
        // $071508..$071535: object 0 again, eight frames.
        SceneOp::StepObjectAlongFacing {
            actor: ActorRef::Npc(0),
            backwards: false,
            frames: 8,
        },
        // $071536: `moveq #8, d0` / `jsr Event_GetAndRunDialogue2`.
        retained(8),
        // $07153E: `move.b #EventFlag_AlysFight, d0` / `jsr EventFlags_Set`.
        set_event_flag(0xE4),
        // $071548..$07155D: `move.w #$1F0` to `$30` and `$34` of Character_1,
        // then `move.w #0, $6(a4)`: a raw facing write (down), no
        // `Event_UpdateObjFacing` call.
        SceneOp::PlaceActor {
            actor: LEADER,
            x: 0x1F0,
            y: 0x1F0,
        },
        face(LEADER, Direction::Down),
        // $07155E: `bset #3, (Map_Load_Flags).w`.
        SceneOp::SetMapLoadFlags {
            set: 0x08,
            clear: 0,
        },
        // $071564..$071570: battle `$18`, `bset #3, Routine_Exit_Flags`, `rts`.
        SceneOp::StartBattle(0x18),

    ];

    /// `$0099`, `Event_EnterAngerTower`, `$0737BE..$07387F` (`ps4.asm:153370-153411`;
    /// record `docs/scenes/115_EnterAngerTower.md`): `RunEvent_EnterAngerTower`
    /// (trigger `$56`) fires it while Anger Tower `$E0` is clear. Without Elsydeon
    /// (`$D9`) the barrier throws the party back to Rykros; with it the barrier
    /// breaks (the palette whitens, the third line held) and `$E0` is set.
    ENTER_ANGER_TOWER = "Event_EnterAngerTower", 0x0099, [
        // $0737BE..$0737CB: `move.b #EventFlag_Elsydeon, d0` / test / `bne.w loc_73820`.
        SceneOp::BranchFlag {
            flag: Flag::event(0xD9),
            if_set: 8,
            if_clear: 1,
        },
        // $0737CC..$0737E1: dialogue 5, stop the music, fade out.
        standard(5),
        SceneOp::PlaySound(SOUND_STOP_MUSIC),
        SceneOp::FadeOut,
        // $0737E2..$073811: Rykros (`$2`) from the Anger Tower (`$FC`) at
        // `$44,$C2`, facing 0, alignment 0, `bclr #3, Map_Load_Flags`,
        // `jsr RefreshMap`.
        SceneOp::LoadMap {
            map: 0x002,
            prev_map: 0xFC,
            start_x: 0x44,
            start_y: 0xC2,
            facing: Direction::Down,
            align: 0,
            clear_load_flags: 0x08,
        },
        // $073812..$07381F: the Rykros field music, `jmp Pal_FadeIn`.
        SceneOp::PlaySound(MUSIC_RYUCROSS_FIELD),
        SceneOp::FadeIn,
        SceneOp::End,
        // loc_73820: dialogue 6 and `SFXID_BarrierBroken`.
        standard(6),
        SceneOp::PlaySound(SFX_BARRIER_BROKEN),
        // $073830..$073855: `moveq #$27, d7`; per frame `Pal_IncreaseTone`,
        // `Pal_Init_Line_3` (`$296300`) copied over `Palette_Line_3`
        // (`$FFFFFB40`, sixteen words), `VInt_Prepare`.
        SceneOp::Presentation(PresentationOp::PaletteIncreaseTone {
            frames: 40,
            holds: Cow::Borrowed(LINE_3_HOLDS),
        }),
        SceneOp::WaitFrames(40),
        // $073856..$073867: `moveq #$27, d7`; per frame `loc_58666` steps all
        // 64 words back toward `Palette_Table_Buffer_2`, then `VInt_Prepare`.
        // No hold this time: line 2 steps toward the copy, which the map load
        // filled with the same `Pal_Init_Line_3` words.
        SceneOp::Presentation(PresentationOp::PaletteRestoreTone { frames: 40 }),
        SceneOp::WaitFrames(40),
        // $073868..$073875: `popdlg` / `jsr Event_RunDialogue`.
        SceneOp::RunDialogueResume,
        // $073876: `move.b #EventFlag_AngerTower, d0` / `jmp EventFlags_Set`.
        set_event_flag(0xE0),

    ];

    /// `$006A`, `Event_AngerTowerExitTop`, `$072262..$0722D1`.
    ANGER_TOWER_EXIT_TOP = "Event_AngerTowerExitTop", 0x006A, [
        SceneOp::RestorePartySlots,
        SceneOp::PlaySound(SFX_STAIRS),
        SceneOp::FadeOut,
        SceneOp::LoadMap {
            map: 0xFD,
            prev_map: 0xFE,
            start_x: 0x38,
            start_y: 0x48,
            facing: Direction::Up,
            align: 0,
            clear_load_flags: 0x08,
        },
        SceneOp::FadeIn,
        SceneOp::BranchFlag {
            flag: Flag::event(0xE1),
            if_set: 8,
            if_clear: 6,
        },
        SceneOp::PlaySound(MUSIC_TOWER),
        SceneOp::Return(0),
        set_event_flag(0xE7),
        SceneOp::Return(0),

    ];

    /// `$8020`, `Cutscene_ProfoundDarkness`, `$078D30..$078F3D`.
    PROFOUND_DARKNESS = "Cutscene_ProfoundDarkness", 0x8020, [
        SceneOp::PlaySound(SFX_TELEPORT),
        // `$078D3E`: `move.b #1, ($FFFFED52).w` / `jsr Pal_VariableFadeOut`,
        // then `ClearPlaneABuf`: no `InitVRAMAndCRAM`, whose own fade would
        // overwrite the copy the fade-in restores.
        variable_fade(false, 1),
        SceneOp::Presentation(PresentationOp::ClearPlanes),
        // `$078D4A`: zero `Camera_Y_Pos_FG` and `Camera_X_Pos_FG`.
        SceneOp::SetCameraPos { x: 0, y: 0 },
        // `$078D54..$078D8A`: Nemesis art `$1DD566` -> VRAM tile `$20E`,
        // Enigma mapping `$1DE03A` (base word `$620E`, palette line 3) copied
        // 16x16 cells to `Plane_A_Buffer + $198` (`$FFFF8198`, screen `(96, 24)`).
        SceneOp::LoadArt {
            rom_addr: 0x001D_D566,
            tile: 0x20E,
        },
        SceneOp::Presentation(PresentationOp::LoadSceneAsset {
                source_rom_addr: 0x001D_E03A,
                destination_ram: 0xFFFF_8198,
            }),
        // `$078D8C..$078E36`: place `Character_1..5` in V-formation facing Up (`4`).
        SceneOp::Object(ObjectOp::PlacePartyFormation {
            positions: [
                (0xA0, 0xA0),
                (0x90, 0xB0),
                (0xB0, 0xB0),
                (0x80, 0xC0),
                (0xC0, 0xC0),
            ],
            facing: Direction::Up,
        }),
        SceneOp::DmaPlanes,
        // `$078E4A..$078E69`: the 64 words back from `Palette_Table_Buffer_2`
        // (`moveq #$3F, d7` / `trap #1`), the teleport sound again, and
        // `Pal_VariableFadeIn` at mode 7 (`$078E64`).
        RESTORE_PALETTE,
        SceneOp::PlaySound(SFX_TELEPORT),
        variable_fade(true, 7),
        SceneOp::PlaySound(SOUND_STOP_ALL),
        // `$078E72` -> `loc_78ECE` (`$078ECE..$078F3D`, US `revision > 0`):
        // 600 `VInt_Prepare`-only passes (`move.w #$257, d7`, `moveq #$10, d6`)
        // of `MapUpdate_TheEdgePart2_PalLine2`, `loc_55D78`, `$0222` flashes
        // on word 0 + line 2, `SFXID_Tandle` on `d6 == 7`, and `UpdateRNGSeed2`
        // reloads on `d6 == 0`.
        SceneOp::Presentation(PresentationOp::ProfoundDarknessFlashLoop {
            passes: 600,
            initial_countdown: 16,
        }),
        // `$078E76..$078E8B`: `move.w #$8B00, (a6)` and zero all four
        // FG/BG camera position words.
        SceneOp::SetCameraPos { x: 0, y: 0 },
        SceneOp::PlaySound(MUSIC_BLACK_BLOOD),
        // `$078E94`: bare `jsr VInt_Prepare`.
        SceneOp::WaitFrames(1),
        retained(3),
        set_event_flag(0xE8),
        SceneOp::SetSavedMusic(SOUND_STOP_ALL),
        SceneOp::SetMapLoadFlags {
            set: 0x88,
            clear: 0,
        },
        SceneOp::StartBattle(0x1A),
        SceneOp::Return(0),

    ];
}
